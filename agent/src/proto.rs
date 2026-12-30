//! The JSON Lines protocol with irori's State.qml.
//!
//! stdout: one event per line, `{"ev": ...}`. stdin: the request on the first line, then answers
//! to `approve` and `capture` events, `{"id": "<event id>", ...}` ("Always allow" adds `allow_site` for web_fetch, `allow_commands` for run_shell), and `{"stop": "<call id>"}` for one row.
//! A message sent while the turn runs is `{"follow": "<id>", "text": .., "attachments": [..]}`; it is told back with a `follow`
//! event when the model gets it. `{"unfollow": "<id>"}` takes it back unless it was handed over (`unfollow` event, `ok`). Closing stdin or killing the
//! process (Stop in the panel) stops the turn.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use anyhow::{anyhow, Result};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::{oneshot, Notify};

use crate::Attachment;

type Stop = Box<dyn Fn(&str) + Send>;
type Out = Box<dyn AsyncWrite + Send + Unpin>;

/// A message the user sent while the turn ran.
#[derive(Deserialize)]
pub struct Follow {
    #[serde(rename = "follow")]
    pub id: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub attachments: Vec<Attachment>,
}

/// Shared by the hooks and the tools: writes events, waits for answers.
#[derive(Clone)]
pub struct Io {
    out: Arc<tokio::sync::Mutex<Out>>,
    waiting: Arc<Mutex<HashMap<String, oneshot::Sender<Value>>>>,
    next: Arc<Mutex<u64>>,
    /// The input ended: nobody is left to answer a card.
    closed: Arc<std::sync::atomic::AtomicBool>,
    /// Call id → how its approval went (see [`crate::why`]).
    why: Arc<Mutex<HashMap<String, Value>>>,
    stop: Arc<Mutex<Option<Stop>>>,
    /// Sites web_fetch opens without asking.
    pub sites: crate::sites::Sites,
    /// Commands run_shell runs without asking.
    pub allow: crate::shell::Judge,
    /// Follow-ups not yet handed to the model, oldest first.
    follows: Arc<Mutex<Vec<Follow>>>,
    followed: Arc<Notify>,
    /// The tuning log; off unless the turn opens it.
    pub log: crate::log::Log,
}

/// A question nobody waits for any more: the panel takes its card back.
struct Asked {
    io: Io,
    id: String,
}

impl Drop for Asked {
    fn drop(&mut self) {
        let open = self.io.waiting.lock().unwrap().remove(&self.id).is_some();
        if let (true, Ok(rt)) = (open, tokio::runtime::Handle::try_current()) {
            let (io, id) = (self.io.clone(), self.id.clone());
            rt.spawn(async move { io.emit(json!({"ev": "withdraw", "id": id})).await });
        }
    }
}

impl Io {
    pub fn new(out: impl AsyncWrite + Send + Unpin + 'static) -> Self {
        Self { out: Arc::new(tokio::sync::Mutex::new(Box::new(out))), waiting: Arc::default(), next: Arc::default(), closed: Arc::default(), why: Arc::default(), stop: Arc::default(), sites: Default::default(), allow: crate::shell::Judge::new(None), follows: Default::default(), followed: Default::default(), log: Default::default() }
    }

    /// Writes one event line. A closed stdout (the panel went away) is ignored: the turn still finishes and is saved.
    pub async fn emit(&self, ev: Value) {
        let mut line = ev.to_string();
        line.push('\n');
        let mut o = self.out.lock().await;
        let _ = o.write_all(line.as_bytes()).await;
        let _ = o.flush().await;
    }

    pub fn set_why(&self, call: &str, why: Value) {
        self.why.lock().unwrap().insert(call.into(), why);
    }

    /// [`Io::set_why`] unless it is known already.
    pub fn note_why(&self, call: &str, why: Value) {
        self.why.lock().unwrap().entry(call.into()).or_insert(why);
    }

    pub fn take_why(&self, call: &str) -> Option<Value> {
        self.why.lock().unwrap().remove(call)
    }

    /// Sends `ev` with a fresh `id` and waits for the answer with the same id.
    pub async fn ask(&self, mut ev: Value) -> Result<Value> {
        let id = {
            let mut n = self.next.lock().unwrap();
            *n += 1;
            format!("q{n}")
        };
        let (tx, rx) = oneshot::channel();
        {
            let mut waiting = self.waiting.lock().unwrap();
            // dropped at once when the panel is gone, so the ask fails instead of waiting for ever
            if self.closed.load(std::sync::atomic::Ordering::Relaxed) {
                drop(tx);
            } else {
                waiting.insert(id.clone(), tx);
            }
        }
        let _asked = Asked { io: self.clone(), id: id.clone() };
        ev["id"] = id.clone().into();
        self.emit(ev).await;
        rx.await.map_err(|_| anyhow!("the panel closed before answering"))
    }

    /// What a `{"stop": "<call id>"}` line does (Stop on a row).
    pub fn on_stop(&self, f: impl Fn(&str) + Send + 'static) {
        *self.stop.lock().unwrap() = Some(Box::new(f));
    }

    pub fn has_follow(&self) -> bool {
        !self.follows.lock().unwrap().is_empty()
    }

    /// Hands over the follow-ups, so they can no longer be taken back.
    pub fn take_follows(&self) -> Vec<Follow> {
        std::mem::take(&mut *self.follows.lock().unwrap())
    }

    /// Waits until a follow-up is there.
    pub async fn follow_arrived(&self) {
        loop {
            let told = self.followed.notified();
            if self.has_follow() {
                return;
            }
            told.await;
        }
    }

    /// One line from the panel.
    pub fn answer(&self, v: Value) {
        // before the call goes on
        self.sites.add(v["allow_site"].as_str().map(String::from));
        self.allow.add(v["allow_commands"].as_array().into_iter().flatten().filter_map(|e| e.as_str().map(String::from)));
        if v["follow"].is_string() {
            if let Ok(f) = serde_json::from_value::<Follow>(v) {
                self.follows.lock().unwrap().push(f);
                self.followed.notify_waiters();
            }
        } else if let Some(id) = v["unfollow"].as_str() {
            let mut q = self.follows.lock().unwrap();
            let n = q.len();
            q.retain(|f| f.id != id);
            let ev = json!({"ev": "unfollow", "id": id, "ok": q.len() < n});
            drop(q);
            if let Ok(rt) = tokio::runtime::Handle::try_current() {
                let io = self.clone();
                rt.spawn(async move { io.emit(ev).await });
            }
        } else if let Some(call) = v["stop"].as_str() {
            if let Some(f) = &*self.stop.lock().unwrap() {
                f(call);
            }
        } else if let Some(tx) = v["id"].as_str().and_then(|id| self.waiting.lock().unwrap().remove(id)) {
            let _ = tx.send(v);
        }
    }

    /// Routes answer lines from `input` to `ask` until EOF. Dropping the senders at EOF fails
    /// every pending `ask`.
    pub async fn read_answers(&self, mut input: impl AsyncBufRead + Unpin) {
        let mut line = String::new();
        loop {
            line.clear();
            match input.read_line(&mut line).await {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
            let Ok(v) = serde_json::from_str::<Value>(line.trim()) else { continue };
            self.answer(v);
        }
        let mut waiting = self.waiting.lock().unwrap();
        self.closed.store(true, std::sync::atomic::Ordering::Relaxed);
        waiting.clear();
    }

    pub async fn error(&self, message: &str) {
        self.emit(json!({"ev": "error", "message": message})).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_follow_up_can_be_taken_back_until_it_is_handed_over() {
        let io = Io::new(tokio::io::sink());
        io.answer(json!({"follow": "f1", "text": "a"}));
        io.answer(json!({"follow": "f2", "text": "b"}));
        io.follow_arrived().await;
        io.answer(json!({"unfollow": "f1"}));
        let got = io.take_follows();
        assert_eq!(got.iter().map(|f| (f.id.as_str(), f.text.as_str())).collect::<Vec<_>>(), [("f2", "b")]);
        assert!(!io.has_follow());
    }

    #[tokio::test]
    async fn a_card_asked_after_the_panel_left_is_unanswered() {
        let io = Io::new(tokio::io::sink());
        io.read_answers(&b""[..]).await;
        assert!(io.ask(json!({"ev": "confirm"})).await.is_err());
    }

    #[tokio::test]
    async fn ask_waits_for_matching_answer() {
        let (w, mut r) = tokio::io::duplex(4096);
        let io = Io::new(w);
        let (mut feed, inp) = tokio::io::duplex(4096);
        let reader = io.clone();
        let rt = tokio::spawn(async move { reader.read_answers(tokio::io::BufReader::new(inp)).await });
        let asker = io.clone();
        let q = tokio::spawn(async move { asker.ask(json!({"ev": "approve", "name": "x"})).await });
        // read the event the panel sees
        let mut buf = vec![0u8; 256];
        let n = tokio::io::AsyncReadExt::read(&mut r, &mut buf).await.unwrap();
        let ev: Value = serde_json::from_slice(&buf[..n]).unwrap();
        assert_eq!(ev["ev"], "approve");
        assert_eq!(ev["id"], "q1");
        feed.write_all(b"not json\n{\"id\":\"zz\"}\n{\"id\":\"q1\",\"ok\":true}\n").await.unwrap();
        assert_eq!(q.await.unwrap().unwrap()["ok"], true);
        drop(feed);
        rt.await.unwrap();
    }

    #[tokio::test]
    async fn eof_fails_pending_questions() {
        let io = Io::new(tokio::io::sink());
        let asker = io.clone();
        let q = tokio::spawn(async move { asker.ask(json!({"ev": "capture"})).await });
        while io.waiting.lock().unwrap().is_empty() {
            tokio::task::yield_now().await;
        }
        io.read_answers(tokio::io::BufReader::new(tokio::io::empty())).await;
        assert!(q.await.unwrap().is_err());
    }
}
