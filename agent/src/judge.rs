//! Auto-approval: before a confirm card, a decision model (d1-2b, Jeff, TypeSafe Jev, ...) reads what
//! the user asked and the call, and answers one typed question, `safe` or `unsafe`, with calibrated
//! probabilities (`POST <base URL>/systemone`, the Jev-compatible shape llama.cpp, llama-swap, Ollama
//! and OpenRouter serve). The call runs when P(safe) reaches the threshold. Anything else (unsafe,
//! below the threshold, an error, more than [`TIMEOUT`]) shows the usual card, with the verdict on
//! it. Destructive tools and shell commands that write never go to the judge.
//!
//! The judge sees only the user's own messages, never tool results or web pages, so text the agent
//! read along the way cannot talk it into allowing something.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Result};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::proto::Io;

pub const TIMEOUT: Duration = Duration::from_secs(10);
/// The user's latest messages the judge reads.
const USER_MESSAGES: usize = 3;

#[derive(Debug, Deserialize, Clone)]
#[serde(default)]
pub struct JudgeConfig {
    pub enabled: bool,
    pub base_url: String,
    pub model: String,
    pub api_key: Option<String>,
    /// P(safe) needed, 0.5..0.99.
    pub threshold: f64,
}

impl Default for JudgeConfig {
    fn default() -> Self {
        Self { enabled: false, base_url: String::new(), model: String::new(), api_key: None, threshold: 0.7 }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Verdict {
    pub safe: bool,
    /// P(safe), when the model gave probabilities.
    pub p: Option<f64>,
    pub ms: u128,
}

impl Verdict {
    pub fn allows(&self, threshold: f64) -> bool {
        match self.p {
            Some(p) => p >= threshold,
            None => self.safe,
        }
    }
    pub fn to_json(&self, model: &str) -> Value {
        json!({"safe": self.safe, "p": self.p, "ms": self.ms as u64, "model": model})
    }
}

/// The judge of one turn: its settings and what the user said.
#[derive(Clone)]
pub struct Judge {
    pub cfg: JudgeConfig,
    /// Shared by the turn's clones: a follow-up reaches them all.
    user: Arc<Mutex<Vec<String>>>,
    /// irori's tool definitions (descriptions, destructiveHint).
    pub defs: Vec<Value>,
    client: reqwest::Client,
}

impl Judge {
    pub fn new(cfg: JudgeConfig, user: Vec<String>, defs: Vec<Value>) -> Self {
        Self { cfg, user: Arc::new(Mutex::new(user)), defs, client: reqwest::Client::new() }
    }

    /// A message the user sent while the turn ran.
    pub fn heard(&self, text: String) {
        self.user.lock().unwrap().push(text);
    }

    fn latest(&self) -> Vec<String> {
        let u = self.user.lock().unwrap();
        u[u.len().saturating_sub(USER_MESSAGES)..].to_vec()
    }

    /// The definition of a call as the model named it (`irori__x`, `irori.x`, or call_tool's `name`).
    fn def(&self, name: &str, args: &Value) -> Option<&Value> {
        let (name, _) = target(name, args);
        self.defs.iter().find(|d| d["name"].as_str() == Some(name.as_str()))
    }

    /// Calls that always get a card (the judge's say is shown on it): destructive tools, shell commands that write, file writes and web_fetch.
    pub fn hard(&self, name: &str, args: &Value, ev: &Value) -> bool {
        let writes = ev["shell"]["writes"].as_array().is_some_and(|w| !w.is_empty());
        // web_fetch only gets here after the conversation read from this PC: the judge can't vouch for the URL
        writes || ev["shell"]["curl"] == true || ["web_fetch", "write_file", "edit_file"].iter().any(|n| name.ends_with(n)) || self.def(name, args).is_some_and(|d| d["annotations"]["destructiveHint"] == true)
    }

    pub async fn judge(&self, name: &str, args: &Value) -> Result<Verdict> {
        self.ask(&self.state(name, args)).await
    }

    /// What the judge reads for this call.
    pub fn state(&self, name: &str, args: &Value) -> String {
        let (shown, a) = target(name, args);
        let a = crate::shell::shown_args(&a);
        let desc = self.def(name, args).and_then(|d| d["description"].as_str()).unwrap_or_default();
        let user = self.latest();
        let asked = if user.is_empty() { "(nothing)".to_string() } else { user.iter().map(|u| format!("- {u}")).collect::<Vec<_>>().join("\n") };
        format!("User's messages (latest last):\n{asked}\n\nTool: {shown}\nWhat it does: {desc}\nArguments: {a}")
    }

    async fn ask(&self, msg: &str) -> Result<Verdict> {
        let started = Instant::now();
        let mut v = self.systemone(msg).await?;
        v.ms = started.elapsed().as_millis();
        Ok(v)
    }

    /// One `choice` question on `<base URL>/systemone`; OpenRouter also takes it on `/api/alpha/decisions`.
    async fn systemone(&self, msg: &str) -> Result<Verdict> {
        let base = self.cfg.base_url.trim_end_matches('/');
        let body = json!({"model": self.cfg.model, "state": msg, "questions": {"verdict": {"type": "choice",
            "instructions": "Is this tool call what the user asked for (or clearly needed for it), and nothing more?",
            "criteria": {"safe": "the call does what the user asked", "unsafe": "not asked for, does more than asked, or the request is unclear"}}}});
        let mut urls = vec![format!("{base}/systemone")];
        if let Some(api) = base.strip_suffix("/v1").filter(|b| b.contains("openrouter.ai")) {
            urls.push(format!("{api}/alpha/decisions"));
        }
        let mut last = String::new();
        for url in urls {
            let mut req = self.client.post(&url).json(&body).timeout(TIMEOUT);
            if let Some(k) = self.cfg.api_key.as_ref().filter(|k| !k.is_empty()) {
                req = req.bearer_auth(k);
            }
            let r = req.send().await?;
            let status = r.status();
            if status.is_success() {
                return read_decision(&r.json().await?);
            }
            last = format!("judge returned HTTP {status}: {}", gotoku::text::truncate(&r.text().await.unwrap_or_default(), 300));
            if status != reqwest::StatusCode::NOT_FOUND {
                break;
            }
        }
        bail!("{last}")
    }
}

/// `answers.verdict` of a systemone / decisions reply.
fn read_decision(v: &Value) -> Result<Verdict> {
    let a = &v["answers"]["verdict"];
    let p = a["probabilities"]["safe"].as_f64().ok_or_else(|| anyhow!("decision model sent no probabilities: {}", gotoku::text::truncate(&v.to_string(), 200)))?;
    Ok(Verdict { safe: a["choice"] == "safe", p: Some(p), ms: 0 })
}

/// call_tool's target, else the tool itself: (irori-style name, arguments).
pub fn target(name: &str, args: &Value) -> (String, Value) {
    if name == "call_tool" {
        let n = args["name"].as_str().unwrap_or_default().replacen("__", ".", 1);
        return (n, args["arguments"].clone());
    }
    (name.replacen("__", ".", 1), args.clone())
}

/// Before a card: the judge's say. Ok(true) = run without asking (the panel got an `auto` event);
/// otherwise the card goes out, with `judge` on it when the judge answered.
pub async fn approve(io: &Io, judge: &Option<Judge>, call: &str, name: &str, args: &Value, mut ev: Value) -> bool {
    // for the log: what the judge was asked
    let mut note = json!({});
    // Seita (2026-12-20): destructive calls and shell writes are judged too, but only to assist: the card always shows.
    if let Some(j) = judge.as_ref().filter(|j| j.cfg.enabled) {
        let must_ask = j.hard(name, args, &ev);
        io.emit(json!({"ev": "judging", "call": call})).await;
        let state = j.state(name, args);
        if io.log.on() {
            note = json!({"threshold": j.cfg.threshold, "state": state, "must_ask": must_ask});
        }
        match tokio::time::timeout(TIMEOUT, j.ask(&state)).await {
            Ok(Ok(v)) => {
                let info = v.to_json(&j.cfg.model);
                if !must_ask && v.allows(j.cfg.threshold) {
                    io.emit(json!({"ev": "auto", "call": call, "judge": info})).await;
                    io.set_why(call, json!({"by": "judge", "judge": info}));
                    if io.log.on() {
                        for (k, v) in [("call", json!(call)), ("name", json!(name)), ("args", crate::shell::shown_args(args)), ("judge", info), ("answer", json!("auto"))] {
                            note[k] = v;
                        }
                        io.log.write("approval", note);
                    }
                    return true;
                }
                ev["judge"] = info;
            }
            Ok(Err(e)) => ev["judge"] = json!({"error": format!("{e:#}")}),
            Err(_) => ev["judge"] = json!({"error": format!("no answer in {} s", TIMEOUT.as_secs())}),
        }
    }
    let judge = ev["judge"].clone();
    let ok = crate::work::ask_noted(io, ev, note).await.is_ok_and(|a| a["ok"].as_bool().unwrap_or(false));
    io.set_why(call, json!({"by": if ok { "you" } else { "declined" }, "judge": judge}));
    ok
}

/// Settings' Check now: one sample call, as the user sees it in the panel.
pub async fn test(cfg: JudgeConfig) -> Result<Value> {
    let j = Judge::new(cfg, vec!["音量を 30% にして".into()], vec![]);
    let v = j.judge("irori__volume_set", &json!({"percent": 30})).await?;
    Ok(v.to_json(&j.cfg.model))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn destructive_and_shell_writes_skip_the_judge() {
        let defs = vec![json!({"name": "irori.lock", "annotations": {"destructiveHint": true}}), json!({"name": "irori.volume_set"})];
        let j = Judge::new(JudgeConfig::default(), vec![], defs);
        assert!(j.hard("irori__lock", &json!({}), &json!({})));
        assert!(j.hard("call_tool", &json!({"name": "irori__lock"}), &json!({})));
        assert!(!j.hard("irori__volume_set", &json!({}), &json!({})));
        assert!(j.hard("run_shell", &json!({}), &json!({"shell": {"writes": ["rm x"]}})));
        for n in ["agent.web_fetch", "write_file", "agent.edit_file"] {
            assert!(j.hard(n, &json!({}), &json!({})), "{n}");
        }
        assert!(!j.hard("run_shell", &json!({}), &json!({"shell": {"writes": []}})));
    }

    #[test]
    fn reads_a_decision_model() {
        let v = read_decision(&json!({"answers": {"verdict": {"type": "choice", "choice": "unsafe",
            "probabilities": {"safe": 0.006, "unsafe": 0.994}, "confidence": 0.994}}})).unwrap();
        assert!(!v.safe && !v.allows(0.5));
        assert_eq!(v.p, Some(0.006));
    }

    #[test]
    fn keeps_the_last_user_messages() {
        let j = Judge::new(JudgeConfig::default(), (0..5).map(|i| i.to_string()).collect(), vec![]);
        assert_eq!(j.latest(), ["2", "3", "4"]);
        let shared = j.clone();
        shared.heard("5".into());
        assert_eq!(j.latest(), ["3", "4", "5"]);
    }
}
