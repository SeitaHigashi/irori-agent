//! irori's AI tools: the definitions irori lists (`tools` event) and the calls it runs (`call_tool` event).
//!
//! irori only returns the registry; choosing which definitions the model sees is done here with
//! `gotoku::toolsearch`. Within the token budget every tool is a function of its own (`irori__volume_set`);
//! over it, only the `always` tools and the best matches for the question are, and `tool_search` +
//! `call_tool` reach the rest. A tool that irori would ask the user about (policy `ask`) is asked in
//! the panel first and then run with `confirmed`, so the user answers once.

use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use gotoku::tool::{function, Output, Tool};
use gotoku::toolsearch;
use serde_json::{json, Value};

use crate::proto::Io;
use crate::Turn;

/// Definitions shown in full for a question when the whole registry does not fit the budget.
pub const SHOWN: usize = 5;
/// Matches `tool_search` returns.
const FOUND: usize = 6;
/// irori not answering `tools` (an older irori, or a panel that is gone) means no tools, not a failed turn.
const LIST_TIMEOUT: Duration = Duration::from_secs(5);

/// The model-facing name: OpenAI-compatible APIs allow `[a-zA-Z0-9_-]`, so `.` becomes `__`.
pub fn api_name(name: &str) -> String {
    name.replace('.', "__")
}

fn irori_name(api: &str) -> String {
    api.replacen("__", ".", 1)
}

/// Asks the panel for irori's tool definitions (policy `off` ones are left out by irori).
pub async fn fetch(io: &Io) -> Vec<Value> {
    let ask = io.ask(json!({"ev": "tools"}));
    match tokio::time::timeout(LIST_TIMEOUT, ask).await {
        Ok(Ok(a)) => a["tools"].as_array().cloned().unwrap_or_default().into_iter().filter(|d| d["name"].is_string()).collect(),
        _ => Vec::new(),
    }
}

/// What the model gets to see and call for one question.
pub struct Selection {
    pub tools: Vec<Box<dyn Tool<Turn>>>,
    /// Some definitions are not shown: add `tool_search` / `call_tool` and tell the model.
    pub hidden: usize,
}

pub fn select(io: &Io, defs: Vec<Value>, query: &str, budget: usize) -> Selection {
    let shown = toolsearch::pick(&defs, query, SHOWN, budget);
    let hidden = defs.len() - shown.len();
    let mut tools: Vec<Box<dyn Tool<Turn>>> =
        shown.iter().map(|&i| Box::new(IroriTool { io: io.clone(), def: defs[i].clone() }) as Box<dyn Tool<Turn>>).collect();
    if hidden > 0 {
        let all = Arc::new(defs);
        tools.push(Box::new(ToolSearch { defs: all.clone() }));
        tools.push(Box::new(CallTool { io: io.clone(), defs: all }));
    }
    Selection { tools, hidden }
}

/// True when the user must say yes in the panel before the call: anything but policy `auto`.
fn needs_ok(def: &Value) -> bool {
    def["policy"].as_str() != Some("auto")
}

/// Runs a tool through irori and turns its `{ok, text?, data?, error?}` into a tool result.
async fn call_irori(io: &Io, name: &str, args: Value) -> Result<Output> {
    let a = io.ask(json!({"ev": "call_tool", "name": name, "args": args, "confirmed": true})).await?;
    if let Some(e) = a["error"].as_str().filter(|e| !e.is_empty()) {
        bail!("{e}");
    }
    let mut v = json!({"ok": true});
    for k in ["text", "data"] {
        if !a[k].is_null() {
            v[k] = a[k].clone();
        }
    }
    Ok(v.into())
}

/// One irori tool as a function of its own.
struct IroriTool {
    io: Io,
    def: Value,
}

#[async_trait]
impl Tool<Turn> for IroriTool {
    fn schema(&self) -> Value {
        let params = if self.def["inputSchema"].is_object() { self.def["inputSchema"].clone() } else { json!({"type": "object", "properties": {}}) };
        let title = self.def["title"].as_str().unwrap_or_default();
        let desc = self.def["description"].as_str().unwrap_or_default();
        json!({"type": "function", "function": {
            "name": api_name(self.def["name"].as_str().unwrap_or_default()),
            "description": if title.is_empty() { desc.to_string() } else { format!("{title}. {desc}") },
            "parameters": params,
        }})
    }
    fn needs_approval(&self, _: &Value) -> bool {
        needs_ok(&self.def)
    }
    async fn call(&self, _: &mut Turn, args: Value) -> Result<Output> {
        call_irori(&self.io, self.def["name"].as_str().unwrap_or_default(), args).await
    }
}

/// `tool_search`: the definitions of the tools that were left out, found by words.
struct ToolSearch {
    defs: Arc<Vec<Value>>,
}

#[async_trait]
impl Tool<Turn> for ToolSearch {
    fn schema(&self) -> Value {
        function(
            "tool_search",
            "Look for a desktop tool by what it does (e.g. \"volume\", \"night light\", \"画面を暗く\"). Returns the matching tools with \
             their arguments; run one with call_tool. Tools already in your tool list are not repeated here.",
            json!({"query": {"type": "string"}}),
            &["query"],
        )
    }
    async fn call(&self, _: &mut Turn, args: Value) -> Result<Output> {
        let q = gotoku::tool::req_str(&args, "query")?;
        let found: Vec<Value> = toolsearch::search(&self.defs, q, FOUND)
            .into_iter()
            .map(|i| {
                let d = &self.defs[i];
                json!({"name": api_name(d["name"].as_str().unwrap_or_default()), "title": d["title"], "description": d["description"],
                       "arguments": d["inputSchema"], "changes_things": d["annotations"]["readOnlyHint"] != true})
            })
            .collect();
        if found.is_empty() {
            bail!("no tool matches \"{q}\": try other words");
        }
        Ok(json!({"tools": found}).into())
    }
}

/// `call_tool`: runs any irori tool by its name (for the ones `tool_search` found).
struct CallTool {
    io: Io,
    defs: Arc<Vec<Value>>,
}

impl CallTool {
    fn def(&self, args: &Value) -> Option<&Value> {
        let name = irori_name(args["name"].as_str()?);
        self.defs.iter().find(|d| d["name"].as_str() == Some(name.as_str()))
    }
}

#[async_trait]
impl Tool<Turn> for CallTool {
    fn schema(&self) -> Value {
        function(
            "call_tool",
            "Run a desktop tool found with tool_search: `name` as tool_search gave it, `arguments` as an object.",
            json!({"name": {"type": "string"}, "arguments": {"type": "object"}}),
            &["name"],
        )
    }
    fn needs_approval(&self, args: &Value) -> bool {
        self.def(args).is_none_or(needs_ok)
    }
    async fn call(&self, _: &mut Turn, args: Value) -> Result<Output> {
        let Some(def) = self.def(&args) else {
            return Err(anyhow!("unknown tool {}: find it with tool_search first", args["name"].as_str().unwrap_or_default()));
        };
        let a = if args["arguments"].is_object() { args["arguments"].clone() } else { json!({}) };
        if let Err(e) = gotoku::tool::check_args(&json!({"function": {"parameters": def["inputSchema"]}}), &a) {
            bail!("{e}");
        }
        call_irori(&self.io, def["name"].as_str().unwrap_or_default(), a).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn defs() -> Vec<Value> {
        vec![
            json!({"name":"irori.status","title":"Status","description":"Volume, brightness and mode.","policy":"auto","annotations":{"readOnlyHint":true},"always":true,
                   "inputSchema":{"type":"object","properties":{}}}),
            json!({"name":"irori.volume_set","title":"Set the volume","description":"Set the output volume.","policy":"auto",
                   "inputSchema":{"type":"object","properties":{"percent":{"type":"integer"}},"required":["percent"]}}),
            json!({"name":"irori.lock","title":"Lock the screen","description":"Lock with hyprlock.","policy":"ask","inputSchema":{"type":"object","properties":{}}}),
        ]
    }

    #[test]
    fn names_round_trip() {
        assert_eq!(api_name("irori.volume_set"), "irori__volume_set");
        assert_eq!(irori_name("pomodoro__start"), "pomodoro.start");
    }

    #[test]
    fn approval_follows_irori_policy() {
        let d = defs();
        assert!(!needs_ok(&d[1]));
        assert!(needs_ok(&d[2]));
    }

    #[tokio::test]
    async fn all_tools_when_they_fit() {
        let io = Io::new(tokio::io::sink());
        let s = select(&io, defs(), "音量", 100_000);
        assert_eq!(s.hidden, 0);
        assert_eq!(s.tools.len(), 3);
        assert_eq!(s.tools[1].name(), "irori__volume_set");
        assert!(s.tools[2].needs_approval(&json!({})));
    }

    #[tokio::test]
    async fn over_budget_shows_always_and_matches_and_adds_search() {
        let io = Io::new(tokio::io::sink());
        let s = select(&io, defs(), "lock", 10);
        let names: Vec<String> = s.tools.iter().map(|t| t.name()).collect();
        assert_eq!(names, vec!["irori__status", "irori__lock", "tool_search", "call_tool"]);
        assert_eq!(s.hidden, 1);
    }

    #[tokio::test]
    async fn call_tool_checks_name_and_approval() {
        let ct = CallTool { io: Io::new(tokio::io::sink()), defs: Arc::new(defs()) };
        assert!(!ct.needs_approval(&json!({"name": "irori__volume_set"})));
        assert!(ct.needs_approval(&json!({"name": "irori__lock"})));
        assert!(ct.needs_approval(&json!({"name": "nope__x"})));
        let mut t = Turn::default();
        assert!(ct.call(&mut t, json!({"name": "nope__x"})).await.is_err());
        assert!(ct.call(&mut t, json!({"name": "irori__volume_set", "arguments": {"percent": "loud"}})).await.is_err());
    }

    #[tokio::test]
    async fn tool_search_finds_hidden_by_words() {
        let ts = ToolSearch { defs: Arc::new(defs()) };
        let mut t = Turn::default();
        let out = ts.call(&mut t, json!({"query": "volume"})).await.unwrap();
        assert_eq!(out.value["tools"][0]["name"], "irori__volume_set");
        assert!(ts.call(&mut t, json!({"query": "zzzz"})).await.is_err());
    }
}
