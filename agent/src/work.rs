//! Tool calls that may outlive the model's round.
//!
//! Every call runs in a task of its own as a unit of a [`gotoku::later::Table`]. The model gets the result
//! when it comes within [`Limits`]; otherwise it gets a status (`waiting`: the user has not said yes, nothing ran yet;
//! `running`) with an id, goes on with other work, and the result is handed over before a later round
//! (see [`Work::take_late`]). Rows in the panel follow the unit itself, not what the model was told.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::ops::{Deref, DerefMut};
use std::sync::{Arc, Mutex, MutexGuard};

use anyhow::Result;
use async_trait::async_trait;
use gotoku::later::{Finished, Observer, Table};
use gotoku::tool::{function, Output, Tool};
use serde_json::{json, Value};
use tokio::time::{sleep_until, Instant};

use crate::proto::Io;
use crate::Turn;

pub use gotoku::later::{Phase, NOTE_RUNNING, NOTE_WAITING};

pub const STOPPED: &str = "the user stopped it while it was running";

#[derive(Default)]
struct State {
    /// The model's call being dispatched (the loop runs them one after another).
    current: String,
    /// Calls whose rows and results are ours.
    owned: HashSet<String>,
    whys: HashMap<String, Value>,
}

/// The panel's side of the work: rows follow the unit itself.
#[derive(Clone)]
struct Rows {
    io: Io,
    /// irori's definitions, for the "why" chip.
    defs: Arc<Vec<Value>>,
    state: Arc<Mutex<State>>,
}

impl Rows {
    async fn close(&self, call: &str, tool: &str, args: &Value, v: &Value, images: usize) {
        let why = crate::why::of(self.io.take_why(call), tool, args, v, &self.defs);
        self.io.log.call(call, tool, args, v, &why);
        self.state.lock().unwrap().whys.insert(call.into(), why.clone());
        self.io
            .emit(json!({"ev": "result", "id": call, "name": crate::tools::api_name(tool), "ok": v.get("error").is_none(),
                         "result": gotoku::text::truncate(&v.to_string(), crate::SHOWN_RESULT), "images": images, "why": why}))
            .await;
    }
}

#[async_trait]
impl Observer for Rows {
    async fn phase(&self, call: &str, phase: Phase) {
        if matches!(phase, Phase::Running) {
            self.io.log.running(call);
        }
        self.io.emit(json!({"ev": "phase", "call": call, "phase": phase.name()})).await;
    }
    async fn finished(&self, u: Finished<'_>) {
        if let Some(why) = u.never_ran {
            self.io.set_why(u.call, json!({"by": "declined", "note": format!("Never ran: {why}")}));
        }
        self.close(u.call, u.tool, u.args, u.result, u.images).await;
    }
    async fn idle(&self, on: bool) {
        self.io.emit(if on { json!({"ev": "idle"}) } else { json!({"ev": "idle", "on": false}) }).await;
    }
}

/// The turn's [`Table`] with what irori adds: cards, the judge and the panel.
#[derive(Clone)]
pub struct Work {
    pub io: Io,
    pub judge: Option<crate::judge::Judge>,
    rows: Rows,
    table: Table,
}

impl Deref for Work {
    type Target = Table;
    fn deref(&self) -> &Table {
        &self.table
    }
}
impl DerefMut for Work {
    fn deref_mut(&mut self) -> &mut Table {
        &mut self.table
    }
}

#[derive(Clone)]
struct Now {
    work: Work,
    key: u64,
}

tokio::task_local! {
    static NOW: Now;
}

/// `io.ask` for a card: while it is up, the call it belongs to counts as waiting for the user.
pub async fn ask(io: &Io, ev: Value) -> Result<Value> {
    ask_noted(io, ev, json!({})).await
}

/// The log's `approval` line of a card; written as unanswered if the turn is stopped first.
struct Card {
    log: crate::log::Log,
    v: Value,
    since: Instant,
}

impl Drop for Card {
    fn drop(&mut self) {
        if !self.v.is_null() {
            self.v["answer_ms"] = (self.since.elapsed().as_millis() as u64).into();
            self.log.write("approval", self.v.take());
        }
    }
}

/// [`ask`], with `note` added to what the log says of the card.
pub async fn ask_noted(io: &Io, ev: Value, note: Value) -> Result<Value> {
    let mut card = Card { log: io.log.clone(), v: Value::Null, since: Instant::now() };
    if io.log.on() {
        card.v = note;
        for k in ["call", "name", "args", "judge", "shell", "file"] {
            if !ev[k].is_null() {
                card.v[k] = ev[k].clone();
            }
        }
        card.v["answer"] = "unanswered".into();
        let now = call_id();
        if !now.is_empty() {
            card.v["call"] = now.into();
        }
    }
    let r = ask_card(io, ev).await;
    if !card.v.is_null() {
        card.v["answer"] = match &r {
            Ok(a) if a["ok"] == true => "allowed",
            Ok(_) => "declined",
            Err(_) => "unanswered",
        }
        .into();
    }
    r
}

async fn ask_card(io: &Io, mut ev: Value) -> Result<Value> {
    let Ok(now) = NOW.try_with(Clone::clone) else { return io.ask(ev).await };
    if let Some(call) = now.work.get(now.key, |u| u.call.clone()) {
        ev["call"] = call.into();
    }
    now.work.phase(now.key, Phase::Asking).await;
    let r = io.ask(ev).await;
    // kept here too, so a call stopped later still shows who let it run
    let yes = r.as_ref().is_ok_and(|a| a["ok"] == true);
    set_why(io, json!({"by": if yes { "you" } else { "declined" }}));
    now.work.phase(now.key, Phase::Running).await;
    r
}

/// The panel's row of the call running here, for events a tool sends itself ("" outside one).
pub fn call_id() -> String {
    NOW.try_with(|n| n.work.get(n.key, |u| u.call.clone())).ok().flatten().unwrap_or_default()
}

/// Records why the call this runs in was let through.
pub fn set_why(io: &Io, why: Value) {
    if let Ok(Some(call)) = NOW.try_with(|n| n.work.get(n.key, |u| u.call.clone())) {
        io.set_why(&call, why);
    }
}

/// [`set_why`] unless it is known already (a card, the judge).
pub fn note_why(io: &Io, why: Value) {
    if let Ok(Some(call)) = NOW.try_with(|n| n.work.get(n.key, |u| u.call.clone())) {
        io.note_why(&call, why);
    }
}

impl Work {
    pub fn new(io: Io, judge: Option<crate::judge::Judge>, defs: Vec<Value>) -> Self {
        let rows = Rows { io: io.clone(), defs: Arc::new(defs), state: Arc::default() };
        let table = Table::new(Arc::new(rows.clone()));
        let stop = table.stopper();
        io.on_stop(move |call| stop(call, STOPPED));
        Self { io, judge, rows, table }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.rows.state.lock().unwrap()
    }

    /// The model's call about to run (see [`State::current`]).
    pub fn begin(&self, call: &str) {
        let mut s = self.lock();
        s.current = call.into();
        s.owned.remove(call); // some servers reuse call ids
    }
    /// Takes over the row of the call being dispatched.
    pub fn own_current(&self) -> String {
        let mut s = self.lock();
        let c = s.current.clone();
        s.owned.insert(c.clone());
        c
    }
    /// Whether the row and result events of this call come from here.
    pub fn owns(&self, call: &str) -> bool {
        self.lock().owned.contains(call)
    }
    pub fn whys(&self) -> HashMap<String, Value> {
        self.lock().whys.clone()
    }

    /// [`Table::wait`] that a follow-up cuts short: the model gets it before the results.
    pub async fn wait_or_follow(&self, all: bool) {
        tokio::select! {
            _ = self.table.wait(all) => {}
            _ = self.io.follow_arrived() => self.rows.idle(false).await,
        }
    }

    /// An open call the model was already told about, with the same tool and arguments.
    pub fn same(&self, tool: &str, args: &Value) -> Option<u64> {
        let norm = |n: &str| n.strip_prefix("agent.").unwrap_or(n).replace('.', "__");
        let tool = norm(tool);
        self.table.open_like(|u| u.args == *args && norm(&u.tool) == tool)
    }

    /// `fut` as the unit's work: cards and tools inside it find their row.
    pub fn scoped<F: Future<Output = Value>>(&self, key: u64, fut: F) -> impl Future<Output = Value> {
        NOW.scope(Now { work: self.clone(), key }, fut)
    }

    /// Runs `fut` as the unit's work, in a task that Stop can abort, and records how it ended.
    pub async fn run(&self, key: u64, fut: impl Future<Output = Value> + Send + 'static) -> Value {
        self.table.run(key, self.scoped(key, fut)).await
    }

    pub async fn close_row(&self, call: &str, tool: &str, args: &Value, v: &Value, images: usize) {
        self.rows.close(call, tool, args, v, images).await;
    }

    /// Asks for the user's OK (through the judge first).
    pub async fn approve(&self, call: &str, name: &str, args: &Value) -> crate::judge::Answer {
        let mut ev = json!({"ev": "approve", "call": call, "name": name, "args": args});
        crate::shell::card_into(&mut ev, &self.io.allow, name, args);
        crate::sites::card_into(&mut ev, &self.io.sites, name, args);
        crate::judge::approve(&self.io, &self.judge, call, name, args, ev).await
    }

    /// A direct call: its result, or its status once it takes too long.
    async fn direct(&self, tool: Arc<dyn Tool<Turn>>, args: Value) -> Value {
        let name = tool.name();
        if let Some(k) = self.same(&name, &args) {
            let mut v = self.detach(k, None, false);
            v["note"] = "this exact call is already open: nothing new was started. Its result comes later by itself.".into();
            return v;
        }
        let call = self.own_current();
        let asks = tool.needs_approval(&args);
        let key = self.add(Some(call.clone()), &name, args.clone(), if asks { Phase::Queued } else { Phase::Running });
        let mut ch = self.subscribe();
        let me = self.clone();
        tokio::spawn(async move {
            let w = me.clone();
            me.run(key, async move {
                if asks {
                    if let Some(v) = w.approve(&call, &tool.name(), &args).await.refusal(gotoku::agent::DECLINED) {
                        return v;
                    }
                    w.phase(key, Phase::Running).await; // the judge or the reviewer said yes
                }
                match tool.call(&mut Turn::default(), args).await {
                    Ok(o) => o.value,
                    Err(e) => json!({"error": e.to_string()}),
                }
            })
            .await
        });
        loop {
            ch.borrow_and_update();
            let (result, phase, since) = self.get(key, |u| (u.result.clone(), u.phase, u.since));
            if let Some(v) = result {
                return v;
            }
            let at = since + if phase == Phase::Asking { self.limits.ask } else { self.limits.run };
            if Instant::now() >= at {
                let mut v = self.detach(key, None, true);
                v["note"] = if phase == Phase::Running { NOTE_RUNNING } else { NOTE_WAITING }.into();
                return v;
            }
            tokio::select! {
                _ = ch.changed() => {}
                _ = sleep_until(at) => {}
            }
        }
    }
}

/// A tool whose call may outlive the round. It asks for the user's OK itself, so the loop never does.
pub struct Later {
    tool: Arc<dyn Tool<Turn>>,
    work: Work,
}

impl Later {
    pub fn all(tools: Vec<Box<dyn Tool<Turn>>>, work: &Work) -> Vec<Box<dyn Tool<Turn>>> {
        tools.into_iter().map(|t| Box::new(Later { tool: Arc::from(t), work: work.clone() }) as Box<dyn Tool<Turn>>).collect()
    }
}

#[async_trait]
impl Tool<Turn> for Later {
    fn schema(&self) -> Value {
        self.tool.schema()
    }
    fn result_chars(&self) -> usize {
        self.tool.result_chars()
    }
    async fn call(&self, _: &mut Turn, args: Value) -> Result<Output> {
        Ok(self.work.direct(Arc::clone(&self.tool), args).await.into())
    }
}

/// The `wait` tool: the results themselves arrive with the next round (see [`Work::take_late`]).
pub struct Wait(pub Work);

#[async_trait]
impl Tool<Turn> for Wait {
    fn schema(&self) -> Value {
        function(
            "wait",
            "Wait for the next result of a call that is still waiting or running. Use it only when nothing else can be done without that result.",
            json!({"for": {"type": "string", "description": "the id or a few words on what you wait for"}}),
            &["for"],
        )
    }
    async fn call(&self, _: &mut Turn, _: Value) -> Result<Output> {
        if self.0.late_counts() == (0, 0) {
            anyhow::bail!("nothing is waiting or running: go on, or finish");
        }
        self.0.wait_or_follow(false).await;
        let note = if self.0.io.has_follow() { "the user sent a message; it is below" } else { "the result is below" };
        Ok(json!({"ok": true, "note": note}).into())
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use gotoku::later::{Limits, TURN_STOPPED};
    use std::time::Duration;
    use tokio::io::{AsyncBufReadExt, BufReader};

    /// A panel that answers each card by `yes(event)` after `after`; keeps every event.
    pub fn panel(answer: impl Fn(&Value) -> Option<(Duration, bool)> + Send + 'static) -> (Io, Arc<Mutex<Vec<Value>>>) {
        let (w, r) = tokio::io::duplex(1 << 16);
        let io = Io::new(w);
        let seen: Arc<Mutex<Vec<Value>>> = Default::default();
        let (io2, seen2) = (io.clone(), Arc::clone(&seen));
        tokio::spawn(async move {
            let mut lines = BufReader::new(r).lines();
            while let Ok(Some(l)) = lines.next_line().await {
                let e: Value = serde_json::from_str(&l).unwrap();
                if e["ev"] == "approve" {
                    if let Some((after, ok)) = answer(&e) {
                        let (io, id) = (io2.clone(), e["id"].clone());
                        tokio::spawn(async move {
                            tokio::time::sleep(after).await;
                            io.answer(json!({"id": id, "ok": ok}));
                        });
                    }
                }
                seen2.lock().unwrap().push(e);
            }
        });
        (io, seen)
    }

    pub fn quick() -> Limits {
        Limits { ask: Duration::from_millis(100), run: Duration::from_millis(200) }
    }

    struct Slow {
        ms: u64,
        ask: bool,
    }
    #[async_trait]
    impl Tool<Turn> for Slow {
        fn schema(&self) -> Value {
            function("slow", "", json!({}), &[])
        }
        fn needs_approval(&self, _: &Value) -> bool {
            self.ask
        }
        async fn call(&self, _: &mut Turn, args: Value) -> Result<Output> {
            tokio::time::sleep(Duration::from_millis(self.ms)).await;
            Ok(json!({"ok": true, "n": args["n"]}).into())
        }
    }

    fn work(io: Io) -> Work {
        let mut w = Work::new(io, None, vec![]);
        w.limits = quick();
        w
    }
    fn slow(ms: u64, ask: bool) -> Arc<dyn Tool<Turn>> {
        Arc::new(Slow { ms, ask })
    }
    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[tokio::test]
    async fn quick_calls_answer_and_slow_ones_come_later() {
        let (io, _) = panel(|_| None);
        let w = work(io);
        assert_eq!(w.direct(slow(1, false), json!({"n": 1})).await, json!({"ok": true, "n": 1}));
        assert!(w.take_late().is_none());
        let v = w.direct(slow(400, false), json!({"n": 2})).await;
        assert_eq!((v["status"].as_str(), v["id"].as_str()), (Some("running"), Some("w1")));
        // the same call again starts nothing
        assert_eq!(w.direct(slow(400, false), json!({"n": 2})).await["id"], "w1");
        assert!(w.take_late().is_none() && w.late_counts() == (0, 1));
        w.wait(false).await;
        assert_eq!(serde_json::from_str::<Value>(&w.take_late().unwrap()).unwrap(), json!({"id": "w1", "tool": "slow", "result": {"ok": true, "n": 2}}));
        assert!(w.take_late().is_none() && w.late_counts() == (0, 0), "handed over once");
    }

    #[tokio::test]
    async fn a_card_waits_without_holding_the_model() {
        let (io, seen) = panel(|e| match e["args"]["n"].as_u64() {
            Some(1) => Some((ms(10), true)),
            Some(2) => Some((ms(300), true)),
            Some(3) => Some((ms(300), false)),
            _ => None,
        });
        let w = work(io);
        assert_eq!(w.direct(slow(1, true), json!({"n": 1})).await["ok"], true, "answered in time");
        let a = w.direct(slow(1, true), json!({"n": 2})).await;
        assert_eq!((a["status"].as_str(), a["id"].as_str()), (Some("waiting"), Some("w1")));
        assert_eq!(w.direct(slow(1, true), json!({"n": 3})).await["id"], "w2");
        w.wait(true).await;
        let late = w.take_late().unwrap();
        assert!(late.contains(r#""n":2"#) && late.contains("declined"), "{late}");
        // never answered: the turn's end takes the card back and nothing ran
        assert_eq!(w.direct(slow(1, true), json!({"n": 4})).await["status"], "waiting");
        let late = w.stop_all().await.unwrap();
        assert!(late.contains(TURN_STOPPED) && !late.contains(r#""ok""#), "{late}");
        tokio::time::sleep(ms(20)).await;
        assert!(seen.lock().unwrap().iter().any(|e| e["ev"] == "withdraw"));
    }

    /// Asks from inside its call, as the shell does.
    struct Inside(Io);
    #[async_trait]
    impl Tool<Turn> for Inside {
        fn schema(&self) -> Value {
            function("run_shell", "", json!({}), &[])
        }
        async fn call(&self, _: &mut Turn, _: Value) -> Result<Output> {
            ask(&self.0, json!({"ev": "approve"})).await?;
            tokio::time::sleep(ms(5000)).await;
            Ok(json!({}).into())
        }
    }

    #[tokio::test]
    async fn a_stopped_command_still_says_who_allowed_it() {
        let (io, seen) = panel(|_| Some((ms(5), true)));
        let w = work(io.clone());
        w.begin("a");
        assert_eq!(w.direct(Arc::new(Inside(io.clone())), json!({})).await["status"], "running");
        io.answer(json!({"stop": "a"}));
        w.wait(true).await;
        assert_eq!(w.whys()["a"]["by"], "you");
        tokio::time::sleep(ms(20)).await;
        assert_eq!(seen.lock().unwrap().iter().rfind(|e| e["ev"] == "idle").map_or(json!(false), |e| e["on"].clone()), false);
    }

    #[tokio::test]
    async fn stop_on_a_row_ends_only_that_call() {
        let (io, _) = panel(|_| None);
        let w = work(io.clone());
        w.begin("a");
        w.direct(slow(5000, false), json!({"n": 1})).await;
        w.begin("b");
        w.direct(slow(400, false), json!({"n": 2})).await;
        io.answer(json!({"stop": "a"}));
        w.wait(true).await;
        let late = w.take_late().unwrap();
        assert!(late.contains(STOPPED) && late.contains(r#""n":2"#), "{late}");
        assert!(w.owns("a") && w.whys().contains_key("b"));
    }
}
