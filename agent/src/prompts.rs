//! `irori-agent prompts`: every prompt the agent writes itself, for Settings > Chat > Built-in prompts.
//! The texts come from the functions a turn uses, so the page cannot drift from what is sent. What a turn
//! fills in is shown as `⟦name⟧`.

use std::sync::{Arc, Mutex};

use anyhow::{anyhow, Result};
use async_trait::async_trait;
use gotoku::agent::{done_schema, DECLINED, EMPTY_REPLY, LATE_DONE, NUDGE, REPORT, SILENT_DONE};
use gotoku::context::{compact, LATE_RESULTS};
use gotoku::memory::{MemoryScope, MemoryStore};
use gotoku::tool::Tool;
use gotoku::web::Web;
use gotoku::{Delta, Llm, Message};
use serde_json::{json, Value};

use crate::{code, desktop, files, folder, judge, proto::Io, shell, sources, store, threads, tools, vault, work, Config, Turn};

const EACH: &str = "Each";
const CODE: &str = "Code";

fn item(group: &str, title: &str, note: &str, variants: &[(&str, String)]) -> Value {
    let v: Vec<Value> = variants.iter().map(|(name, text)| json!({"name": name, "text": text})).collect();
    json!({"group": group, "title": title, "note": note, "variants": v})
}

/// A chat's system prompt, in the order a turn puts it together.
fn chat(cfg: &Config, main: bool, manager: bool, code_mode: bool) -> String {
    let mut s = crate::system_with(cfg, "⟦time of the message⟧", "⟦count⟧", code_mode, manager);
    if cfg.system.trim().is_empty() {
        s.push_str("\n\n⟦Extra instructions: none set⟧");
    }
    let project = (!main).then_some(("⟦project name⟧", "⟦its instructions, if any⟧"));
    s.push_str("\n\n");
    // a thread outside a project has no project lines
    s.push_str(&crate::role_prompt(main, manager, if main || manager { project } else { None }));
    if manager {
        s.push_str("\n\n⟦Your threads and Sub Projects, with their reports⟧");
    }
    if !manager && cfg.files.unwrap_or(cfg.shell) {
        s.push_str("\n\n");
        s.push_str(&crate::files_prompt(&vault::dir().display().to_string()));
    }
    s.push_str("\n\n");
    s.push_str(&if code_mode {
        crate::code_prompt("⟦functions: yours, irori's and the plugins'⟧", &["⟦names of the rest, if they don't all fit⟧".to_string()])
    } else {
        crate::irori_prompt(Some("⟦number of the rest, if they don't all fit⟧"))
    });
    s.push_str(&format!("\n\n{}\n⟦summary of the earlier talk, if any⟧", crate::SUMMARY_HEADER));
    s.push_str(&format!("\n\n{}\n\n{}\n\n⟦AGENTS.md / CLAUDE.md of the current folder⟧", crate::folder_block(&folder::header("⟦current folder⟧"), cfg.shell && !manager), folder::PREAMBLE));
    s
}

/// Keeps what it is asked and answers nothing: to read the request [`compact`] makes.
#[derive(Default)]
struct Capture(Mutex<Vec<Message>>);

#[async_trait]
impl Llm for Capture {
    async fn chat(&self, messages: &[Message], _: &[Value], _: &mut (dyn for<'d> FnMut(Delta<'d>) + Send)) -> Result<gotoku::Reply> {
        self.0.lock().unwrap().extend_from_slice(messages);
        Err(anyhow!("captured"))
    }
}

fn request(msgs: &[Message]) -> String {
    msgs.iter().map(|m| format!("[{}]\n{}", m.role, m.text())).collect::<Vec<_>>().join("\n\n")
}

/// The judge's and the reviewer's input, with the call left blank.
fn call_state(cfg: &Config, review: bool) -> String {
    let mut c = cfg.judge.clone();
    c.review = review.then(|| judge::ReviewConfig { base_url: String::new(), model: String::new(), api_key: None, effort: None });
    if c.rules.trim().is_empty() {
        c.rules = "⟦your rules, if any⟧".into();
    }
    let defs = vec![json!({"name": "⟦tool⟧", "description": "⟦what the tool does⟧"})];
    let j = judge::Judge::new(c, vec!["⟦your latest messages⟧".into()], defs);
    j.state("⟦tool⟧", &json!("⟦arguments⟧"))
}

fn describe(schema: &Value) -> String {
    let f = &schema["function"];
    let mut s = format!("{}\n{}", f["name"].as_str().unwrap_or(""), f["description"].as_str().unwrap_or(""));
    for (name, p) in f["parameters"]["properties"].as_object().into_iter().flatten() {
        if let Some(d) = p["description"].as_str() {
            s.push_str(&format!("\n  {name}: {d}"));
        }
    }
    s
}

/// The descriptions of irori-agent's own tools, as the model gets them.
fn own_tools(cfg: &Config) -> Result<String> {
    let io = Io::new(tokio::io::sink());
    let work = work::Work::new(io.clone(), None, Vec::new());
    let cwd = folder::Folder::new(shell::home().into());
    let read = sources::ReadPc::default();
    let mem = Arc::new(Mutex::new(MemoryStore::open(":memory:")?));
    let mut v: Vec<Box<dyn Tool<Turn>>> = gotoku::web::tools(Arc::new(Web::with_search(cfg.search(), crate::USER_AGENT)?));
    v.extend(gotoku::memory::tools(MemoryScope { store: Arc::clone(&mem), visible: vec!["desktop".into()], save_to: "desktop".into(), by: "user".into(), tz_offset_h: cfg.tz_offset_h, now_ms: 0 }));
    if cfg.shell {
        v.push(Box::new(shell::RunShell { judge: io.allow.clone(), io: None, scratch: None, folder: cwd.clone(), links: None, review: None }));
    }
    if cfg.files.unwrap_or(cfg.shell) {
        v.extend(files::Files::new(io.clone(), io.allow.clone(), None, None, cwd.clone(), files::READ_DIRECT).tools());
    }
    v.extend(desktop::tools(io.clone(), cfg.look));
    v.push(Box::new(crate::ReplyTool { plan: false, work: work.clone(), alone: Default::default() }));
    v.push(Box::new(crate::PlanTool));
    v.push(Box::new(work::Wait(work.clone())));
    v.push(Box::new(folder::ChangeFolder { folder: cwd, io: io.clone(), work: work.clone(), read: Arc::clone(&read), max: 0, prompt: Default::default() }));
    v.push(Box::new(code::RunCode::new(work, sources::Catalog::default())));
    for t in threads::ThreadTool::all(&io, "", None, &read) {
        v.push(Box::new(t));
    }
    v.push(Box::new(threads::AskProject { llm: crate::client(cfg, &cfg.model, false)?, io: io.clone(), db: String::new(), memories: mem, me: String::new(), read }));
    let mut out: Vec<String> = v.iter().map(|t| describe(&t.schema())).collect();
    // only offered when irori has more tools than fit
    let many = vec![json!({"name": "a.b", "description": "x".repeat(8000), "inputSchema": {"type": "object"}}); 40];
    let extra = tools::select(&io, many, "", 1);
    out.extend(extra.tools.iter().filter(|t| matches!(t.name().as_str(), "tool_search" | "call_tool")).map(|t| describe(&t.schema())));
    out.push(describe(&done_schema()));
    Ok(out.join("\n\n"))
}

fn notes() -> String {
    let list: [(&str, String); 14] = [
        ("Plain text instead of a tool call", NUDGE.into()),
        ("Empty answer", EMPTY_REPLY.into()),
        ("Progress report, every N steps", REPORT.into()),
        ("Three tools used and no plan shown", crate::PLAN_NUDGE.into()),
        ("done before any reply", crate::NOT_ANSWERED.into()),
        ("done before any answer (result of done)", SILENT_DONE.into()),
        ("done while results have just arrived (result of done)", LATE_DONE.into()),
        ("The turn stopped making progress", crate::WRAP_UP.into()),
        ("A call that is still running (in its result)", gotoku::later::NOTE_RUNNING.into()),
        ("A call that waits for your OK (in its result)", gotoku::later::NOTE_WAITING.into()),
        ("You declined a call (in its result)", DECLINED.into()),
        ("The reviewer blocked a call (in its result)", judge::blocked("⟦reason⟧")),
        ("Markers in front of a message", format!("{LATE_RESULTS} ⟦results that arrived late⟧\n{}⟦what you added while it worked⟧\n{}⟦task from Main⟧", store::FOLLOW_UP, store::FROM_MAIN)),
        ("Too many look-ups in Main or a project (in its result)", threads::LOOKED_ENOUGH.into()),
    ];
    list.iter().map(|(when, text)| format!("▸ {when}\n{text}")).collect::<Vec<_>>().join("\n\n")
}

pub async fn all(cfg: &Config) -> Result<Value> {
    let chats = [("Thread", "A chat that does one job", false, false), ("Main", "Hands work to threads", true, true), ("Sub Project", "The chat of a project", false, true)];
    let mut items: Vec<Value> = chats
        .iter()
        .map(|&(title, note, main, manager)| {
            let variants: Vec<(&str, String)> = [(EACH, false), (CODE, true)]
                .iter()
                .filter(|(_, code)| cfg.tool_mode == "auto" || (cfg.tool_mode == "code") == *code)
                .map(|&(name, code)| (name, chat(cfg, main, manager, code)))
                .collect();
            item("CHAT", title, note, &variants)
        })
        .collect();
    let question = serde_json::to_string_pretty(&judge::question())?;
    items.push(item("APPROVAL", "Judge", "Decision model, asked first", &[("", format!("[question]\n{question}\n\n[state]\n{}", call_state(cfg, false)))]));
    items.push(item("APPROVAL", "Reviewer", "Decides what the judge did not allow", &[("", format!("[system]\n{}\n\n[user]\n{}", judge::REVIEWER, call_state(cfg, true)))]));
    items.push(item("APPROVAL", "Reviewer (links)", "Asked before opening a new address", &[("", format!("[system]\n{}\n\n[user]\n{}", judge::LINK_REVIEWER, call_state(cfg, true)))]));

    let summary = Capture::default();
    // the capture's refusal is the expected end
    let _ = compact(&summary, &[Message::new("user", "⟦the older conversation⟧")], 0, "", "").await;
    items.push(item("OTHER CALLS", "Summary", "/compact, and when a chat gets long", &[("", request(&summary.0.lock().unwrap()))]));
    let ask = threads::ask_system(
        "⟦asked chat⟧", "⟦asking chat⟧", "⟦its instructions⟧", "⟦its memories⟧", "⟦its threads and reports⟧", "⟦its summary⟧", "⟦its recent talk⟧",
    );
    items.push(item("OTHER CALLS", "Ask a project", "One chat asks another", &[("", format!("[system]\n{ask}\n\n[user]\n⟦the question⟧"))]));

    items.push(item("SENT ALONG", "Notes during a turn", "Report now, blocked, wrap up…", &[("", notes())]));
    items.push(item("SENT ALONG", "Tool descriptions", "irori-agent's own tools", &[("", own_tools(cfg)?)]));
    Ok(json!({"prompts": items}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(flavor = "multi_thread")]
    async fn every_prompt_has_its_text() {
        let v = all(&Config::default()).await.unwrap();
        let items = v["prompts"].as_array().unwrap();
        assert_eq!(items.len(), 10);
        let text = |title: &str, i: usize| items.iter().find(|x| x["title"] == title).unwrap()["variants"][i]["text"].as_str().unwrap().to_string();
        assert!(text("Main", 0).contains(threads::MAIN_PROMPT) && text("Thread", 1).contains("run_code's JavaScript"));
        assert!(text("Sub Project", 0).contains("⟦project name⟧"));
        assert!(text("Summary", 0).starts_with("[system]\nYou shorten") && text("Summary", 0).contains("⟦the older conversation⟧"));
        assert!(text("Reviewer", 0).contains("⟦arguments⟧"));
        let tools = text("Tool descriptions", 0);
        for name in ["run_shell", "read_file", "reply", "start_thread", "ask_project", "run_code", "tool_search", "done"] {
            assert!(tools.contains(&format!("{name}\n")), "{name}");
        }
    }
}
