//! The log for tuning the agent (off unless Settings switch it on): one JSONL file per turn in
//! `<state>/log/<day>/<time>-<conversation>.jsonl`, on this PC only. API keys are blanked and pictures are
//! written as their type and size.

use std::collections::HashMap;
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime};

use async_trait::async_trait;
use gotoku::{Delta, Llm, Message};
use serde_json::{json, Value};

/// All logs together; the oldest go first.
const CAP: u64 = 500 << 20;
/// Chars of a call's arguments or result.
const CUT: usize = 20_000;

/// Shared by everything in a turn. Default: off, and every call does nothing.
#[derive(Clone, Default)]
pub struct Log(Arc<Mutex<Option<Turn>>>);

struct Turn {
    file: std::fs::File,
    start: Instant,
    secrets: Vec<String>,
    /// Per purpose, the last request's messages and tools: the next one writes only what differs.
    sent: HashMap<&'static str, (Vec<Value>, Vec<Value>)>,
    /// Call id → when it began, when it began to run, and the run_code call it is part of.
    calls: HashMap<String, (Instant, Option<Instant>, Option<String>)>,
    ended: bool,
}

fn dir(state: &Path) -> PathBuf {
    state.join("log")
}

/// The part of a file name that says whose it is.
fn suffix(conv: &str) -> String {
    let safe: String = conv.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect();
    format!("-{safe}.jsonl")
}

/// Every log file with its size and age.
fn files(state: &Path) -> Vec<(PathBuf, u64, SystemTime)> {
    let days = std::fs::read_dir(dir(state)).into_iter().flatten().flatten();
    days.flat_map(|d| std::fs::read_dir(d.path()).into_iter().flatten().flatten())
        .filter_map(|f| {
            let m = f.metadata().ok()?;
            Some((f.path(), m.len(), m.modified().ok()?))
        })
        .collect()
}

fn remove(path: &Path) {
    let _ = std::fs::remove_file(path);
    // the day's folder, once empty
    if let Some(d) = path.parent() {
        let _ = std::fs::remove_dir(d);
    }
}

/// Deletes logs older than `keep`, then the oldest until the rest is under `cap` bytes.
fn clean(state: &Path, keep: Duration, cap: u64) {
    let mut all = files(state);
    all.sort_by_key(|f| std::cmp::Reverse(f.2));
    let mut total = 0;
    for (path, size, at) in all {
        total += size;
        if total > cap || at.elapsed().is_ok_and(|age| age > keep) {
            remove(&path);
        }
    }
}

/// Deletes one conversation's logs.
pub fn forget(state: &Path, conv: &str) {
    let end = suffix(conv);
    for (path, ..) in files(state) {
        // the time before the first '-' has none of its own
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
        if name.find('-').is_some_and(|i| name[i..] == end) {
            remove(&path);
        }
    }
}

pub fn clear(state: &Path) {
    let _ = std::fs::remove_dir_all(dir(state));
}

/// For Settings: how much there is, and where.
pub fn info(state: &Path) -> Value {
    json!({"bytes": files(state).iter().map(|f| f.1).sum::<u64>(), "dir": dir(state)})
}

/// Pictures (data URLs) become their type and size.
fn no_pictures(v: &mut Value) {
    match v {
        Value::String(s) if s.starts_with("data:") => {
            if let Some((mime, data)) = s[5..].split_once(";base64,") {
                *s = format!("[{mime}, {} bytes]", data.len() / 4 * 3);
            }
        }
        Value::Array(a) => a.iter_mut().for_each(no_pictures),
        Value::Object(o) => o.values_mut().for_each(no_pictures),
        _ => {}
    }
}

fn cut(v: &Value) -> Value {
    let s = v.to_string();
    if s.chars().count() <= CUT {
        v.clone()
    } else {
        gotoku::text::truncate(&s, CUT).into()
    }
}

impl Turn {
    fn write(&mut self, ev: &str, mut v: Value) {
        no_pictures(&mut v);
        v["ev"] = ev.into();
        v["t"] = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true).into();
        let mut line = v.to_string();
        for s in &self.secrets {
            line = line.replace(s.as_str(), "[key]");
        }
        line.push('\n');
        // a full disk must not end the turn
        let _ = self.file.write_all(line.as_bytes());
    }
}

impl Log {
    fn lock(&self) -> MutexGuard<'_, Option<Turn>> {
        self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn on(&self) -> bool {
        self.lock().is_some()
    }

    /// Starts this turn's file, after dropping what is too old. `secrets` never reach it.
    pub fn open(&self, state: &Path, conv: &str, days: u64, tz_offset_h: i32, secrets: Vec<String>) -> std::io::Result<()> {
        clean(state, Duration::from_secs(days * 86_400), CAP);
        let now = chrono::Utc::now() + chrono::Duration::hours(tz_offset_h.into());
        let day = dir(state).join(now.format("%Y-%m-%d").to_string());
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&day)?;
        let path = day.join(format!("{}{}", now.format("%H%M%S%3f"), suffix(conv)));
        let file = std::fs::OpenOptions::new().create(true).append(true).mode(0o600).open(path)?;
        let secrets = secrets.into_iter().filter(|s| s.len() >= 8).collect();
        *self.lock() = Some(Turn { file, start: Instant::now(), secrets, sent: HashMap::new(), calls: HashMap::new(), ended: false });
        Ok(())
    }

    pub fn write(&self, ev: &str, v: Value) {
        if let Some(t) = self.lock().as_mut() {
            t.write(ev, v);
        }
    }

    /// The turn's last line; only the first one counts.
    pub fn end(&self, reason: &str, mut v: Value) {
        if let Some(t) = self.lock().as_mut() {
            if !std::mem::replace(&mut t.ended, true) {
                v["reason"] = reason.into();
                v["ms"] = (t.start.elapsed().as_millis() as u64).into();
                t.write("end", v);
            }
        }
    }

    pub fn started(&self, call: &str, of: Option<&str>) {
        if let Some(t) = self.lock().as_mut() {
            t.calls.insert(call.into(), (Instant::now(), None, of.map(str::to_owned)));
        }
    }

    pub fn running(&self, call: &str) {
        if let Some(c) = self.lock().as_mut().and_then(|t| t.calls.get_mut(call)) {
            c.1.get_or_insert_with(Instant::now);
        }
    }

    pub fn call(&self, call: &str, tool: &str, args: &Value, result: &Value, why: &Value) {
        let mut g = self.lock();
        let Some(t) = g.as_mut() else { return };
        let mut v = json!({"call": call, "tool": tool, "args": cut(&crate::shell::shown_args(args)), "result": cut(result), "why": why});
        if let Some((began, ran, of)) = t.calls.remove(call) {
            let ran = ran.unwrap_or(began);
            v["wait_ms"] = (ran.duration_since(began).as_millis() as u64).into();
            v["run_ms"] = (ran.elapsed().as_millis() as u64).into();
            v["of"] = of.into();
        }
        t.write("call", v);
    }

    /// The `request` line: the leading messages that equal the last request's are only counted.
    fn request(&self, purpose: &'static str, model: &str, messages: &[Message], tools: &[Value]) {
        let mut g = self.lock();
        let Some(t) = g.as_mut() else { return };
        let all: Vec<Value> = messages.iter().map(|m| serde_json::to_value(m).unwrap_or_default()).collect();
        let (before, old_tools) = t.sent.remove(purpose).unwrap_or_default();
        let same = before.iter().zip(&all).take_while(|(a, b)| a == b).count();
        let mut v = json!({"purpose": purpose, "model": model, "same": same, "messages": &all[same..]});
        if old_tools != tools {
            v["tools"] = tools.into();
        }
        t.write("request", v);
        t.sent.insert(purpose, (all, tools.to_vec()));
    }

    /// One model call, with its `request` and `reply` lines.
    pub async fn chat(
        &self,
        purpose: &'static str,
        model: &str,
        llm: &dyn Llm,
        messages: &[Message],
        tools: &[Value],
        on_delta: &mut (dyn for<'d> FnMut(Delta<'d>) + Send),
    ) -> anyhow::Result<gotoku::Reply> {
        if !self.on() {
            return llm.chat(messages, tools, on_delta).await;
        }
        self.request(purpose, model, messages, tools);
        let start = Instant::now();
        let mut first = None;
        let r = {
            let mut cb = |d: Delta<'_>| {
                first.get_or_insert_with(|| start.elapsed().as_millis() as u64);
                on_delta(d);
            };
            llm.chat(messages, tools, &mut cb).await
        };
        let mut v = json!({"purpose": purpose, "first_ms": first, "ms": start.elapsed().as_millis() as u64});
        match &r {
            Ok(r) => {
                v["message"] = serde_json::to_value(&r.message).unwrap_or_default();
                v["reasoning"] = r.message.reasoning.as_deref().into();
                v["usage"] = serde_json::to_value(&r.usage).unwrap_or_default();
                v["finish"] = r.finish_reason.as_deref().into();
            }
            Err(e) => v["error"] = format!("{e:#}").into(),
        }
        self.write("reply", v);
        r
    }
}

/// An [`Llm`] whose calls are logged.
pub struct Logged<'a> {
    pub inner: &'a dyn Llm,
    pub log: &'a Log,
    pub purpose: &'static str,
}

#[async_trait]
impl Llm for Logged<'_> {
    async fn chat(&self, messages: &[Message], tools: &[Value], on_delta: &mut (dyn for<'d> FnMut(Delta<'d>) + Send)) -> anyhow::Result<gotoku::Reply> {
        self.log.chat(self.purpose, "", self.inner, messages, tools, on_delta).await
    }
}

/// Writes irori-agent's and gotoku's warnings (retries, refusals, failed saves) to the log.
pub struct Warnings(pub Log);

impl tracing::Subscriber for Warnings {
    fn enabled(&self, m: &tracing::Metadata<'_>) -> bool {
        *m.level() <= tracing::Level::WARN
    }
    fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }
    fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
    fn event(&self, e: &tracing::Event<'_>) {
        struct Fields(serde_json::Map<String, Value>);
        impl tracing::field::Visit for Fields {
            fn record_debug(&mut self, f: &tracing::field::Field, v: &dyn std::fmt::Debug) {
                self.0.insert(f.name().into(), format!("{v:?}").into());
            }
        }
        let mut f = Fields(Default::default());
        e.record(&mut f);
        f.0.insert("from".into(), e.metadata().target().into());
        self.0.write("warn", Value::Object(f.0));
    }
    fn enter(&self, _: &tracing::span::Id) {}
    fn exit(&self, _: &tracing::span::Id) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("irori-log-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    fn lines(state: &Path) -> Vec<Value> {
        let all = files(state);
        assert_eq!(all.len(), 1);
        std::fs::read_to_string(&all[0].0).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect()
    }

    #[test]
    fn off_until_opened_and_blanks_keys_and_pictures() {
        let d = state("blank");
        let log = Log::default();
        log.write("turn", json!({}));
        assert!(files(&d).is_empty());
        log.open(&d, "c", 30, 9, vec!["sk-secret-123".into()]).unwrap();
        log.write("turn", json!({"text": "key sk-secret-123", "img": [{"url": "data:image/png;base64,AAAAAAAA"}]}));
        log.started("a", None);
        log.running("a");
        log.call("a", "run_shell", &json!({"command": "ls"}), &json!({"out": "x".repeat(30_000)}), &json!({"by": "you"}));
        log.end("done", json!({}));
        log.end("failed", json!({}));
        let l = lines(&d);
        assert_eq!(l[0]["text"], "key [key]");
        assert_eq!(l[0]["img"][0]["url"], "[image/png, 6 bytes]");
        assert!(l[1]["result"].as_str().unwrap().chars().count() < 21_000 && l[1]["wait_ms"].is_u64());
        assert_eq!(l.iter().filter(|v| v["ev"] == "end").count(), 1);
        clear(&d);
    }

    #[test]
    fn requests_after_the_first_write_only_what_is_new() {
        let d = state("diff");
        let log = Log::default();
        log.open(&d, "c", 30, 0, vec![]).unwrap();
        let mut msgs = vec![Message::new("system", "s"), Message::new("user", "q")];
        let tools = [json!({"name": "a"})];
        log.request("reply", "m", &msgs, &tools);
        msgs.push(Message::new("assistant", "a"));
        log.request("reply", "m", &msgs, &tools);
        let l = lines(&d);
        assert_eq!((l[0]["same"].as_u64(), l[0]["messages"].as_array().unwrap().len()), (Some(0), 2));
        assert_eq!((l[1]["same"].as_u64(), l[1]["messages"].as_array().unwrap().len()), (Some(2), 1));
        assert!(l[0]["tools"].is_array() && l[1]["tools"].is_null());
        clear(&d);
    }

    #[test]
    fn forgets_one_conversation_and_keeps_under_the_cap() {
        let d = state("clean");
        for c in ["a-1", "b-a-1", "c"] {
            let log = Log::default();
            log.open(&d, c, 30, 0, vec![]).unwrap();
            log.write("turn", json!({}));
        }
        forget(&d, "a-1");
        assert_eq!(files(&d).len(), 2);
        clean(&d, Duration::from_secs(3600), 1);
        assert!(files(&d).is_empty());
        clear(&d);
    }
}
