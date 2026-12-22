//! Code mode: `run_code` runs a short JavaScript program in an embedded QuickJS, where every tool of the
//! [`Catalog`] is a function (`irori.volume_set({level: 40})`, `agent.web_fetch({url})`). One round trip
//! can look things up, filter them and act, and big intermediate results stay inside the program
//! instead of the model's context.
//!
//! The program has no file, network or process access: the only way out is a tool call, which goes
//! through the same approval as a direct call (policy `ask` stops the program for the panel's OK; a
//! refusal throws). Limits: [`CPU_LIMIT`] of JS time (time waiting for tools and approvals is not
//! counted), [`MEMORY_LIMIT`], [`MAX_CALLS`] tool calls, and [`MAX_OUTPUT`] chars of output.
//!
//! The JS runs on a blocking thread; a tool call there sends a request to this (async) side and waits
//! for the answer, so tool functions look synchronous to the program (`await` on them works too).

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc as smpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{anyhow, Result};
use async_trait::async_trait;
use gotoku::tool::{function, req_str, Output, Tool};
use gotoku::toolsearch;
use rquickjs::{Context, Ctx, Function, Runtime};
use serde_json::{json, Value};
use tokio::sync::mpsc;

use crate::proto::Io;
use crate::sources::{needs_ok, Catalog};
use crate::Turn;

pub const CPU_LIMIT: Duration = Duration::from_secs(10);
pub const MEMORY_LIMIT: usize = 32 << 20;
pub const MAX_CALLS: usize = 20;
pub const MAX_OUTPUT: usize = 4000;
/// Matches `tools.search()` returns.
const FOUND: usize = 6;

/// A tool call from the program, answered with a JSON string (`{"ok":..}` or `{"error":..}`).
struct Req {
    name: String,
    args: String,
    answer: smpsc::Sender<String>,
}

pub struct RunCode {
    pub io: Io,
    pub catalog: Catalog,
    runs: AtomicUsize,
    /// run_shell's allow list, for the approval card.
    pub shell_allow: Option<Vec<String>>,
    /// Auto-approval before a card (see crate::judge).
    pub judge: Option<crate::judge::Judge>,
    /// Set when a call reads from this PC.
    pub read: crate::sources::ReadPc,
}

impl RunCode {
    pub fn new(io: Io, catalog: Catalog) -> Self {
        Self { io, catalog, runs: AtomicUsize::new(0), shell_allow: None, judge: None, read: Default::default() }
    }
}

#[async_trait]
impl Tool<Turn> for RunCode {
    fn schema(&self) -> Value {
        function(
            "run_code",
            "Run JavaScript (the body of an async function) that calls tools as functions, e.g. \
             `const w = irori.windows({}); console.log(Object.keys(w)); return w`. Tool functions take one object \
             of arguments and return the tool's data (an irori tool's `data`, else its `text`); a failed call throws. \
             Check a result's shape with console.log before relying on it. `tools.search(\"words\")` finds tools \
             and their arguments, `tools.list()` lists all names. Use `return` for the result; console.log output is \
             returned too. No files, network or imports: only tool calls.",
            json!({"code": {"type": "string"}}),
            &["code"],
        )
    }
    async fn call(&self, _: &mut Turn, args: Value) -> Result<Output> {
        let code = req_str(&args, "code")?.to_string();
        let run = self.runs.fetch_add(1, Ordering::Relaxed) + 1;
        let defs = self.catalog.defs();
        let (tx, mut rx) = mpsc::unbounded_channel::<Req>();
        let pause = Arc::new(Mutex::new(Duration::ZERO));
        let job = {
            let (defs, pause) = (defs.clone(), pause.clone());
            tokio::task::spawn_blocking(move || execute(&code, &defs, tx, pause))
        };
        let mut calls = 0;
        while let Some(req) = rx.recv().await {
            let t0 = Instant::now();
            calls += 1;
            let answer = if calls > MAX_CALLS {
                json!({"error": format!("more than {MAX_CALLS} tool calls in one run_code")})
            } else {
                self.one(&format!("code{run}.{calls}"), &req.name, &req.args).await
            };
            *pause.lock().unwrap() += t0.elapsed();
            let _ = req.answer.send(answer.to_string());
        }
        let out = job.await.map_err(|e| anyhow!("run_code crashed: {e}"))?;
        Ok(out.into())
    }
}

impl RunCode {
    /// One tool call from the program: look it up, ask the panel when its policy says so, run it.
    async fn one(&self, id: &str, name: &str, args: &str) -> Value {
        let args: Value = match serde_json::from_str(args) {
            Ok(v @ Value::Object(_)) => v,
            Ok(Value::Null) => json!({}),
            _ => return json!({"error": format!("{name}: pass one object of arguments")}),
        };
        let Some((def, src)) = self.catalog.find(name) else {
            return json!({"error": format!("no tool named {name}; use tools.search()")});
        };
        if let Some(bad) = unknown_arg(&def, &args) {
            return json!({"error": format!("{name} has no argument \"{bad}\"; it takes {}", def["inputSchema"]["properties"])});
        }
        let shown = crate::tools::api_name(name); // the panel's labels use the API names
        self.io.emit(json!({"ev": "tool", "id": id, "name": shown, "args": args, "in": "run_code"})).await;
        self.io.take_why(id);
        if src.needs_ok(name, &args, &def) {
            let mut ev = json!({"ev": "approve", "call": id, "name": name, "args": args});
            crate::shell::card_into(&mut ev, &self.shell_allow, name, &args);
            let ok = crate::judge::approve(&self.io, &self.judge, id, name, &args, ev).await;
            if !ok {
                let v = json!({"error": format!("the user did not allow {name}")});
                let why = self.io.take_why(id);
                self.io.emit(json!({"ev": "result", "id": id, "name": shown, "ok": false, "result": v.to_string(), "images": 0, "why": why})).await;
                return v;
            }
        }
        if crate::sources::reads_pc(name) {
            self.read.store(true, Ordering::Relaxed);
        }
        let v = match src.call(name, args.clone()).await {
            Ok(o) => o.value,
            Err(e) => json!({"error": e.to_string()}),
        };
        let why = crate::why::of(self.io.take_why(id), name, &args, &v, &self.catalog.defs());
        self.io
            .emit(json!({"ev": "result", "id": id, "name": shown, "ok": v.get("error").is_none(),
                         "result": gotoku::text::truncate(&v.to_string(), 600), "images": 0, "why": why}))
            .await;
        v
    }
}

/// An argument the definition does not declare (ignored silently otherwise; the model should learn it).
fn unknown_arg(def: &Value, args: &Value) -> Option<String> {
    let props = def["inputSchema"]["properties"].as_object()?;
    args.as_object()?.keys().find(|k| !props.contains_key(*k)).cloned()
}

/// Short signatures of the tools for the system prompt, one line each:
/// `irori.volume_set({level: number, mute?: boolean}) — Set the volume.`
pub fn signatures(defs: &[Value]) -> String {
    defs.iter()
        .map(|d| {
            let s = &d["inputSchema"];
            let req: Vec<&str> = s["required"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
            let args: Vec<String> = s["properties"]
                .as_object()
                .into_iter()
                .flatten()
                .map(|(k, p)| {
                    let ty = match p["enum"].as_array() {
                        Some(e) => e.iter().map(|v| v.to_string()).collect::<Vec<_>>().join("|"),
                        None => p["type"].as_str().unwrap_or("any").to_string(),
                    };
                    format!("{k}{}: {ty}", if req.contains(&k.as_str()) { "" } else { "?" })
                })
                .collect();
            let desc = d["description"].as_str().or(d["title"].as_str()).unwrap_or_default();
            let first = desc.split_inclusive(['.', '。']).next().unwrap_or(desc).trim();
            format!("{}({{{}}}) — {}", d["name"].as_str().unwrap_or_default(), args.join(", "), first)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Builds `irori.volume_set = (a) => __tool("irori.volume_set", a)` for every tool, nesting by dots.
fn prelude(defs: &[Value]) -> String {
    let mut s = String::from(
        r#"const __log = [];
globalThis.console = { log: (...a) => __log.push(a.map(x => typeof x == "string" ? x : JSON.stringify(x)).join(" ")) };
console.error = console.warn = console.info = console.log;
function __tool(name, args) {
  const r = JSON.parse(__call(name, JSON.stringify(args === undefined ? {} : args)));
  if (r && r.error !== undefined) throw new Error(name + ": " + r.error);
  if (r && r.data !== undefined) return r.data;
  if (r && r.text !== undefined) return r.text;
  return r;
}
function __def(name) {
  const parts = name.split(".");
  let o = globalThis;
  for (const p of parts.slice(0, -1)) o = (o[p] ??= {});
  o[parts[parts.length - 1]] = (a) => __tool(name, a);
}
function __explain(e) {
  if (!(e instanceof Error)) return String(e);
  const at = String(e.stack || "").split("\n").map(l => l.match(/eval_script:(\d+)(?::(\d+))?/)).filter(m => m).pop();
  return e.name + ": " + e.message + (at ? " (line " + Math.max(1, at[1] - 1) + " of your code)" : "");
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

/// Runs the program to its end on this (blocking) thread; returns the result for the model.
fn execute(code: &str, defs: &[Value], tx: mpsc::UnboundedSender<Req>, pause: Arc<Mutex<Duration>>) -> Value {
    let rt = match Runtime::new() {
        Ok(r) => r,
        Err(e) => return json!({"error": format!("no JS runtime: {e}")}),
    };
    rt.set_memory_limit(MEMORY_LIMIT);
    let start = Instant::now();
    {
        let pause = pause.clone();
        rt.set_interrupt_handler(Some(Box::new(move || start.elapsed().saturating_sub(*pause.lock().unwrap()) > CPU_LIMIT)));
    }
    let ctx = match Context::full(&rt) {
        Ok(c) => c,
        Err(e) => return json!({"error": format!("no JS context: {e}")}),
    };
    let names: Vec<Value> = defs.iter().map(|d| d["name"].clone()).collect();
    let all = defs.to_vec();
    let body = format!(
        "globalThis.__state = 0; (async () => {{ {code}\n}})().then(v => {{ __state = 1; globalThis.__value = v; }}, e => {{ __state = 2; globalThis.__value = __explain(e); }});",
    );
    let pre = prelude(defs);
    let setup = ctx.with(|ctx: Ctx| -> rquickjs::Result<()> {
        let g = ctx.globals();
        let tx = tx.clone();
        g.set(
            "__call",
            Function::new(ctx.clone(), move |name: String, args: String| -> String {
                let (atx, arx) = smpsc::channel();
                if tx.send(Req { name, args, answer: atx }).is_err() {
                    return json!({"error": "the turn ended"}).to_string();
                }
                arx.recv().unwrap_or_else(|_| json!({"error": "the turn ended"}).to_string())
            })?,
        )?;
        let list = Value::from(names.clone()).to_string();
        g.set("__list", Function::new(ctx.clone(), move || list.clone())?)?;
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
    });
    if let Err(e) = setup {
        return json!({"error": format!("setup failed: {e}")});
    }
    // the prelude first, so the program's line numbers are its own
    let ran = ctx.with(|ctx: Ctx| match ctx.eval::<(), _>(pre.as_str()).and_then(|_| ctx.eval::<(), _>(body.as_str())) {
        Ok(()) => Ok(()),
        Err(e) => Err(exception(&ctx, e)),
    });
    if let Err(e) = ran {
        drop(tx);
        return json!({"error": e});
    }
    // run the promise jobs (the async body) to the end
    loop {
        match rt.execute_pending_job() {
            Ok(true) => continue,
            Ok(false) => break,
            Err(_) => break,
        }
    }
    drop(tx);
    let timed_out = start.elapsed().saturating_sub(*pause.lock().unwrap()) > CPU_LIMIT;
    ctx.with(|ctx: Ctx| {
        let g = ctx.globals();
        let state: i32 = g.get("__state").unwrap_or(0);
        let log: Vec<String> = ctx.eval::<Vec<String>, _>("__log").unwrap_or_default();
        let value: String = ctx.eval::<Option<String>, _>("__value === undefined ? null : JSON.stringify(__value)").ok().flatten().unwrap_or_default();
        let mut out = json!({});
        match state {
            1 => {
                out["ok"] = true.into();
                if !value.is_empty() {
                    out["result"] = serde_json::from_str::<Value>(&value).unwrap_or(Value::String(value));
                }
            }
            2 => out["error"] = g.get::<_, String>("__value").unwrap_or_default().into(),
            _ if timed_out => out["error"] = format!("stopped: over {} s of JS time", CPU_LIMIT.as_secs()).into(),
            _ => out["error"] = "the program did not finish (a promise that never settles?)".into(),
        }
        if !log.is_empty() {
            out["log"] = log.join("\n").into();
        }
        cap(out)
    })
}

fn exception(ctx: &Ctx, e: rquickjs::Error) -> String {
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

    struct Fake;
    #[async_trait]
    impl ToolSource for Fake {
        fn defs(&self) -> Vec<Value> {
            vec![
                json!({"name": "irori.windows", "description": "List windows.", "inputSchema": {"type": "object", "properties": {}}, "policy": "auto"}),
                json!({"name": "irori.volume_set", "description": "Set the volume. 0-100.", "inputSchema": {"type": "object", "properties": {"level": {"type": "integer"}}, "required": ["level"]}, "policy": "ask"}),
            ]
        }
        async fn call(&self, name: &str, args: Value) -> Result<Output> {
            Ok(match name {
                "irori.windows" => json!({"ok": true, "data": [{"title": "a", "ws": 1}, {"title": "b", "ws": 2}]}),
                _ => json!({"ok": true, "set": args["level"]}),
            }
            .into())
        }
    }

    fn setup() -> (RunCode, tokio::io::DuplexStream) {
        let (a, b) = tokio::io::duplex(1 << 16);
        let io = Io::new(a);
        let mut c = Catalog::default();
        c.add(Arc::new(Fake));
        (RunCode::new(io, c), b)
    }

    async fn run(rc: &RunCode, code: &str) -> Value {
        rc.call(&mut Turn::default(), json!({"code": code})).await.unwrap().value
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn calls_tools_and_returns() {
        let (rc, _out) = setup();
        let v = run(&rc, "const w = irori.windows(); console.log(w.length); return w.filter(x => x.ws == 2).map(x => x.title)").await;
        assert_eq!(v["result"], json!(["b"]));
        assert_eq!(v["log"], "2");
        let v = run(&rc, "const w = await irori.windows({}); return w.length").await;
        assert_eq!(v["result"], 2);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn errors_come_back() {
        let (rc, _out) = setup();
        assert!(run(&rc, "nope.x()").await["error"].as_str().unwrap().contains("nope"));
        assert!(run(&rc, "return irori.missing()").await["error"].is_string());
        assert!(run(&rc, "syntax error here(").await["error"].is_string());
        let v = run(&rc, "try { irori.nothing_here() } catch (e) { return 'caught' }").await;
        assert!(v["error"].is_string() || v["result"] == "caught");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn errors_say_where_and_why() {
        let (rc, _out) = setup();
        let e = run(&rc, "const w = irori.windows();\nreturn w.nope.map(x => x)").await["error"].as_str().unwrap().to_string();
        assert!(e.contains("TypeError") && e.contains("line 2"), "{e}");
        let e = run(&rc, "return irori.windows({workspace: 2})").await["error"].as_str().unwrap().to_string();
        assert!(e.contains("no argument \"workspace\""), "{e}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn search_and_list() {
        let (rc, _out) = setup();
        let v = run(&rc, "return [tools.list().length, tools.search('volume')[0].name]").await;
        assert_eq!(v["result"], json!([2, "irori.volume_set"]));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn endless_loop_stops() {
        let (rc, _out) = setup();
        let t = Instant::now();
        let v = run(&rc, "while (true) {}").await;
        assert!(v["error"].as_str().unwrap().len() > 0, "{v}");
        assert!(t.elapsed() < CPU_LIMIT + Duration::from_secs(3));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn big_output_is_cut() {
        let (rc, _out) = setup();
        let v = run(&rc, "return 'x'.repeat(10000)").await;
        assert_eq!(v["truncated"], true);
    }

    #[test]
    fn signature_lines() {
        let s = signatures(&Fake.defs());
        assert!(s.contains("irori.volume_set({level: integer}) — Set the volume."), "{s}");
    }
}
