//! Tool calls that may outlive the model's round.
//!
//! Every call runs in a task of its own as a [`Unit`]. The model gets the result when it comes within
//! [`Limits`]; otherwise it gets a status (`waiting`: the user has not said yes, nothing ran yet;
//! `running`) with an id, goes on with other work, and the result is handed over before a later round
//! (see [`Work::take_late`]). Rows in the panel follow the unit itself, not what the model was told.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::future::Future;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use anyhow::Result;
use async_trait::async_trait;
use gotoku::tool::{function, Output, Tool};
use gotoku::Part;
use serde_json::{json, Value};
use tokio::sync::watch;
use tokio::time::{sleep_until, Instant};

use crate::proto::Io;
use crate::Turn;

/// How long the model waits before it goes on without the result.
#[derive(Clone, Copy)]
pub struct Limits {
    /// A card nobody answered.
    pub ask: Duration,
    /// A call that started and has not finished.
    pub run: Duration,
}

pub const LIMITS: Limits = Limits { ask: Duration::from_secs(3), run: Duration::from_secs(5) };
/// Chars of one late result the model gets.
const MAX_LATE: usize = 8000;

pub const NOTE_WAITING: &str = "waiting = the user has not approved it yet: it has NOT run. The result comes later by itself. Go on with work that does not depend on it; do not call it again, and do not say it is done.";
pub const NOTE_RUNNING: &str = "running = it started and has not finished. The result comes later by itself. Go on with work that does not depend on it; do not call it again, and do not say it is done.";
pub const STOPPED: &str = "the user stopped it while it was running";
pub const TURN_STOPPED: &str = "the user stopped the turn";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Phase {
    /// Not started: behind another call, or the judge is reading it.
    Queued,
    /// Its card is up.
    Asking,
    Running,
}

impl Phase {
    fn name(self) -> &'static str {
        match self {
            Phase::Queued => "queued",
            Phase::Asking => "asking",
            Phase::Running => "running",
        }
    }
    /// What the model reads.
    pub fn status(self) -> &'static str {
        if self == Phase::Running {
            "running"
        } else {
            "waiting"
        }
    }
}

pub struct Unit {
    /// The panel's row (None: a value inside a run_code result, which has no row).
    call: Option<String>,
    pub tool: String,
    pub args: Value,
    pub phase: Phase,
    pub since: Instant,
    pub result: Option<Value>,
    /// Pictures it returned that the model has not been given yet.
    images: Vec<Part>,
    /// What the model knows it by, once it was told that it is still open.
    pub id: Option<String>,
    /// Its result goes to the model as a late result (calls inside a waiting program have an id but
    /// only the program's own result is handed over).
    late: bool,
    abort: Option<tokio::task::AbortHandle>,
    /// Why it was aborted.
    cancel: Option<&'static str>,
}

#[derive(Default)]
struct State {
    units: BTreeMap<u64, Unit>,
    next: u64,
    ids: u64,
    /// The model's call being dispatched (the loop runs them one after another).
    current: String,
    /// Calls whose rows and results are ours.
    owned: HashSet<String>,
    whys: HashMap<String, Value>,
    /// run_code programs that have not wound up yet.
    programs: usize,
    /// The turn is over: nothing starts any more.
    closed: bool,
}

#[derive(Clone)]
pub struct Work {
    pub io: Io,
    pub judge: Option<crate::judge::Judge>,
    pub shell_allow: Option<Vec<String>>,
    /// irori's definitions, for the "why" chip.
    defs: Arc<Vec<Value>>,
    pub limits: Limits,
    state: Arc<Mutex<State>>,
    changed: watch::Sender<()>,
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
pub async fn ask(io: &Io, mut ev: Value) -> Result<Value> {
    let Ok(now) = NOW.try_with(Clone::clone) else { return io.ask(ev).await };
    if let Some(call) = now.work.lock().units.get(&now.key).and_then(|u| u.call.clone()) {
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
    pub fn new(io: Io, judge: Option<crate::judge::Judge>, shell_allow: Option<Vec<String>>, defs: Vec<Value>) -> Self {
        let w = Self { io, judge, shell_allow, defs: Arc::new(defs), limits: LIMITS, state: Default::default(), changed: watch::channel(()).0 };
        let state = Arc::downgrade(&w.state);
        w.io.on_stop(move |call| {
            // the abort ends the task, and its finish() tells the panel and the model
            if let Some(s) = state.upgrade() {
                for u in s.lock().unwrap().units.values_mut().filter(|u| u.call.as_deref() == Some(call) && u.phase == Phase::Running && u.result.is_none()) {
                    if let Some(a) = &u.abort {
                        u.cancel = Some(STOPPED);
                        a.abort();
                    }
                }
            }
        });
        w
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }
    pub fn subscribe(&self) -> watch::Receiver<()> {
        self.changed.subscribe()
    }
    fn bump(&self) {
        self.changed.send_replace(());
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

    pub fn add(&self, call: Option<String>, tool: &str, args: Value, phase: Phase) -> u64 {
        let mut s = self.lock();
        s.next += 1;
        let key = s.next;
        s.units.insert(key, Unit { call, tool: tool.into(), args, phase, since: Instant::now(), result: None, images: Vec::new(), id: None, late: false, abort: None, cancel: None });
        key
    }
    pub fn get<T>(&self, key: u64, f: impl FnOnce(&Unit) -> T) -> T {
        f(&self.lock().units[&key])
    }

    /// Keeps a call's pictures for the model; set before the call finishes.
    pub fn put_images(&self, key: u64, images: Vec<Part>) {
        self.lock().units.get_mut(&key).expect("unit").images = images;
    }
    /// The pictures of finished calls the model has not been given yet.
    pub fn take_images(&self) -> Vec<Part> {
        self.lock().units.values_mut().filter(|u| u.result.is_some()).flat_map(|u| std::mem::take(&mut u.images)).collect()
    }

    pub async fn phase(&self, key: u64, phase: Phase) {
        let call = {
            let mut s = self.lock();
            let u = s.units.get_mut(&key).expect("unit");
            if u.phase == phase || u.result.is_some() {
                return;
            }
            (u.phase, u.since) = (phase, Instant::now());
            u.call.clone()
        };
        if let Some(c) = call {
            self.io.emit(json!({"ev": "phase", "call": c, "phase": phase.name()})).await;
        }
        self.bump();
    }

    /// An open call the model was already told about, with the same tool and arguments.
    pub fn same(&self, tool: &str, args: &Value) -> Option<u64> {
        let norm = |n: &str| n.strip_prefix("agent.").unwrap_or(n).replace('.', "__");
        let tool = norm(tool);
        self.lock().units.iter().find(|(_, u)| u.id.is_some() && u.result.is_none() && u.args == *args && norm(&u.tool) == tool).map(|(k, _)| *k)
    }

    /// Runs `fut` as the unit's work, in a task that Stop can abort, and records how it ended.
    pub async fn run(&self, key: u64, fut: impl Future<Output = Value> + Send + 'static) -> Value {
        let task = {
            let mut s = self.lock();
            let closed = s.closed;
            let u = s.units.get_mut(&key).expect("unit");
            if let Some(v) = &u.result {
                return v.clone(); // cancelled before its turn came
            }
            // still a task, so the end is recorded in one place
            let fut = async move { if closed { json!({"error": TURN_STOPPED}) } else { fut.await } };
            let t = tokio::spawn(NOW.scope(Now { work: self.clone(), key }, fut));
            u.abort = Some(t.abort_handle());
            t
        };
        let v = match task.await {
            Ok(v) => v,
            Err(e) if e.is_cancelled() => json!({"error": self.get(key, |u| u.cancel).unwrap_or(TURN_STOPPED)}),
            Err(e) => json!({"error": format!("the tool crashed: {e}")}),
        };
        self.finish(key, v.clone()).await;
        v
    }

    /// Records the result, and closes the panel's row.
    pub async fn finish(&self, key: u64, v: Value) {
        let row = {
            let mut s = self.lock();
            let u = s.units.get_mut(&key).expect("unit");
            if u.result.is_some() {
                return;
            }
            u.result = Some(v.clone());
            if let (Some(why), Some(c), true) = (u.cancel, &u.call, u.phase != Phase::Running) {
                self.io.set_why(c, json!({"by": "declined", "note": format!("Never ran: {why}")}));
            }
            u.abort = None;
            u.call.clone().map(|c| (c, u.tool.clone(), u.args.clone(), u.images.len()))
        };
        if let Some((call, tool, args, images)) = row {
            self.close_row(&call, &tool, &args, &v, images).await;
        }
        self.bump();
    }

    pub async fn close_row(&self, call: &str, tool: &str, args: &Value, v: &Value, images: usize) {
        let why = crate::why::of(self.io.take_why(call), tool, args, v, &self.defs);
        self.lock().whys.insert(call.into(), why.clone());
        self.io
            .emit(json!({"ev": "result", "id": call, "name": crate::tools::api_name(tool), "ok": v.get("error").is_none(),
                         "result": gotoku::text::truncate(&v.to_string(), crate::SHOWN_RESULT), "images": images, "why": why}))
            .await;
    }

    /// Ends a call that has not started (its card is taken back); one that is running goes on.
    pub async fn cancel_unstarted(&self, key: u64, why: &'static str) {
        let abort = {
            let mut s = self.lock();
            let u = s.units.get_mut(&key).expect("unit");
            if u.result.is_some() || u.phase == Phase::Running {
                return;
            }
            u.cancel = Some(why);
            u.abort.clone()
        };
        match abort {
            Some(a) => a.abort(),
            None => self.finish(key, json!({"error": why})).await,
        }
    }

    /// Asks for the user's OK (through the judge first).
    pub async fn approve(&self, call: &str, name: &str, args: &Value) -> bool {
        let mut ev = json!({"ev": "approve", "call": call, "name": name, "args": args});
        crate::shell::card_into(&mut ev, &self.shell_allow, name, args);
        crate::sites::card_into(&mut ev, name, args);
        crate::judge::approve(&self.io, &self.judge, call, name, args, ev).await
    }

    /// Tells the model to go on: gives the unit an id (or keeps `id`) and says how it stands.
    /// `late`: its result is handed over when it comes.
    pub fn detach(&self, key: u64, id: Option<&str>, late: bool) -> Value {
        let mut s = self.lock();
        let new = s.ids + 1;
        let u = s.units.get_mut(&key).expect("unit");
        let fresh = u.id.is_none() && id.is_none();
        let id = u.id.get_or_insert_with(|| id.map_or_else(|| format!("w{new}"), String::from)).clone();
        u.late |= late;
        let v = json!({"status": u.phase.status(), "id": id});
        if fresh {
            s.ids = new;
        }
        v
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
                    if !w.approve(&call, &tool.name(), &args).await {
                        return json!({"error": gotoku::agent::DECLINED});
                    }
                    w.phase(key, Phase::Running).await; // the judge said yes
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

    /// The results that came in since the model was last told, one JSON line each.
    pub fn take_late(&self) -> Option<String> {
        let mut lines = Vec::new();
        for u in self.lock().units.values_mut().filter(|u| u.late) {
            let Some(v) = &u.result else { continue };
            u.late = false;
            let s = v.to_string();
            let v = if s.chars().count() > MAX_LATE { gotoku::context::clip(&s, MAX_LATE).into() } else { v.clone() };
            lines.push(json!({"id": u.id, "tool": u.tool, "result": v}).to_string());
        }
        (!lines.is_empty()).then(|| lines.join("\n"))
    }

    /// (results ready to hand over, still open)
    pub fn late_counts(&self) -> (usize, usize) {
        let s = self.lock();
        let ready = s.units.values().filter(|u| u.late && u.result.is_some()).count();
        (ready, s.units.values().filter(|u| u.late).count() - ready)
    }

    /// Waits until a result is ready to hand over (`all`: until nothing is open).
    pub async fn wait(&self, all: bool) {
        let mut ch = self.subscribe();
        let mut told = false;
        loop {
            ch.borrow_and_update();
            let (ready, open) = self.late_counts();
            if open == 0 || (!all && ready > 0) {
                if told {
                    self.io.emit(json!({"ev": "idle", "on": false})).await;
                }
                return;
            }
            if !std::mem::replace(&mut told, true) {
                self.io.emit(json!({"ev": "idle"})).await;
            }
            let _ = ch.changed().await;
        }
    }

    pub fn program_started(&self) {
        self.lock().programs += 1;
    }
    pub fn program_ended(&self) {
        self.lock().programs -= 1;
        self.bump();
    }

    /// The turn is over: takes back every card, stops what runs, and returns the late results, the
    /// stopped ones included.
    pub async fn stop_all(&self) -> Option<String> {
        let open: Vec<u64> = {
            let mut s = self.lock();
            s.closed = true;
            for u in s.units.values_mut().filter(|u| u.result.is_none()) {
                u.cancel = Some(TURN_STOPPED);
                if let Some(a) = &u.abort {
                    a.abort();
                }
            }
            s.units.iter().filter(|(_, u)| u.result.is_none() && u.abort.is_none()).map(|(k, _)| *k).collect()
        };
        for k in open {
            self.finish(k, json!({"error": TURN_STOPPED})).await;
        }
        // aborted tasks drop their commands (and kill them) as they unwind
        let mut ch = self.subscribe();
        let _ = tokio::time::timeout(Duration::from_millis(500), async {
            loop {
                ch.borrow_and_update();
                {
                    let s = self.lock();
                    if s.programs == 0 && s.units.values().all(|u| u.result.is_some()) {
                        return;
                    }
                }
                let _ = ch.changed().await;
            }
        })
        .await;
        self.take_late()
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
        self.0.wait(false).await;
        Ok(json!({"ok": true, "note": "the result is below"}).into())
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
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
        let mut w = Work::new(io, None, None, vec![]);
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
