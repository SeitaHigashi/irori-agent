//! Code mode: `run_code` runs a short JavaScript program in an embedded QuickJS, where every tool of the
//! [`Catalog`] is a function (`irori.volume_set({level: 40})`, `agent.web_fetch({url})`). One round trip
//! can look things up, filter them and act, and big intermediate results stay inside the program
//! instead of the model's context.
//!
//! The engine (the JS prelude, the limits, the signatures) is [`gotoku::code`]; this is the host around it.
//!
//! Tool functions return Promises. The program returns one, or an array / object with Promises in it,
//! and each value reaches the model on its own: what settles within [`crate::work::Limits::run`] goes back
//! together, the rest as a status with an id and later as a late result (see [`crate::work`]). Calls that only read run together (up to
//! [`gotoku::later::READS`]); calls that change something or need the user's OK run one at a time, in call order.
//!
//! The program has no file, network or process access: the only way out is a tool call, which goes
//! through the same approval as a direct call (a refusal rejects its Promise). Limits: [`CPU_LIMIT`] of JS
//! time (waiting is not counted), [`MEMORY_LIMIT`], [`gotoku::code::MAX_CALLS`] tool calls, and [`MAX_OUTPUT`] chars of output.
//!
//! The JS runs on a blocking thread ([`gotoku::code::execute`]) that sends calls and values to [`gotoku::later::run_program`].

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use anyhow::Result;
use async_trait::async_trait;
use gotoku::tool::{function, req_str, Output, Tool};
use gotoku::code;
use gotoku::later::{self, run_program, Prepared};
use gotoku::toolsearch;
use serde_json::{json, Value};

use crate::sources::{needs_ok, Catalog};
use crate::work::{Phase, Work};
use crate::Turn;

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
    fn result_chars(&self) -> usize {
        code::MAX_OUTPUT + 1000 // gotoku's cap has sized it already
    }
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
        let defs = self.catalog.defs().iter().map(js_def).collect::<Vec<_>>();
        let host = Program { work: self.work.clone(), catalog: self.catalog.clone(), read: Arc::clone(&self.read), run, call, args: args.clone() };
        let value = run_program(&self.work, code, defs, args, host).await;
        Ok(Output { images: self.work.take_images(), ..value.into() })
    }
}

/// irori's side of one program: its calls get panel rows, cards and the catalog.
struct Program {
    work: Work,
    catalog: Catalog,
    read: crate::sources::ReadPc,
    run: usize,
    /// The model's call id and arguments.
    call: String,
    args: Value,
}

#[async_trait]
impl later::Host for Program {
    async fn prepare(&mut self, n: usize, name: &str, args: &Value) -> Result<Prepared, String> {
        let (def, src) = self.catalog.find(name).ok_or("no such tool; use tools.search()")?;
        if let Some(bad) = unknown_arg(&def, args) {
            return Err(format!("no argument \"{bad}\"; it takes {}", def["inputSchema"]["properties"]));
        }
        if let Some(k) = self.work.same(name, args) {
            // the same call is already open from before: no second card
            return Ok(Prepared::Same(k));
        }
        let id = format!("code{}.{n}", self.run);
        let reads = src.reads(name, args, &def) && !src.needs_ok(name, args, &def);
        if crate::sources::reads_pc(name) {
            self.read.store(true, Ordering::Relaxed);
        }
        self.work.io.take_why(&id);
        self.work.io.log.started(&id, Some(&self.call));
        // the panel's labels use the API names
        self.work.io.emit(json!({"ev": "tool", "id": id, "name": crate::tools::api_name(name), "args": crate::shell::shown_args(args), "in": "run_code", "of": self.call, "phase": "queued"})).await;
        let (work, row, name, args) = (self.work.clone(), id.clone(), name.to_string(), args.clone());
        let job: later::Job = Box::new(move |key| {
            let w = work.clone();
            Box::pin(work.scoped(key, async move {
                // asks the panel when the call's policy says so
                if src.needs_ok(&name, &args, &def) {
                    let refused = w.approve(&id, &name, &args).await.refusal(&format!("the user did not allow {name}"));
                    if let Some(v) = refused {
                        return v;
                    }
                }
                w.phase(key, Phase::Running).await;
                match src.call(&name, args).await {
                    Ok(o) => {
                        w.put_images(key, o.images);
                        o.value
                    }
                    Err(e) => json!({"error": e.to_string()}),
                }
            }))
        });
        Ok(Prepared::Run { row: Some(row), reads, job })
    }

    fn to_js(v: &Value) -> String {
        for_js(v)
    }

    async fn ended(&mut self, value: &Value) {
        self.work.close_row(&self.call, "run_code", &self.args, value, 0).await;
    }
}

/// An argument the definition does not declare (ignored silently otherwise; the model should learn it).
fn unknown_arg(def: &Value, args: &Value) -> Option<String> {
    let props = def["inputSchema"]["properties"].as_object()?;
    args.as_object()?.keys().find(|k| !props.contains_key(*k)).cloned()
}

/// What a tool function hands the program: an irori tool's `data`, else its `text` (errors go as they are).
fn for_js(v: &Value) -> String {
    match v.get("data").or_else(|| v.get("text")) {
        // `data` may have an `error` key of its own: that call did not fail
        Some(inner) if v.get("error").is_none() && inner.get("error").is_some() => json!({"__value": inner}).to_string(),
        Some(inner) if v.get("error").is_none() => inner.to_string(),
        _ => v.to_string(),
    }
}

/// A definition as the engine lists and searches it (`title` and `keywords` rank `tools.search()`).
fn js_def(d: &Value) -> Value {
    json!({"name": d["name"], "title": d["title"], "keywords": d["keywords"], "description": d["description"], "inputSchema": d["inputSchema"], "needsApproval": needs_ok(d)})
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
    let ordered: Vec<Value> = order.into_iter().map(|i| js_def(&defs[i])).collect();
    code::listing(&ordered, budget)
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::anyhow;
    use crate::sources::ToolSource;
    use gotoku::code::CPU_LIMIT;
    use std::sync::Mutex;
    use std::time::Duration;
    use gotoku::later::{CANCELLED, READS};
    use tokio::time::Instant;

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
        let mut work = Work::new(io, None, vec![]);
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
    async fn search_ranks_by_title_and_keywords_and_data_may_hold_an_error_key() {
        struct Lock;
        #[async_trait]
        impl ToolSource for Lock {
            fn defs(&self) -> Vec<Value> {
                vec![json!({"name": "irori.lock", "title": "Lock the screen", "keywords": ["away"], "description": "Lock with hyprlock.", "inputSchema": {"type": "object", "properties": {}}, "policy": "auto"})]
            }
            async fn call(&self, _: &str, _: Value) -> Result<Output> {
                Ok(json!({"ok": true, "data": {"error": null, "n": 1}}).into())
            }
        }
        let mut c = Catalog::default();
        c.add(Arc::new(Lock));
        let e = env(None);
        let rc = RunCode::new(e.rc.work.clone(), c);
        rc.work.begin("call");
        let code = "const r = await irori.lock(); return [tools.search('screen'), tools.search('away').length, r.n]";
        let v = rc.call(&mut Turn::default(), json!({"code": code})).await.unwrap().value;
        let hit = json!({"name": "irori.lock", "description": "Lock with hyprlock.", "inputSchema": {"type": "object", "properties": {}}, "needsApproval": false});
        assert_eq!(v["result"], json!([[hit], 1, 1]), "{v}");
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
        // events reach `seen` through another task, so one may still be on its way
        let shown = || e.seen.lock().unwrap().iter().any(|x| x["ev"] == "result" && x["name"] == "agent__look_screen" && x["images"] == 1);
        for _ in 0..100 {
            if shown() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert!(shown());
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
        assert!(l.contains(gotoku::later::TURN_STOPPED), "{l}");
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
        let v = run(&e, "return 'x'.repeat(100000)").await;
        assert_eq!(v["truncated"], true);
    }

    #[test]
    fn signature_lines() {
        let (s, rest) = listing(&Fake::default().defs(), "", 1000);
        assert!(s.contains("irori.volume_set({level: integer}) — Set the volume.") && rest.is_empty(), "{s}");
        let edits = json!({"name": "agent.edit", "description": "Edit, e.g. a line. More.", "inputSchema": {"type": "object", "required": ["edits"], "properties": {
            "edits": {"type": "array", "items": {"type": "object", "required": ["old"], "properties": {"old": {"type": "string"}, "how": {"enum": ["a", "b"]}}}}}}});
        assert_eq!(listing(&[edits], "", 1000).0, "agent.edit({edits: Array<{how?: \"a\"|\"b\", old: string}>}) — Edit, e.g. a line.");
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
