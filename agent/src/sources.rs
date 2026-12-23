//! Where tools come from. Every tool the model can reach, one by one or from `run_code`, belongs to a
//! [`ToolSource`]: irori-agent's own (`agent.*`: web, memory) and irori's registry (`irori.*` and plugin
//! tools). A new kind of source (an MCP server later) only implements the trait and is added to the
//! [`Catalog`]; the per-tool functions, `tool_search` and code mode all read from the catalog.
//!
//! Definitions are MCP-shaped (`name`, `title`, `description`, `inputSchema`) plus irori's `policy`
//! (`auto`: runs directly, anything else: the user says yes in the panel first).

use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::Arc;

use anyhow::{anyhow, Result};
use async_trait::async_trait;
use gotoku::tool::{check_args, Output, Tool};
use serde_json::{json, Value};

use crate::proto::Io;
use crate::Turn;

#[async_trait]
pub trait ToolSource: Send + Sync {
    /// The tools of this source, MCP-shaped with `policy`.
    fn defs(&self) -> Vec<Value>;
    /// Runs one of them (already approved when its policy asks for that).
    async fn call(&self, name: &str, args: Value) -> Result<Output>;
    /// Whether this call waits for the user's OK (by policy; a source can judge by the arguments).
    fn needs_ok(&self, _name: &str, _args: &Value, def: &Value) -> bool {
        needs_ok(def)
    }
    /// Whether this call only reads, so run_code may run it next to others. Anything else runs in call
    /// order, also a tool that asks by itself while it runs.
    fn reads(&self, _name: &str, _args: &Value, def: &Value) -> bool {
        def["annotations"]["readOnlyHint"] == true
    }
}

/// True when the user must say yes in the panel before the call: anything but policy `auto`.
pub fn needs_ok(def: &Value) -> bool {
    def["policy"].as_str() != Some("auto")
}

/// Set once the conversation has read something from this PC; from then on web_fetch asks first, so a
/// page cannot make the model send what it read inside a URL (Seita, 2026-12-21).
pub type ReadPc = Arc<AtomicBool>;

/// Whether calling this tool (dotted or API name) may put something from this PC into the conversation.
/// An allow list: a new tool counts as a read until it is listed here.
pub fn reads_pc(name: &str) -> bool {
    let name = name.strip_prefix("agent.").unwrap_or(name);
    !matches!(name, "reply" | "done" | "plan" | "wait" | "run_code" | "tool_search" | "web_search" | "web_fetch" | "save_memory" | "search_memory" | "update_memory" | "delete_memory")
}

/// `web_fetch` that needs the user's OK once [`ReadPc`] is set; other tools pass through.
pub fn guard(tool: Box<dyn Tool<Turn>>, read: &ReadPc) -> Box<dyn Tool<Turn>> {
    if tool.name() != "web_fetch" {
        return tool;
    }
    Box::new(Guarded { tool, read: Arc::clone(read) })
}

struct Guarded {
    tool: Box<dyn Tool<Turn>>,
    read: ReadPc,
}

#[async_trait]
impl Tool<Turn> for Guarded {
    fn schema(&self) -> Value {
        self.tool.schema()
    }
    fn needs_approval(&self, args: &Value) -> bool {
        self.read.load(Relaxed) || self.tool.needs_approval(args)
    }
    async fn call(&self, t: &mut Turn, args: Value) -> Result<Output> {
        self.tool.call(t, args).await
    }
}

/// All sources of one turn.
#[derive(Default, Clone)]
pub struct Catalog {
    sources: Vec<Arc<dyn ToolSource>>,
}

impl Catalog {
    pub fn add(&mut self, s: Arc<dyn ToolSource>) -> &mut Self {
        self.sources.push(s);
        self
    }
    /// Every definition, in source order.
    pub fn defs(&self) -> Vec<Value> {
        self.sources.iter().flat_map(|s| s.defs()).collect()
    }
    /// The definition and source of a tool by its dotted name.
    pub fn find(&self, name: &str) -> Option<(Value, Arc<dyn ToolSource>)> {
        self.sources.iter().find_map(|s| s.defs().into_iter().find(|d| d["name"] == name).map(|d| (d, Arc::clone(s))))
    }
}

/// irori's registry, listed by the panel (`tools` event) and run through it (`call_tool`).
pub struct IroriSource {
    pub io: Io,
    pub defs: Vec<Value>,
}

#[async_trait]
impl ToolSource for IroriSource {
    fn defs(&self) -> Vec<Value> {
        self.defs.clone()
    }
    async fn call(&self, name: &str, args: Value) -> Result<Output> {
        crate::tools::call_irori(&self.io, name, args).await
    }
}

/// irori-agent's own gotoku tools (web, memory) as `agent.<name>`, for code mode.
pub struct AgentSource {
    tools: Vec<Box<dyn Tool<Turn>>>,
    /// run_shell's allow list (its commands only read).
    pub shell_allow: Option<Vec<String>>,
}

impl AgentSource {
    pub fn new(tools: Vec<Box<dyn Tool<Turn>>>) -> Self {
        Self { tools, shell_allow: None }
    }
    fn get(&self, name: &str) -> Option<&dyn Tool<Turn>> {
        let short = name.strip_prefix("agent.")?;
        self.tools.iter().find(|t| t.name() == short).map(|b| b.as_ref())
    }
}

#[async_trait]
impl ToolSource for AgentSource {
    fn defs(&self) -> Vec<Value> {
        self.tools
            .iter()
            .map(|t| {
                let f = &t.schema()["function"];
                json!({"name": format!("agent.{}", t.name()), "description": f["description"], "inputSchema": f["parameters"],
                       "policy": if t.needs_approval(&json!({})) { "ask" } else { "auto" }})
            })
            .collect()
    }
    fn needs_ok(&self, name: &str, args: &Value, def: &Value) -> bool {
        self.get(name).map(|t| t.needs_approval(args)).unwrap_or_else(|| needs_ok(def))
    }
    /// An allow list: a new tool runs in call order until it is listed here.
    fn reads(&self, name: &str, args: &Value, _: &Value) -> bool {
        match name {
            "agent.web_search" | "agent.web_fetch" | "agent.search_memory" | "agent.read_file" => true,
            "agent.run_shell" => crate::shell::reads(&self.shell_allow, args),
            _ => false,
        }
    }
    async fn call(&self, name: &str, args: Value) -> Result<Output> {
        let t = self.get(name).ok_or_else(|| anyhow!("no tool {name}"))?;
        check_args(&t.schema(), &args).map_err(|e| anyhow!(e))?;
        t.call(&mut Turn::default(), args).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn web_fetch_asks_only_after_a_read() {
        let read = ReadPc::default();
        let web = gotoku::web::tools::<Turn>(Arc::new(gotoku::web::Web::new(None, "t/0").unwrap()));
        let fetch = web.into_iter().map(|t| guard(t, &read)).next().unwrap();
        assert!(!fetch.needs_approval(&json!({})));
        for name in ["web_search", "agent.web_fetch", "search_memory", "run_code", "tool_search"] {
            assert!(!reads_pc(name), "{name}");
        }
        for name in ["run_shell", "agent.run_shell", "read_file", "agent.edit_file", "look_screen", "irori__clipboard", "call_tool", "pomodoro.status"] {
            assert!(reads_pc(name), "{name}");
        }
        read.store(true, Relaxed);
        assert!(fetch.needs_approval(&json!({})));
    }
}
