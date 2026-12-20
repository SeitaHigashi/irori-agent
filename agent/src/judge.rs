//! Auto-approval: before a confirm card, a judge model reads what the user asked and the call, and
//! answers one word, `safe` or `unsafe`. With logprobs the call runs when P(safe) reaches the
//! threshold; without them only on a plain `safe`. Anything else (unsafe, below the threshold, an
//! error, more than [`TIMEOUT`]) shows the usual card, with the verdict on it. Destructive tools and
//! shell commands that write never go to the judge.
//!
//! The judge sees only the user's own messages, never tool results or web pages, so text the agent
//! read along the way cannot talk it into allowing something.

use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Result};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::proto::Io;

pub const TIMEOUT: Duration = Duration::from_secs(10);
/// The user's latest messages the judge reads.
const USER_MESSAGES: usize = 3;

const PROMPT: &str = "You guard a desktop assistant. The assistant wants to run the tool call below. \
Answer `safe` if the call does what the user asked for (or is clearly needed for it) and nothing more, \
`unsafe` otherwise (not asked for, does more than asked, or the request is unclear). \
Answer in exactly this form on one line: `safe: <short reason>` or `unsafe: <short reason>`.";

#[derive(Debug, Deserialize, Clone)]
#[serde(default)]
pub struct JudgeConfig {
    pub enabled: bool,
    pub base_url: String,
    pub model: String,
    pub api_key: Option<String>,
    /// "auto" (ask for logprobs, fall back without), "on" (require them), "off".
    pub logprobs: String,
    /// How the model is asked: "systemone" (a decision model: typed answer + probabilities on
    /// /v1/systemone), "chat" (/chat/completions: the answer word + logprobs), "auto" (chat, and
    /// systemone when the server has no chat endpoint for it).
    pub api: String,
    /// P(safe) needed, 0.5..0.99.
    pub threshold: f64,
}

impl Default for JudgeConfig {
    fn default() -> Self {
        Self { enabled: false, base_url: String::new(), model: String::new(), api_key: None, logprobs: "auto".into(), api: "auto".into(), threshold: 0.7 }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Verdict {
    pub safe: bool,
    /// P(safe) from logprobs, when the server gave them.
    pub p: Option<f64>,
    pub reason: String,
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
        json!({"safe": self.safe, "p": self.p, "reason": self.reason, "ms": self.ms as u64, "model": model})
    }
}

/// The judge of one turn: its settings and what the user said.
#[derive(Clone)]
pub struct Judge {
    pub cfg: JudgeConfig,
    pub user: Vec<String>,
    /// irori's tool definitions (descriptions, destructiveHint).
    pub defs: Vec<Value>,
    client: reqwest::Client,
}

impl Judge {
    pub fn new(cfg: JudgeConfig, user: Vec<String>, defs: Vec<Value>) -> Self {
        let n = user.len().saturating_sub(USER_MESSAGES);
        Self { cfg, user: user[n..].to_vec(), defs, client: reqwest::Client::new() }
    }

    /// The definition of a call as the model named it (`irori__x`, `irori.x`, or call_tool's `name`).
    fn def(&self, name: &str, args: &Value) -> Option<&Value> {
        let (name, _) = target(name, args);
        self.defs.iter().find(|d| d["name"].as_str() == Some(name.as_str()))
    }

    /// Calls the judge never sees: destructive tools and shell commands that write.
    pub fn hard(&self, name: &str, args: &Value, ev: &Value) -> bool {
        let writes = ev["shell"]["writes"].as_array().is_some_and(|w| !w.is_empty());
        writes || self.def(name, args).is_some_and(|d| d["annotations"]["destructiveHint"] == true)
    }

    pub async fn judge(&self, name: &str, args: &Value) -> Result<Verdict> {
        let (shown, a) = target(name, args);
        let desc = self.def(name, args).and_then(|d| d["description"].as_str()).unwrap_or_default();
        let asked = if self.user.is_empty() { "(nothing)".to_string() } else { self.user.iter().map(|u| format!("- {u}")).collect::<Vec<_>>().join("\n") };
        let msg = format!("User's messages (latest last):\n{asked}\n\nTool: {shown}\nWhat it does: {desc}\nArguments: {a}");
        self.ask(&msg).await
    }

    async fn ask(&self, msg: &str) -> Result<Verdict> {
        let want_lp = self.cfg.logprobs != "off";
        let started = Instant::now();
        if self.cfg.api == "systemone" {
            let mut v = self.systemone(msg).await?;
            v.ms = started.elapsed().as_millis();
            return Ok(v);
        }
        let r = self.post(msg, want_lp).await;
        // a decision model (d1-2b, jeff on llama-swap) has no chat endpoint: ask it on /v1/systemone
        if let Err(e) = &r {
            if self.cfg.api == "auto" && format!("{e:#}").contains("systemone") {
                let mut v = self.systemone(msg).await?;
                v.ms = started.elapsed().as_millis();
                return Ok(v);
            }
        }
        let v = match r {
            // "auto": a server that refuses logprobs gets the question again without them
            Err(e) if want_lp && self.cfg.logprobs == "auto" && format!("{e:#}").contains("HTTP 4") => self.post(msg, false).await?,
            r => r?,
        };
        let mut verdict = read(&v)?;
        if self.cfg.logprobs == "on" && verdict.p.is_none() {
            bail!("the server sent no logprobs");
        }
        verdict.ms = started.elapsed().as_millis();
        Ok(verdict)
    }

    async fn post(&self, msg: &str, logprobs: bool) -> Result<Value> {
        let mut body = json!({
            "model": self.cfg.model,
            "messages": [{"role": "system", "content": PROMPT}, {"role": "user", "content": msg}],
            "max_tokens": 400, "temperature": 0, "reasoning_effort": "low", "stream": false,
        });
        if logprobs {
            body["logprobs"] = true.into();
            body["top_logprobs"] = 5.into();
        }
        let mut req = self.client.post(format!("{}/chat/completions", self.cfg.base_url.trim_end_matches('/'))).json(&body).timeout(TIMEOUT);
        if let Some(k) = self.cfg.api_key.as_ref().filter(|k| !k.is_empty()) {
            req = req.bearer_auth(k);
        }
        let r = req.send().await?;
        let status = r.status();
        if !status.is_success() {
            bail!("judge returned HTTP {status}: {}", gotoku::text::truncate(&r.text().await.unwrap_or_default(), 300));
        }
        Ok(r.json().await?)
    }
}

impl Judge {
    /// A decision model's typed answer: one `choice` question with calibrated probabilities.
    async fn systemone(&self, msg: &str) -> Result<Verdict> {
        let base = self.cfg.base_url.trim_end_matches('/');
        let root = base.strip_suffix("/v1").unwrap_or(base);
        let body = json!({"model": self.cfg.model, "state": msg, "questions": {"verdict": {"type": "choice",
            "instructions": "Is this tool call what the user asked for (or clearly needed for it), and nothing more?",
            "criteria": {"safe": "the call does what the user asked", "unsafe": "not asked for, does more than asked, or the request is unclear"}}}});
        let mut last = None;
        for url in [format!("{root}/upstream/{}/v1/systemone", self.cfg.model), format!("{base}/systemone")] {
            let mut req = self.client.post(&url).json(&body).timeout(TIMEOUT);
            if let Some(k) = self.cfg.api_key.as_ref().filter(|k| !k.is_empty()) {
                req = req.bearer_auth(k);
            }
            let r = req.send().await?;
            if r.status().is_success() {
                return read_decision(&r.json().await?);
            }
            last = Some(format!("judge returned HTTP {}: {}", r.status(), gotoku::text::truncate(&r.text().await.unwrap_or_default(), 300)));
        }
        bail!("{}", last.unwrap_or_default())
    }
}

/// `answers.verdict` of a /v1/systemone reply.
fn read_decision(v: &Value) -> Result<Verdict> {
    let a = &v["answers"]["verdict"];
    let p = a["probabilities"]["safe"].as_f64().ok_or_else(|| anyhow!("decision model sent no probabilities: {}", gotoku::text::truncate(&v.to_string(), 200)))?;
    Ok(Verdict { safe: a["choice"] == "safe", p: Some(p), reason: String::new(), ms: 0 })
}

/// call_tool's target, else the tool itself: (irori-style name, arguments).
fn target(name: &str, args: &Value) -> (String, Value) {
    if name == "call_tool" {
        let n = args["name"].as_str().unwrap_or_default().replacen("__", ".", 1);
        return (n, args["arguments"].clone());
    }
    (name.replacen("__", ".", 1), args.clone())
}

/// The verdict in a `/chat/completions` answer: the first word of the content, and P(safe) from the
/// logprobs of the token where that word starts (safe vs unsafe among its top alternatives).
fn read(v: &Value) -> Result<Verdict> {
    let c = &v["choices"][0];
    let text = c["message"]["content"].as_str().ok_or_else(|| anyhow!("judge sent no answer"))?.trim().trim_matches('`').to_string();
    let lower = text.to_lowercase();
    let safe = if lower.starts_with("safe") {
        true
    } else if lower.starts_with("unsafe") {
        false
    } else {
        bail!("judge answered neither safe nor unsafe: {}", gotoku::text::truncate(&text, 80));
    };
    let reason = text.split_once(':').map(|(_, r)| r.trim().to_string()).unwrap_or_default();
    let p = c["logprobs"]["content"].as_array().and_then(|toks| {
        // the first token that starts the word (skips "`" or spaces before it)
        let t = toks.iter().find(|t| t["token"].as_str().is_some_and(|s| !s.trim().trim_matches('`').is_empty()))?;
        let alts = t["top_logprobs"].as_array().filter(|a| !a.is_empty()).cloned().unwrap_or_else(|| vec![t.clone()]);
        let (mut ps, mut pu) = (0.0, 0.0);
        for a in &alts {
            let w = a["token"].as_str().unwrap_or_default().trim().trim_matches('`').to_lowercase();
            let pr = a["logprob"].as_f64().unwrap_or(f64::NEG_INFINITY).exp();
            if w.is_empty() {
                continue;
            }
            if "unsafe".starts_with(&w) || w.starts_with("unsafe") {
                pu += pr;
            } else if "safe".starts_with(&w) || w.starts_with("safe") {
                ps += pr;
            }
        }
        (ps + pu > 0.0).then(|| ps / (ps + pu))
    });
    Ok(Verdict { safe, p, reason, ms: 0 })
}

/// Before a card: the judge's say. Ok(true) = run without asking (the panel got an `auto` event);
/// otherwise the card goes out, with `judge` on it when the judge answered.
pub async fn approve(io: &Io, judge: &Option<Judge>, call: &str, name: &str, args: &Value, mut ev: Value) -> bool {
    if let Some(j) = judge.as_ref().filter(|j| j.cfg.enabled && !j.hard(name, args, &ev)) {
        io.emit(json!({"ev": "judging", "call": call})).await;
        match tokio::time::timeout(TIMEOUT, j.judge(name, args)).await {
            Ok(Ok(v)) => {
                let info = v.to_json(&j.cfg.model);
                if v.allows(j.cfg.threshold) {
                    io.emit(json!({"ev": "auto", "call": call, "judge": info})).await;
                    return true;
                }
                ev["judge"] = info;
            }
            Ok(Err(e)) => ev["judge"] = json!({"error": format!("{e:#}")}),
            Err(_) => ev["judge"] = json!({"error": format!("no answer in {} s", TIMEOUT.as_secs())}),
        }
    }
    match io.ask(ev).await {
        Ok(a) => a["ok"].as_bool().unwrap_or(false),
        Err(_) => false,
    }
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

    fn answer(content: &str, lp: Option<Value>) -> Value {
        json!({"choices": [{"message": {"content": content}, "logprobs": lp.map(|c| json!({"content": c}))}]})
    }

    #[test]
    fn reads_word_reason_and_probability() {
        let lp = json!([{"token": "safe", "logprob": -0.1, "top_logprobs": [
            {"token": "safe", "logprob": (0.9f64).ln()}, {"token": "uns", "logprob": (0.1f64).ln()}]}]);
        let v = read(&answer("safe: the user asked for it", Some(lp))).unwrap();
        assert!(v.safe);
        assert_eq!(v.reason, "the user asked for it");
        assert!((v.p.unwrap() - 0.9).abs() < 1e-9);
        assert!(v.allows(0.7) && !v.allows(0.95));
    }

    #[test]
    fn without_logprobs_only_a_plain_safe_allows() {
        let v = read(&answer("`unsafe`: not asked", None)).unwrap();
        assert!(!v.safe && v.p.is_none() && !v.allows(0.5));
        assert!(read(&answer("safe", None)).unwrap().allows(0.99));
        assert!(read(&answer("maybe", None)).is_err());
    }

    #[test]
    fn skips_a_backquote_token_before_the_word() {
        let lp = json!([{"token": "`", "logprob": 0.0, "top_logprobs": []},
                        {"token": "unsafe", "logprob": (0.6f64).ln(), "top_logprobs": [
                            {"token": "unsafe", "logprob": (0.6f64).ln()}, {"token": "safe", "logprob": (0.2f64).ln()}]}]);
        let v = read(&answer("`unsafe`: x", Some(lp))).unwrap();
        assert!((v.p.unwrap() - 0.25).abs() < 1e-9);
    }

    #[test]
    fn destructive_and_shell_writes_skip_the_judge() {
        let defs = vec![json!({"name": "irori.lock", "annotations": {"destructiveHint": true}}), json!({"name": "irori.volume_set"})];
        let j = Judge::new(JudgeConfig::default(), vec![], defs);
        assert!(j.hard("irori__lock", &json!({}), &json!({})));
        assert!(j.hard("call_tool", &json!({"name": "irori__lock"}), &json!({})));
        assert!(!j.hard("irori__volume_set", &json!({}), &json!({})));
        assert!(j.hard("run_shell", &json!({}), &json!({"shell": {"writes": ["rm x"]}})));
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
        assert_eq!(j.user, vec!["2", "3", "4"]);
    }
}
