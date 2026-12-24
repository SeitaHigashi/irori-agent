//! Code mode: `run_code` runs a short JavaScript program in an embedded QuickJS, where every tool of the
//! [`Catalog`] is a function (`irori.volume_set({level: 40})`, `agent.web_fetch({url})`). One round trip
//! can look things up, filter them and act, and big intermediate results stay inside the program
//! instead of the model's context.
//!
//! Tool functions return Promises. The program returns one, or an array / object with Promises in it,
//! and each value reaches the model on its own: what settles within [`crate::work::Limits::run`] goes back
//! together, the rest as a status with an id and later as a late result (see [`crate::work`]). Calls that only read run together (up to
//! [`READS`]); calls that change something or need the user's OK run one at a time, in call order.
//!
//! The program has no file, network or process access: the only way out is a tool call, which goes
//! through the same approval as a direct call (a refusal rejects its Promise). Limits: [`CPU_LIMIT`] of JS
//! time (waiting is not counted), [`MEMORY_LIMIT`], [`MAX_CALLS`] tool calls, and [`MAX_OUTPUT`] chars of output.
//!
//! The JS runs on a blocking thread ([`execute`]) that sends calls and values to [`Program::drive`].

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc as smpsc, Arc, Mutex};
use std::time::Duration;

use anyhow::{anyhow, Result};
use async_trait::async_trait;
use gotoku::tool::{function, req_str, Output, Tool};
use gotoku::toolsearch;
use rquickjs::{Context, Ctx, Function, Runtime};
use serde_json::{json, Value};
use tokio::sync::{mpsc, oneshot, Semaphore};
use tokio::time::Instant;

use crate::sources::{needs_ok, Catalog, ToolSource};
use crate::work::{Phase, Work, NOTE_RUNNING, NOTE_WAITING};
use crate::Turn;

pub const CPU_LIMIT: Duration = Duration::from_secs(10);
pub const MEMORY_LIMIT: usize = 32 << 20;
pub const MAX_CALLS: usize = 20;
pub const MAX_OUTPUT: usize = 7000; // a whole web_search result fits; the loop cuts at 8000
/// Calls that only read, running at once.
pub const READS: usize = 4;
/// Matches `tools.search()` returns.
const FOUND: usize = 6;
/// Empty lines before the program (`__body` in the prelude), to tell its stack frames from the prelude's.
const BODY_AT: usize = 1000;
const CANCELLED: &str = "cancelled: the program failed before this call started";

/// From the JS thread.
enum Msg {
    Call { n: usize, name: String, args: String },
    /// JSON of `__out` in the prelude: the program's return, its error, or one returned Promise's value.
    Out(Value),
}

pub struct RunCode {
    pub work: Work,
    pub catalog: Catalog,
    runs: AtomicUsize,
    /// Set when a call reads from this PC.
    pub read: crate::sources::ReadPc,
}

impl RunCode {
    pub fn new(work: Work, catalog: Catalog) -> Self {
        Self { work, catalog, runs: AtomicUsize::new(0), read: Default::default() }
    }
}

#[async_trait]
impl Tool<Turn> for RunCode {
    fn schema(&self) -> Value {
        function(
            "run_code",
            "Run JavaScript (the body of an async function) that calls tools as functions. Every tool function takes one object \
             of arguments and returns a Promise of the tool's data (an irori tool's `data`, else its `text`). Write ordinary async code: \
             `const w = await irori.windows({}); return w.filter(x => x.active)`. A call starts when you make it, so independent calls \
             run together, with Promise.all or by returning them: `return {a: agent.web_fetch({url: A}), b: agent.web_fetch({url: B})}` \
             (then a failure or a slow one touches only its own value). What is not ready after about 5 s comes back as \
             {\"status\", \"id\"} and its result arrives later by itself. Calls that change something run one at a time, in order. \
             An awaited call that fails or is refused throws. The code never sees pictures: they reach you after the result, so look first and act in the next call. \
             `tools.search(\"words\")` finds tools and their full descriptions, `tools.list()` lists all names (both without await). \
             console.log output is returned too. No files, network or imports: only tool calls.",
            json!({"code": {"type": "string"}}),
            &["code"],
        )
    }
    async fn call(&self, _: &mut Turn, args: Value) -> Result<Output> {
        let code = req_str(&args, "code")?.to_string();
        let run = self.runs.fetch_add(1, Ordering::Relaxed) + 1;
        let call = self.work.own_current();
        let defs = self.catalog.defs();
        let (tx, rx) = mpsc::unbounded_channel::<Msg>();
        let (settle, settled) = smpsc::channel();
        tokio::task::spawn_blocking(move || execute(&code, &defs, &tx, &settled));
        let (lane, mut jobs) = mpsc::unbounded_channel::<Job>();
        let work = self.work.clone();
        tokio::spawn(async move {
            while let Some(j) = jobs.recv().await {
                j.run(&work).await;
            }
        });
        let unit = self.work.add(None, "run_code", args.clone(), Phase::Running);
        let p = Program {
            work: self.work.clone(),
            catalog: self.catalog.clone(),
            read: Arc::clone(&self.read),
            run,
            call,
            args,
            unit,
            start: Instant::now(),
            settle,
            lane,
            reads: Arc::new(Semaphore::new(READS)),
            calls: Vec::new(),
            sent: 0,
            ret: None,
            slots: Vec::new(),
            told: false,
        };
        self.work.program_started();
        let (front, answer) = oneshot::channel();
        tokio::spawn(p.drive(rx, front));
        let value = answer.await.map_err(|_| anyhow!("run_code crashed"))?;
        Ok(Output { images: self.work.take_images(), ..value.into() })
    }
}

/// One tool call from the program, ready to run.
struct Job {
    key: u64,
    n: usize,
    id: String,
    name: String,
    args: Value,
    def: Value,
    src: Arc<dyn ToolSource>,
    settle: smpsc::Sender<(usize, String)>,
}

impl Job {
    /// Asks the panel when the call's policy says so, runs it, and settles its Promise.
    async fn run(self, work: &Work) {
        let Job { key, n, id, name, args, def, src, settle } = self;
        let w = work.clone();
        let v = work
            .run(key, async move {
                if src.needs_ok(&name, &args, &def) && !w.approve(&id, &name, &args).await {
                    return json!({"error": format!("the user did not allow {name}")});
                }
                w.phase(key, Phase::Running).await;
                match src.call(&name, args).await {
                    Ok(o) => {
                        w.put_images(key, o.images);
                        o.value
                    }
                    Err(e) => json!({"error": e.to_string()}),
                }
            })
            .await;
        let _ = settle.send((n, v.to_string()));
    }
}

/// How the program ended: its value with nulls where Promises go, or its error.
struct Ret {
    value: Value,
    error: Option<String>,
    log: String,
}

/// Something returned that settles by itself.
struct Slot {
    /// Key in the returned array / object; None: a call the program neither used nor returned.
    key: Option<Value>,
    unit: u64,
    /// The call (its unit) behind a returned Promise, None for one made of several.
    of: Option<u64>,
}

struct Program {
    work: Work,
    catalog: Catalog,
    read: crate::sources::ReadPc,
    run: usize,
    /// The model's call id and arguments.
    call: String,
    args: Value,
    /// The program as a whole, for when it is still going.
    unit: u64,
    start: Instant,
    settle: smpsc::Sender<(usize, String)>,
    lane: mpsc::UnboundedSender<Job>,
    reads: Arc<Semaphore>,
    /// Units of the calls, by their number - 1 (None: refused before it became one).
    calls: Vec<Option<u64>>,
    sent: usize,
    ret: Option<Ret>,
    slots: Vec<Slot>,
    /// The model has its answer (the first one).
    told: bool,
}

impl Program {
    async fn drive(mut self, mut rx: mpsc::UnboundedReceiver<Msg>, front: oneshot::Sender<Value>) {
        let mut front = Some(front);
        let mut ch = self.work.subscribe();
        let mut js = true;
        loop {
            ch.borrow_and_update();
            let at = self.answer_at();
            if !self.told {
                if at.is_none_or(|t| Instant::now() >= t) {
                    let v = self.answer();
                    let _ = front.take().expect("first answer").send(v);
                    self.told = true;
                }
            } else if self.ret.is_some() && !self.done(self.unit) {
                // it was still going when the model went on: its value is a late result
                let v = self.answer();
                self.work.finish(self.unit, v).await;
            }
            if !js && self.told && self.open() == 0 && self.calls.iter().flatten().all(|k| self.done(*k)) && self.done(self.unit) {
                break;
            }
            let timer = at.filter(|_| !self.told);
            tokio::select! {
                m = rx.recv(), if js => match m {
                    Some(Msg::Call { n, name, args }) => self.start_call(n, name, args).await,
                    Some(Msg::Out(v)) => self.out(v).await,
                    None => {
                        js = false;
                        if self.ret.is_none() {
                            self.fail("run_code crashed".into(), String::new()).await;
                        }
                    }
                },
                _ = ch.changed() => {}
                _ = tokio::time::sleep_until(timer.unwrap_or_else(Instant::now)), if timer.is_some() => {}
            }
        }
        let whole = self.value(false);
        self.work.close_row(&self.call, "run_code", &self.args, &whole, 0).await;
        self.work.program_ended();
    }

    fn done(&self, unit: u64) -> bool {
        self.work.get(unit, |u| u.result.is_some())
    }
    fn open(&self) -> usize {
        self.slots.iter().filter(|s| !self.done(s.unit)).count()
    }

    /// When the model gets its answer if nothing else happens; None: now.
    fn answer_at(&self) -> Option<Instant> {
        if self.ret.is_some() && self.open() == 0 {
            return None;
        }
        let l = self.work.limits;
        let (mut asking, mut running, mut last) = (None, false, self.start);
        for k in self.calls.iter().flatten() {
            self.work.get(*k, |u| {
                if u.result.is_none() {
                    match u.phase {
                        Phase::Asking => asking = Some(u.since.max(self.start)), // the card may be older than this program
                        Phase::Running => {
                            running = true;
                            last = last.max(u.since); // a card answered late starts the clock again
                        }
                        Phase::Queued => {}
                    }
                }
            });
        }
        Some(match asking {
            Some(t) if !running => t + l.ask,
            _ => last + l.run,
        })
    }

    /// What the model is told now; whatever is still open gets an id and comes later.
    fn answer(&mut self) -> Value {
        if self.ret.is_some() {
            return self.value(true);
        }
        let phase = self.waiting_for(None);
        let mut v = self.work.detach(self.unit, None, true);
        v["status"] = phase.status().into();
        let id = v["id"].as_str().unwrap_or_default().to_string();
        let open: Vec<Value> = self
            .calls
            .iter()
            .flatten()
            .filter(|k| !self.done(**k))
            .map(|k| {
                self.work.detach(*k, Some(&id), false);
                self.work.get(*k, |u| json!({"tool": u.tool, "args": u.args, "status": u.phase.status()}))
            })
            .collect();
        v["calls"] = open.into();
        v["note"] = format!("The program is still going; its result comes later. {}", if phase == Phase::Running { NOTE_RUNNING } else { NOTE_WAITING }).into();
        v
    }

    /// How a call stands, or (None, a finished call) the program: it waits for the user once a card is up.
    fn waiting_for(&self, call: Option<u64>) -> Phase {
        match call.map(|k| self.work.get(k, |u| (u.phase, u.result.is_some()))) {
            Some((p, false)) if p != Phase::Queued => p,
            _ if self.calls.iter().flatten().any(|k| self.work.get(*k, |u| u.result.is_none() && u.phase == Phase::Asking)) => Phase::Asking,
            _ => Phase::Running,
        }
    }

    /// The program's value with every slot filled in; `tell`: hand the open ones over later.
    fn value(&self, tell: bool) -> Value {
        let r = self.ret.as_ref().expect("returned");
        let mut out = match &r.error {
            Some(e) => json!({"error": e}),
            None => json!({"ok": true}),
        };
        let mut value = r.value.clone();
        let (mut other, mut notes) = (Vec::new(), [false; 2]);
        for s in &self.slots {
            let got = self.work.get(s.unit, |u| u.result.clone());
            let v = got.unwrap_or_else(|| {
                let phase = self.waiting_for(s.of.or(if s.key.is_none() { Some(s.unit) } else { None }));
                notes[(phase == Phase::Running) as usize] = true;
                let mut v = if tell { self.work.detach(s.unit, None, true) } else { json!({}) };
                v["status"] = phase.status().into();
                if let (true, Some(k), Some(id)) = (tell, s.of, v["id"].as_str()) {
                    self.work.detach(k, Some(id), false);
                }
                v
            });
            match &s.key {
                Some(Value::String(k)) => value[k] = v,
                Some(k) => value[k.as_u64().unwrap_or(0) as usize] = v,
                None => other.push(json!({"tool": self.work.get(s.unit, |u| u.tool.clone()), "result": v})),
            }
        }
        if !value.is_null() {
            out["result"] = value;
        }
        if !other.is_empty() {
            out["other_calls"] = other.into();
        }
        if !r.log.is_empty() {
            out["log"] = r.log.clone().into();
        }
        let mut out = cap(out);
        if tell && notes != [false; 2] {
            let n: Vec<&str> = [NOTE_WAITING, NOTE_RUNNING].into_iter().zip(notes).filter(|(_, on)| *on).map(|(n, _)| n).collect();
            out["note"] = n.join(" ").into();
        }
        out
    }

    async fn start_call(&mut self, n: usize, name: String, args: String) {
        self.sent += 1;
        self.calls.resize(n, None);
        if let Err(e) = self.try_call(n, &name, &args).await {
            let _ = self.settle.send((n, json!({"error": e}).to_string()));
        }
    }

    async fn try_call(&mut self, n: usize, name: &str, args: &str) -> Result<(), String> {
        if self.sent > MAX_CALLS {
            return Err(format!("more than {MAX_CALLS} tool calls in one run_code"));
        }
        let args: Value = match serde_json::from_str(args) {
            Ok(v @ Value::Object(_)) => v,
            Ok(Value::Null) => json!({}),
            _ => return Err("pass one object of arguments".into()),
        };
        let (def, src) = self.catalog.find(name).ok_or("no such tool; use tools.search()")?;
        if let Some(bad) = unknown_arg(&def, &args) {
            return Err(format!("no argument \"{bad}\"; it takes {}", def["inputSchema"]["properties"]));
        }
        if let Some(k) = self.work.same(name, &args) {
            // the same call is already open from before: no second card, its result settles this one too
            self.calls[n - 1] = Some(k);
            let (w, settle) = (self.work.clone(), self.settle.clone());
            tokio::spawn(async move {
                let mut ch = w.subscribe();
                loop {
                    ch.borrow_and_update();
                    if let Some(v) = w.get(k, |u| u.result.clone()) {
                        let _ = settle.send((n, v.to_string()));
                        return;
                    }
                    let _ = ch.changed().await;
                }
            });
            return Ok(());
        }
        let id = format!("code{}.{n}", self.run);
        let reads = src.reads(name, &args, &def) && !src.needs_ok(name, &args, &def);
        if crate::sources::reads_pc(name) {
            self.read.store(true, Ordering::Relaxed);
        }
        self.work.io.take_why(&id);
        // the panel's labels use the API names
        self.work.io.emit(json!({"ev": "tool", "id": id, "name": crate::tools::api_name(name), "args": args, "in": "run_code", "of": self.call, "phase": "queued"})).await;
        let key = self.work.add(Some(id.clone()), name, args.clone(), Phase::Queued);
        if self.told && !self.done(self.unit) {
            // a program the model already waits for: its calls answer to the same id
            if let Some(id) = self.work.get(self.unit, |u| u.id.clone()) {
                self.work.detach(key, Some(&id), false);
            }
        }
        self.calls[n - 1] = Some(key);
        let job = Job { key, n, id, name: name.into(), args, def, src, settle: self.settle.clone() };
        if reads {
            let (work, sem) = (self.work.clone(), Arc::clone(&self.reads));
            tokio::spawn(async move {
                let _permit = sem.acquire_owned().await;
                job.run(&work).await;
            });
        } else {
            let _ = self.lane.send(job);
        }
        Ok(())
    }

    /// `__out` from the prelude.
    async fn out(&mut self, v: Value) {
        let log = v["log"].as_str().unwrap_or_default().to_string();
        let unit_of = |calls: &[Option<u64>], n: &Value| n.as_u64().and_then(|n| calls.get(n as usize - 1).copied().flatten());
        match v["ev"].as_str() {
            Some("return") => {
                for s in v["slots"].as_array().into_iter().flatten() {
                    let of = unit_of(&self.calls, &s["call"]);
                    let tool = of.map_or_else(|| format!("run_code: {}", s["key"]), |k| self.work.get(k, |u| u.tool.clone()));
                    let unit = self.work.add(None, &tool, Value::Null, Phase::Running);
                    self.slots.push(Slot { key: Some(s["key"].clone()), unit, of });
                }
                for n in v["unused"].as_array().into_iter().flatten() {
                    if let Some(unit) = unit_of(&self.calls, n) {
                        self.slots.push(Slot { key: None, unit, of: None });
                    }
                }
                self.ret = Some(Ret { value: v["value"].clone(), error: None, log });
                if !self.told {
                    self.work.finish(self.unit, Value::Null).await;
                }
            }
            Some("slot") => {
                if let Some(s) = v["i"].as_u64().and_then(|i| self.slots.get(i as usize)) {
                    let unit = s.unit;
                    let got = match v["error"].as_str() {
                        Some(e) => json!({"error": e}),
                        None => cap(v["value"].clone()),
                    };
                    self.work.finish(unit, got).await;
                }
            }
            _ => self.fail(v["error"].as_str().unwrap_or("the program failed").into(), log).await,
        }
    }

    /// The program is over without a value: calls that have not started are cancelled, the rest is reported.
    async fn fail(&mut self, error: String, log: String) {
        for i in 0..self.slots.len() {
            self.work.finish(self.slots[i].unit, json!({"error": error})).await;
        }
        if self.ret.is_some() {
            return; // only Promises it had returned were left
        }
        let open: Vec<u64> = self.calls.iter().flatten().copied().filter(|k| !self.done(*k)).collect();
        for k in open {
            self.work.cancel_unstarted(k, CANCELLED).await;
            self.slots.push(Slot { key: None, unit: k, of: None });
        }
        self.ret = Some(Ret { value: Value::Null, error: Some(error), log });
        if !self.told {
            self.work.finish(self.unit, Value::Null).await;
        }
    }
}

/// An argument the definition does not declare (ignored silently otherwise; the model should learn it).
fn unknown_arg(def: &Value, args: &Value) -> Option<String> {
    let props = def["inputSchema"]["properties"].as_object()?;
    args.as_object()?.keys().find(|k| !props.contains_key(*k)).cloned()
}

/// A JSON schema as a short TypeScript-like type.
fn ty(p: &Value) -> String {
    if let Some(e) = p["enum"].as_array() {
        return e.iter().map(|v| v.to_string()).collect::<Vec<_>>().join("|");
    }
    match p["type"].as_str() {
        Some("array") => format!("Array<{}>", ty(&p["items"])),
        Some("object") if p["properties"].is_object() => fields(p),
        t => t.unwrap_or("any").to_string(),
    }
}

fn fields(s: &Value) -> String {
    let req: Vec<&str> = s["required"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    let args: Vec<String> =
        s["properties"].as_object().into_iter().flatten().map(|(k, p)| format!("{k}{}: {}", if req.contains(&k.as_str()) { "" } else { "?" }, ty(p))).collect();
    format!("{{{}}}", args.join(", "))
}

/// The first sentence ("e.g. this" does not end one).
fn first_sentence(s: &str) -> &str {
    let end = s.char_indices().find_map(|(i, c)| match c {
        '。' => Some(i + c.len_utf8()),
        '.' => s[i + 1..].strip_prefix(' ').is_some_and(|r| !r.starts_with(|c: char| c.is_lowercase())).then_some(i + 1),
        _ => None,
    });
    s[..end.unwrap_or(s.len())].trim()
}

/// A tool in one line: `irori.volume_set({level: number, mute?: boolean}) — Set the volume.`
fn signature(d: &Value) -> String {
    let desc = d["description"].as_str().or(d["title"].as_str()).unwrap_or_default();
    format!("{}({}) — {}", d["name"].as_str().unwrap_or_default(), fields(&d["inputSchema"]), first_sentence(desc))
}

/// The tools for the system prompt: signatures while they fit `budget` tokens, and the names of the rest.
/// irori-agent's own tools go first, then irori's `always` ones, then the best matches for `query`.
pub fn listing(defs: &[Value], query: &str, budget: usize) -> (String, Vec<String>) {
    let found = toolsearch::search(defs, query, defs.len());
    let mut order: Vec<usize> = (0..defs.len()).collect();
    order.sort_by_key(|&i| {
        let d = &defs[i];
        let own = d["name"].as_str().is_some_and(|n| n.starts_with("agent."));
        (!own, d["always"] != true, found.iter().position(|&f| f == i).unwrap_or(usize::MAX))
    });
    let (mut lines, mut names, mut left) = (Vec::new(), Vec::new(), budget);
    for i in order {
        let s = signature(&defs[i]);
        let n = s.chars().count().div_ceil(3); // as toolsearch::tokens_of counts
        if n <= left {
            left -= n;
            lines.push(s);
        } else {
            names.extend(defs[i]["name"].as_str().map(String::from));
        }
    }
    (lines.join("\n"), names)
}

/// Builds `irori.volume_set = (a) => __tool("irori.volume_set", a)` for every tool, nesting by dots.
///
/// What a tool function returns is a Proxy around its Promise: `await`, `.then` and `Promise.all` work as
/// usual, anything else (`.length`, `for..of`) means a forgotten `await` and throws saying so.
fn prelude(defs: &[Value]) -> String {
    let mut s = String::from(
        r#"const __body = 1000, __log = [], __calls = [], __made = new WeakMap();
const __text = (x) => typeof x == "string" ? x : JSON.stringify(x);
globalThis.console = { log: (...a) => __log.push(a.map(__text).join(" ")) };
console.error = console.warn = console.info = console.log;
function __tool(name, args) {
  const c = { name, n: __calls.length + 1, used: false, open: true, at: new Error().stack };
  c.p = new Promise((ok, no) => { c.ok = ok; c.no = no; });
  __calls.push(c);
  __call(c.n, name, JSON.stringify(args === undefined ? {} : args));
  const bad = (k) => { throw new TypeError(`${name}() returns a Promise: write (await ${name}(...))${k}`); };
  const g = new Proxy(c.p, {
    get(t, k) {
      if (k === "then" || k === "catch" || k === "finally") { c.used = true; return t[k].bind(t); }
      if (k === "toJSON") return () => `[pending ${name}: await it]`;
      if (k === "constructor" || (typeof k === "symbol" && k !== Symbol.iterator)) return t[k];
      bad(typeof k === "symbol" ? "" : "." + k);
    },
    has() { bad(""); }, ownKeys() { bad(""); }, set(t, k) { bad("." + String(k)); },
  });
  __made.set(g, c);
  return g;
}
function __settle(n, json) {
  const c = __calls[n - 1], r = JSON.parse(json);
  c.open = false;
  if (r && r.error !== undefined) { const e = new Error(c.name + ": " + r.error); e.stack = c.at; return c.no(e); }
  c.ok(r && r.data !== undefined ? r.data : r && r.text !== undefined ? r.text : r);
}
function __send(m) { m.log = __log.splice(0).join("\n"); __out(JSON.stringify(m)); }
let __left = 0, __over = false;
function __return(v) {
  if (v === undefined) {   // no return: whatever the program did not use itself (all of it when it printed nothing)
    const cs = __calls.filter(c => !c.used || !__log.length);
    if (cs.length) v = cs.map(c => c.p);
    for (const c of cs) { c.used = true; __made.set(c.p, c); }
  }
  const slots = [], ps = [];
  const plain = v !== null && typeof v == "object" && (Array.isArray(v) || Object.getPrototypeOf(v) === Object.prototype);
  if (plain) {
    v = Array.isArray(v) ? v.slice() : Object.assign({}, v);
    for (const k of Object.keys(v)) {
      if (!(v[k] instanceof Promise)) continue;
      const c = __made.get(v[k]);
      if (c) c.used = true;
      slots.push({ key: Array.isArray(v) ? +k : k, call: c ? c.n : null });
      ps.push(c ? c.p : v[k]);
      v[k] = null;
    }
  }
  __left = ps.length; __over = true;
  __send({ ev: "return", value: v === undefined ? null : v, slots, unused: __calls.filter(c => !c.used).map(c => c.n) });
  ps.forEach((p, i) => p.then(
    value => { __left--; __send({ ev: "slot", i, value: value === undefined ? null : value }); },
    e => { __left--; __send({ ev: "slot", i, error: __explain(e) }); }));
}
function __throw(e) { __over = true; __send({ ev: "throw", error: __explain(e) }); }
function __state() { return (__over && !__left) ? 0 : __calls.some(c => c.open) ? 1 : 2; }
function __def(name) {
  const parts = name.split(".");
  let o = globalThis;
  for (const p of parts.slice(0, -1)) o = (o[p] ??= {});
  o[parts[parts.length - 1]] = (a) => __tool(name, a);
}
function __explain(e) {
  if (!(e instanceof Error)) return String(e);
  // the innermost line of the program itself (see BODY_AT)
  const f = String(e.stack || "").split("\n").filter(l => !l.includes("<eval>")).map(l => l.match(/eval_script:(\d+)/)).find(m => m && +m[1] > __body);
  return e.name + ": " + e.message + (f ? ` (${/^cannot read/.test(e.message) ? "at or after line" : "line"} ${f[1] - __body} of your code)` : "");
}
globalThis.tools = { list: () => JSON.parse(__list()), search: (q) => JSON.parse(__search(String(q))) };
"#,
    );
    for d in defs {
        if let Some(n) = d["name"].as_str() {
            s.push_str(&format!("__def({});\n", Value::from(n)));
        }
    }
    s
}

/// Runs the program on this (blocking) thread until it returned and every Promise it returned has settled.
fn execute(code: &str, defs: &[Value], tx: &mpsc::UnboundedSender<Msg>, settled: &smpsc::Receiver<(usize, String)>) {
    if let Err(e) = run_js(code, defs, tx, settled) {
        let _ = tx.send(Msg::Out(json!({"ev": "throw", "error": e})));
    }
}

fn run_js(code: &str, defs: &[Value], tx: &mpsc::UnboundedSender<Msg>, settled: &smpsc::Receiver<(usize, String)>) -> Result<(), String> {
    let rt = Runtime::new().map_err(|e| format!("no JS runtime: {e}"))?;
    rt.set_memory_limit(MEMORY_LIMIT);
    let start = std::time::Instant::now();
    let paused = Arc::new(Mutex::new(Duration::ZERO));
    let over = {
        let paused = Arc::clone(&paused);
        move || start.elapsed().saturating_sub(*paused.lock().unwrap()) > CPU_LIMIT
    };
    rt.set_interrupt_handler(Some(Box::new(over.clone())));
    let ctx = Context::full(&rt).map_err(|e| format!("no JS context: {e}"))?;
    let names = Value::from(defs.iter().map(|d| d["name"].clone()).collect::<Vec<_>>()).to_string();
    let all = defs.to_vec();
    ctx.with(|ctx: Ctx| -> rquickjs::Result<()> {
        let g = ctx.globals();
        let t = tx.clone();
        g.set("__call", Function::new(ctx.clone(), move |n: usize, name: String, args: String| {
            let _ = t.send(Msg::Call { n, name, args });
        })?)?;
        let t = tx.clone();
        g.set("__out", Function::new(ctx.clone(), move |s: String| {
            let _ = t.send(Msg::Out(serde_json::from_str(&s).unwrap_or(Value::Null)));
        })?)?;
        g.set("__list", Function::new(ctx.clone(), move || names.clone())?)?;
        g.set(
            "__search",
            Function::new(ctx.clone(), move |q: String| -> String {
                let hits: Vec<Value> = toolsearch::search(&all, &q, FOUND)
                    .into_iter()
                    .map(|i| {
                        let d = &all[i];
                        json!({"name": d["name"], "description": d["description"], "inputSchema": d["inputSchema"], "needsApproval": needs_ok(d)})
                    })
                    .collect();
                Value::from(hits).to_string()
            })?,
        )?;
        Ok(())
    })
    .map_err(|e| format!("setup failed: {e}"))?;
    let timeout = || format!("stopped: over {} s of JS time", CPU_LIMIT.as_secs());
    // the prelude first, so the program's line numbers are its own
    let body = format!("{}(async () => {{ {code}\n}})().then(__return, __throw).catch(__throw);", "\n".repeat(BODY_AT));
    ctx.with(|ctx: Ctx| ctx.eval::<(), _>(prelude(defs)).and_then(|_| ctx.eval::<(), _>(body)).map_err(|e| exception(&ctx, &e)))
        .map_err(|e| if over() { timeout() } else { e })?;
    loop {
        // Err: a job threw past every handler, or the time limit cut it
        while !over() && rt.execute_pending_job().unwrap_or(true) {}
        if over() {
            return Err(timeout());
        }
        match ctx.with(|ctx: Ctx| ctx.eval::<i32, _>("__state()")) {
            Ok(1) => {}
            Ok(0) => return Ok(()),
            _ => return Err("the program did not finish (a promise that never settles?)".into()),
        }
        let t0 = std::time::Instant::now();
        let Ok((n, v)) = settled.recv() else { return Ok(()) };
        *paused.lock().unwrap() += t0.elapsed();
        ctx.with(|ctx: Ctx| ctx.globals().get::<_, Function>("__settle").and_then(|f| f.call::<_, ()>((n, v)))).map_err(|e| format!("settling a call failed: {e}"))?;
    }
}

fn exception(ctx: &Ctx, e: &rquickjs::Error) -> String {
    if matches!(e, rquickjs::Error::Exception) {
        let v = ctx.catch();
        if let Some(ex) = v.as_exception() {
            return ex.message().unwrap_or_else(|| "exception".into());
        }
        if let Some(s) = v.as_string() {
            return s.to_string().unwrap_or_default();
        }
        return "exception".into();
    }
    e.to_string()
}

/// Keeps the result within [`MAX_OUTPUT`] chars so one run cannot flood the context.
fn cap(v: Value) -> Value {
    let s = v.to_string();
    if s.chars().count() <= MAX_OUTPUT {
        return v;
    }
    json!({"ok": v.get("error").is_none(), "truncated": true, "output": gotoku::text::truncate(&s, MAX_OUTPUT),
           "note": "output cut: return less (filter or summarise inside the code)"})
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sources::ToolSource;

    use crate::work::tests::{panel, quick};

    /// `irori.slow {ms}` only reads; `irori.set {ms}` changes something; `irori.volume_set` asks first.
    #[derive(Default)]
    struct Fake {
        now: AtomicUsize,
        most: Arc<AtomicUsize>,
        order: Arc<Mutex<Vec<Value>>>,
    }
    #[async_trait]
    impl ToolSource for Fake {
        fn defs(&self) -> Vec<Value> {
            let ms = json!({"type": "object", "properties": {"ms": {"type": "integer"}, "n": {"type": "integer"}, "fail": {"type": "boolean"}}});
            vec![
                json!({"name": "irori.windows", "description": "List windows.", "inputSchema": {"type": "object", "properties": {}}, "policy": "auto", "annotations": {"readOnlyHint": true}}),
                json!({"name": "irori.volume_set", "description": "Set the volume. 0-100.", "inputSchema": {"type": "object", "properties": {"level": {"type": "integer"}}, "required": ["level"]}, "policy": "ask"}),
                json!({"name": "irori.slow", "inputSchema": ms, "policy": "auto", "annotations": {"readOnlyHint": true}}),
                json!({"name": "irori.set", "inputSchema": ms, "policy": "auto"}),
                json!({"name": "agent.look_screen", "inputSchema": ms, "policy": "auto"}),
            ]
        }
        async fn call(&self, name: &str, args: Value) -> Result<Output> {
            let n = self.now.fetch_add(1, Ordering::SeqCst) + 1;
            self.most.fetch_max(n, Ordering::SeqCst);
            tokio::time::sleep(Duration::from_millis(args["ms"].as_u64().unwrap_or(0))).await;
            self.now.fetch_sub(1, Ordering::SeqCst);
            self.order.lock().unwrap().push(args["n"].clone());
            if args["fail"] == true {
                return Err(anyhow!("boom"));
            }
            if name == "agent.look_screen" {
                return Ok(Output { images: vec![gotoku::Part::image("image/jpeg", b"x")], ..json!({"ok": true}).into() });
            }
            Ok(match name {
                "irori.windows" => json!({"ok": true, "data": [{"title": "a", "ws": 1}, {"title": "b", "ws": 2}]}),
                "irori.volume_set" => json!({"ok": true, "set": args["level"]}),
                _ => json!({"ok": true, "data": args["n"]}),
            }
            .into())
        }
    }

    struct Env {
        rc: RunCode,
        most: Arc<AtomicUsize>,
        order: Arc<Mutex<Vec<Value>>>,
        seen: Arc<Mutex<Vec<Value>>>,
    }

    /// Cards are answered yes after `yes_ms`; None: never.
    fn env(yes_ms: Option<u64>) -> Env {
        let (io, seen) = panel(move |_| yes_ms.map(|ms| (Duration::from_millis(ms), true)));
        let mut work = Work::new(io, None, None, vec![]);
        work.limits = quick();
        let f = Fake::default();
        let (most, order) = (Arc::clone(&f.most), Arc::clone(&f.order));
        let mut c = Catalog::default();
        c.add(Arc::new(f));
        Env { rc: RunCode::new(work, c), most, order, seen }
    }

    async fn run(e: &Env, code: &str) -> Value {
        e.rc.work.begin("call");
        e.rc.call(&mut Turn::default(), json!({"code": code})).await.unwrap().value
    }
    async fn late(e: &Env) -> Vec<Value> {
        e.rc.work.wait(true).await;
        e.rc.work.take_late().unwrap_or_default().lines().map(|l| serde_json::from_str(l).unwrap()).collect()
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn calls_tools_and_returns() {
        let e = env(None);
        let v = run(&e, "const w = await irori.windows(); console.log(w.length); return w.filter(x => x.ws == 2).map(x => x.title)").await;
        assert_eq!(v["result"], json!(["b"]));
        assert_eq!(v["log"], "2");
        assert_eq!(run(&e, "return irori.windows()").await["result"][0]["title"], "a", "a returned Promise is its value");
        let v = run(&e, "return {n: 3, w: irori.windows(), bad: irori.slow({fail: true})}").await;
        assert_eq!((v["result"]["n"].as_i64(), v["result"]["w"][1]["ws"].as_i64()), (Some(3), Some(2)));
        assert!(v["result"]["bad"]["error"].as_str().unwrap().contains("boom"), "{v}");
        let v = run(&e, "const [a, b] = await Promise.all([irori.slow({n: 1}), irori.slow({n: 2})]); return a + b").await;
        assert_eq!(v, json!({"ok": true, "result": 3}));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_forgotten_return_or_result_is_reported() {
        let e = env(None);
        assert_eq!(run(&e, "irori.slow({n: 1}); irori.slow({n: 2})").await["result"], json!([1, 2]));
        assert_eq!(run(&e, "await irori.slow({n: 1})").await["result"], json!([1]));
        assert_eq!(run(&e, "console.log(await irori.slow({n: 1}))").await, json!({"ok": true, "log": "1"}));
        let v = run(&e, "irori.set({n: 1}); return irori.slow({n: 2})").await;
        assert_eq!((&v["result"], &v["other_calls"][0]["tool"]), (&json!(2), &json!("irori.set")));
        assert!(run(&e, "return new Promise(() => {})").await["error"].as_str().unwrap().contains("never settles"));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn what_is_ready_comes_back_and_the_rest_later() {
        let e = env(None);
        let v = run(&e, "return {a: irori.slow({n: 1, ms: 10}), b: irori.slow({n: 2, ms: 400})}").await;
        assert_eq!(v["result"], json!({"a": 1, "b": {"status": "running", "id": "w1"}}), "{v}");
        assert!(v["note"].as_str().unwrap().starts_with("running ="));
        assert_eq!(late(&e).await, vec![json!({"id": "w1", "tool": "irori.slow", "result": 2})]);
        // the row closes with everything in it
        tokio::time::sleep(Duration::from_millis(50)).await;
        let row = e.seen.lock().unwrap().iter().find(|x| x["ev"] == "result" && x["id"] == "call").cloned().unwrap();
        assert_eq!(serde_json::from_str::<Value>(row["result"].as_str().unwrap()).unwrap()["result"], json!({"a": 1, "b": 2}));
        // both within the limit: nothing is left for later
        let v = run(&e, "return [irori.slow({n: 1}), irori.slow({n: 2, ms: 100})]").await;
        assert_eq!(v, json!({"ok": true, "result": [1, 2]}));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_card_does_not_hold_the_reads() {
        let e = env(Some(500));
        let v = run(&e, "return {v: irori.volume_set({level: 4}), a: irori.slow({n: 1})}").await;
        assert_eq!(v["result"], json!({"v": {"status": "waiting", "id": "w1"}, "a": 1}), "{v}");
        // the same call from another program: no second card, the same answer
        let again = run(&e, "return [irori.volume_set({level: 4})]").await;
        assert_eq!(again["result"][0]["status"], "waiting");
        let l = late(&e).await;
        assert_eq!(l.len(), 2);
        assert!(l.iter().all(|x| x["result"]["set"] == 4), "{l:?}");
        assert_eq!(e.seen.lock().unwrap().iter().filter(|x| x["ev"] == "approve").count(), 1);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_program_suspended_at_a_card_goes_on_after_it() {
        let e = env(Some(400));
        let v = run(&e, "const v = await irori.volume_set({level: 4}); return [v.set, irori.slow({n: 7, ms: 300})]").await;
        assert_eq!((v["status"].as_str(), v["calls"][0]["tool"].as_str()), (Some("waiting"), Some("irori.volume_set")), "{v}");
        let l = late(&e).await;
        assert_eq!(l[0]["result"]["result"], json!([4, {"status": "running", "id": "w2"}]), "{l:?}");
        assert_eq!(l[1]["result"], 7);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn reads_run_together_and_changes_in_order() {
        let e = env(None);
        run(&e, "return [1,2,3,4,5,6].map(n => irori.slow({n, ms: 30}))").await;
        assert_eq!(e.most.load(Ordering::SeqCst), READS);
        let e = env(None);
        run(&e, "return [irori.set({n: 1, ms: 40}), irori.set({n: 2, ms: 1}), irori.set({n: 3})]").await;
        late(&e).await;
        assert_eq!((e.most.load(Ordering::SeqCst), e.order.lock().unwrap().clone()), (1, vec![json!(1), json!(2), json!(3)]));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_failed_program_cancels_what_has_not_started() {
        let e = env(None);
        let v = run(&e, "irori.set({n: 1, ms: 50}); irori.set({n: 2}); await irori.slow({ms: 10}); throw new Error('x')").await;
        assert!(v["error"].as_str().unwrap().contains("Error: x"), "{v}");
        late(&e).await;
        assert_eq!(*e.order.lock().unwrap(), vec![Value::Null, json!(1)], "the second change never ran");
        assert_eq!(v["other_calls"][1]["result"]["error"], CANCELLED);
        let e = env(Some(300));
        let v = run(&e, "irori.volume_set({level: 1}); await irori.slow({ms: 20}); nope()").await;
        assert_eq!(v["other_calls"][0]["result"]["error"], CANCELLED, "{v}");
        assert!(late(&e).await.is_empty());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_picture_follows_the_result_it_came_with() {
        let e = env(Some(300));
        let call = async |code: &str| e.rc.call(&mut Turn::default(), json!({"code": code})).await.unwrap();
        // whether or not the program returns the call
        let o = call("await irori.set({n: 1}); const s = await agent.look_screen({}); return s.ok").await;
        assert_eq!((&o.value["result"], o.images.len()), (&json!(true), 1));
        assert!(e.seen.lock().unwrap().iter().any(|x| x["ev"] == "result" && x["name"] == "agent__look_screen" && x["images"] == 1));
        // behind a card it comes with the late result
        let o = call("await irori.volume_set({level: 1}); return agent.look_screen({})").await;
        assert_eq!((o.value["status"].as_str(), o.images.len()), (Some("waiting"), 0));
        late(&e).await;
        assert_eq!((e.rc.work.take_images().len(), e.rc.work.take_images().len()), (1, 0), "handed over once");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn stop_ends_a_program_for_good() {
        let e = env(None);
        assert_eq!(run(&e, "try { await irori.volume_set({level: 1}) } catch (x) {} return irori.set({n: 9})").await["status"], "waiting");
        let l = e.rc.work.stop_all().await.unwrap();
        assert!(l.contains(crate::work::TURN_STOPPED), "{l}");
        assert!(e.order.lock().unwrap().is_empty(), "nothing starts after a stop");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn errors_come_back() {
        let e = env(None);
        assert!(run(&e, "nope.x()").await["error"].as_str().unwrap().contains("nope"));
        assert!(run(&e, "return irori.missing()").await["error"].is_string());
        assert!(run(&e, "syntax error here(").await["error"].is_string());
        assert_eq!(run(&e, "try { irori.nothing_here() } catch (e) { return 'caught' }").await["result"], "caught");
        assert_eq!(run(&e, "try { await irori.slow({fail: true}) } catch (e) { return 'caught' }").await["result"], "caught");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn errors_say_where_and_why() {
        let e = env(None);
        let err = |v: Value| v["error"].as_str().unwrap_or_else(|| panic!("{v}")).to_string();
        let m = err(run(&e, "const w = await irori.windows();\nreturn w.nope.map(x => x)").await);
        // QuickJS has no exact place for these: the last call before it
        assert!(m.contains("TypeError") && m.contains("at or after line 1"), "{m}");
        let m = err(run(&e, "await irori.windows();\n\nnope()\n\n").await);
        assert!(m.contains("(line 3"), "{m}");
        let m = err(run(&e, "return irori.windows({workspace: 2})").await);
        assert!(m.contains("no argument \"workspace\"") && m.contains("line 1"), "{m}");
        // a forgotten await says what to write
        for (code, want) in [("\nreturn irori.windows().length", "write (await irori.windows(...)).length"), ("\nfor (const w of irori.windows()) {}", "write (await irori.windows(...))"),
                             ("\nreturn Object.keys(irori.windows())", "write (await"), ("\nreturn `${irori.windows()}`", "write (await"), ("\nreturn {...irori.windows()}", "write (await")] {
            let m = err(run(&e, code).await);
            assert!(m.contains(want) && m.contains("line 2"), "{code}: {m}");
        }
        assert_eq!(run(&e, "const w = irori.windows(); console.log(w); await w; return 1").await["log"], "\"[pending irori.windows: await it]\"");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn search_and_list() {
        let e = env(None);
        let v = run(&e, "return [tools.list().length, tools.search('volume')[0].name]").await;
        assert_eq!(v["result"], json!([5, "irori.volume_set"]));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn endless_loop_stops() {
        let e = env(None);
        let t = Instant::now();
        assert_eq!(run(&e, "while (true) {}").await["status"], "running");
        let l = late(&e).await;
        assert!(l[0]["result"]["error"].as_str().unwrap().contains("JS time"), "{l:?}");
        assert!(t.elapsed() < CPU_LIMIT + Duration::from_secs(3));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn big_output_is_cut() {
        let e = env(None);
        let v = run(&e, "return 'x'.repeat(10000)").await;
        assert_eq!(v["truncated"], true);
    }

    #[test]
    fn signature_lines() {
        let (s, rest) = listing(&Fake::default().defs(), "", 1000);
        assert!(s.contains("irori.volume_set({level: integer}) — Set the volume.") && rest.is_empty(), "{s}");
        let edits = json!({"name": "agent.edit", "description": "Edit, e.g. a line. More.", "inputSchema": {"type": "object", "required": ["edits"], "properties": {
            "edits": {"type": "array", "items": {"type": "object", "required": ["old"], "properties": {"old": {"type": "string"}, "how": {"enum": ["a", "b"]}}}}}}});
        assert_eq!(signature(&edits), "agent.edit({edits: Array<{how?: \"a\"|\"b\", old: string}>}) — Edit, e.g. a line.");
    }

    #[test]
    fn over_the_budget_own_tools_and_matches_keep_their_signatures() {
        let mut defs = Fake::default().defs();
        defs.push(json!({"name": "agent.web_fetch", "description": "Fetch.", "inputSchema": {"type": "object", "properties": {"url": {"type": "string"}}}}));
        let (s, rest) = listing(&defs, "volume", 62);
        assert_eq!(s.lines().map(|l| l.split('(').next().unwrap()).collect::<Vec<_>>(), ["agent.look_screen", "agent.web_fetch", "irori.volume_set"], "{s}");
        assert_eq!(rest, ["irori.windows", "irori.slow", "irori.set"]);
    }
}
