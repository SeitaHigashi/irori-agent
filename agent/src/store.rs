//! Conversations in agent.db (the memories live in the same file, in gotoku's table).
//!
//! Images are never stored: a message with image parts is saved with its text and a
//! "[screenshot]" placeholder per image, so the history stays small and the next turn does not
//! resend old pictures.

use std::collections::HashMap;
use std::time::Duration;

use anyhow::Result;
use gotoku::agent::REPORT;
use gotoku::context::LATE_RESULTS;
use gotoku::{Content, Message, Part};
use rusqlite::{params, Connection, ErrorCode, OptionalExtension};
use serde_json::{json, Value};

use crate::threads::MAIN;

pub const IMAGE_PLACEHOLDER: &str = "[screenshot]";

/// A thread's line in the list.
#[derive(Debug, serde::Serialize)]
pub struct Thread {
    pub id: String,
    pub title: String,
    pub updated_at: i64,
    pub state: String,
    pub report: String,
    pub unread: bool,
    /// The Sub Project it belongs to; None: Main's own.
    pub project: Option<String>,
}

/// A Sub Project. Its chat is the conversation with the same id; `state`, `report` and `unread` are that chat's.
#[derive(Debug, serde::Serialize)]
pub struct Project {
    pub id: String,
    pub name: String,
    pub instructions: String,
    pub folder: String,
    pub state: String,
    pub report: String,
    pub unread: bool,
}

pub struct Store {
    conn: Connection,
}

/// The message with each image replaced by a text placeholder.
pub fn strip_images(m: &Message) -> Message {
    replace_images(m, IMAGE_PLACEHOLDER)
}

pub fn replace_images(m: &Message, with: &str) -> Message {
    // copy every field but the content, so an image's base64 is never copied just to be dropped
    let content = match &m.content {
        Some(Content::Parts(parts)) => Some(Content::Text(
            parts
                .iter()
                .map(|p| match p {
                    Part::Text { text } => text.as_str(),
                    Part::ImageUrl { .. } => with,
                })
                .collect::<Vec<_>>()
                .join("\n"),
        )),
        other => other.clone(),
    };
    Message { role: m.role.clone(), content, tool_calls: m.tool_calls.clone(), tool_call_id: m.tool_call_id.clone(), reasoning: m.reasoning.clone() }
}

impl Store {
    pub fn open(path: &str) -> Result<Self> {
        let conn = Connection::open(path)?;
        // Switching a new file to WAL answers "database is locked" at once, past the busy timeout, when another
        // irori-agent is doing the same (irori starts several): the first message was lost to it.
        for tries in 0.. {
            match conn.execute_batch("PRAGMA journal_mode = WAL") {
                Ok(()) => break,
                Err(e) if tries < 100 && e.sqlite_error_code() == Some(ErrorCode::DatabaseBusy) => std::thread::sleep(Duration::from_millis(50)),
                Err(e) => return Err(e.into()),
            }
        }
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS conversations (
                 id TEXT PRIMARY KEY,
                 title TEXT NOT NULL,
                 created_at INTEGER NOT NULL,
                 updated_at INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS messages (
                 conversation TEXT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
                 seq INTEGER NOT NULL,
                 json TEXT NOT NULL,
                 reasoning TEXT,
                 at INTEGER NOT NULL,
                 PRIMARY KEY (conversation, seq)
             );
             CREATE TABLE IF NOT EXISTS read_pc (
                 conversation TEXT PRIMARY KEY REFERENCES conversations(id) ON DELETE CASCADE
             );
             CREATE TABLE IF NOT EXISTS asked (
                 conversation TEXT PRIMARY KEY REFERENCES conversations(id) ON DELETE CASCADE,
                 text TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS summaries (
                 conversation TEXT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
                 upto INTEGER NOT NULL,
                 at INTEGER NOT NULL,
                 summary TEXT NOT NULL,
                 before_tokens INTEGER NOT NULL,
                 after_tokens INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS projects (
                 id TEXT PRIMARY KEY REFERENCES conversations(id) ON DELETE CASCADE,
                 name TEXT NOT NULL,
                 instructions TEXT NOT NULL,
                 archived INTEGER NOT NULL DEFAULT 0
             );
             -- questions another chat asked this one (ask_project), drawn in the asked chat
             CREATE TABLE IF NOT EXISTS consults (
                 conversation TEXT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
                 at INTEGER NOT NULL,
                 asker TEXT NOT NULL,
                 question TEXT NOT NULL,
                 answer TEXT NOT NULL
             );
             PRAGMA foreign_keys = ON;",
        )?;
        // added later: why a tool call ran, on its result's row (the model never sees it)
        let _ = conn.execute("ALTER TABLE messages ADD COLUMN why TEXT", []);
        let _ = conn.execute("ALTER TABLE conversations ADD COLUMN cwd TEXT", []);
        // Main's threads: working | queued | done | failed | stopped (NULL: a chat from before threads), the
        // last reply as the report, and whether the user has not opened the result yet.
        let _ = conn.execute("ALTER TABLE conversations ADD COLUMN state TEXT", []);
        let _ = conn.execute("ALTER TABLE conversations ADD COLUMN report TEXT", []);
        let _ = conn.execute("ALTER TABLE conversations ADD COLUMN unread INTEGER NOT NULL DEFAULT 0", []);
        let _ = conn.execute("ALTER TABLE conversations ADD COLUMN project TEXT", []);
        Ok(Self { conn })
    }

    /// Creates the conversation if it is new; the title is the first question, cut short.
    pub fn ensure(&self, id: &str, first_text: &str, now_ms: i64) -> Result<()> {
        let title = gotoku::text::truncate(first_text.lines().next().unwrap_or("").trim(), 40);
        self.conn.execute("INSERT OR IGNORE INTO conversations (id, title, created_at, updated_at) VALUES (?1, ?2, ?3, ?3)", params![id, title, now_ms])?;
        Ok(())
    }

    pub fn set_state(&self, id: &str, state: &str) -> Result<()> {
        self.conn.execute("UPDATE conversations SET state = ?2 WHERE id = ?1", params![id, state])?;
        Ok(())
    }

    /// A turn of a thread is over. An empty report keeps the earlier one.
    pub fn finish(&self, id: &str, state: &str, report: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE conversations SET state = ?2, report = CASE WHEN ?3 = '' THEN report ELSE ?3 END, unread = 1 WHERE id = ?1",
            params![id, state, report],
        )?;
        Ok(())
    }

    pub fn seen(&self, id: &str) -> Result<()> {
        self.conn.execute("UPDATE conversations SET unread = 0 WHERE id = ?1", params![id])?;
        Ok(())
    }

    /// Nothing runs when irori starts: what was left working or queued stopped with it.
    pub fn stop_stale(&self) -> Result<()> {
        self.conn.execute("UPDATE conversations SET state = 'stopped' WHERE state IN ('working', 'queued')", [])?;
        Ok(())
    }

    /// Every thread, newest first (not Main, not project chats, not an archived project's).
    pub fn threads(&self, limit: usize) -> Result<Vec<Thread>> {
        self.select_threads(
            "id != ?1 AND id NOT IN (SELECT id FROM projects) AND COALESCE(project, '') NOT IN (SELECT id FROM projects WHERE archived)
             ORDER BY updated_at DESC LIMIT ?2",
            params![MAIN, limit as i64],
        )
    }

    /// The threads of one manager (None: Main), newest first.
    pub fn threads_of(&self, project: Option<&str>, limit: usize) -> Result<Vec<Thread>> {
        self.select_threads(
            "id != ?1 AND id NOT IN (SELECT id FROM projects) AND project IS ?2 ORDER BY updated_at DESC LIMIT ?3",
            params![MAIN, project, limit as i64],
        )
    }

    pub fn thread(&self, id: &str) -> Result<Option<Thread>> {
        Ok(self.select_threads("id != ?1 AND id = ?2 AND id NOT IN (SELECT id FROM projects)", params![MAIN, id])?.pop())
    }

    fn select_threads(&self, filter: &str, p: impl rusqlite::Params) -> Result<Vec<Thread>> {
        let mut st = self.conn.prepare(&format!(
            "SELECT id, title, updated_at, COALESCE(state, 'done'), COALESCE(report, ''), unread, project FROM conversations WHERE {filter}"
        ))?;
        let rows = st.query_map(p, |r| {
            Ok(Thread { id: r.get(0)?, title: r.get(1)?, updated_at: r.get(2)?, state: r.get(3)?, report: r.get(4)?, unread: r.get(5)?, project: r.get(6)? })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Creates or edits a Sub Project.
    pub fn save_project(&self, id: &str, name: &str, folder: &str, instructions: &str, now_ms: i64) -> Result<()> {
        self.ensure(id, name, now_ms)?;
        self.conn.execute("UPDATE conversations SET title = ?2, cwd = ?3 WHERE id = ?1", params![id, name, folder])?;
        self.conn.execute(
            "INSERT INTO projects (id, name, instructions) VALUES (?1, ?2, ?3) ON CONFLICT(id) DO UPDATE SET name = ?2, instructions = ?3",
            params![id, name, instructions],
        )?;
        Ok(())
    }

    /// Hides a project and its threads; nothing is deleted.
    pub fn archive_project(&self, id: &str) -> Result<()> {
        self.conn.execute("UPDATE projects SET archived = 1 WHERE id = ?1", params![id])?;
        Ok(())
    }

    pub fn projects(&self) -> Result<Vec<Project>> {
        let mut st = self.conn.prepare(
            "SELECT p.id, p.name, p.instructions, COALESCE(c.cwd, '~'), COALESCE(c.state, 'done'), COALESCE(c.report, ''), c.unread
             FROM projects p JOIN conversations c ON c.id = p.id WHERE NOT p.archived ORDER BY p.name",
        )?;
        let rows = st.query_map([], |r| {
            Ok(Project { id: r.get(0)?, name: r.get(1)?, instructions: r.get(2)?, folder: r.get(3)?, state: r.get(4)?, report: r.get(5)?, unread: r.get(6)? })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn project(&self, id: &str) -> Result<Option<Project>> {
        Ok(self.projects()?.into_iter().find(|p| p.id == id))
    }

    /// Puts a thread under a project.
    pub fn set_project(&self, id: &str, project: &str) -> Result<()> {
        self.conn.execute("UPDATE conversations SET project = ?2 WHERE id = ?1", params![id, project])?;
        Ok(())
    }

    /// The project a conversation works for: itself for a project's chat, None for Main and its threads.
    pub fn owner(&self, id: &str) -> Result<Option<String>> {
        let q = "SELECT COALESCE((SELECT id FROM projects WHERE id = ?1), (SELECT project FROM conversations WHERE id = ?1))";
        Ok(self.conn.query_row(q, params![id], |r| r.get(0))?)
    }

    pub fn add_consult(&self, id: &str, asker: &str, question: &str, answer: &str) -> Result<()> {
        let at = self.next_seq(id)?;
        self.conn.execute("INSERT INTO consults (conversation, at, asker, question, answer) VALUES (?1, ?2, ?3, ?4, ?5)", params![id, at, asker, question, answer])?;
        Ok(())
    }

    pub fn set_folder(&self, id: &str, path: &str) -> Result<()> {
        self.conn.execute("UPDATE conversations SET cwd = ?2 WHERE id = ?1", params![id, path])?;
        Ok(())
    }

    pub fn folder(&self, id: &str) -> Result<Option<String>> {
        Ok(self.conn.query_row("SELECT cwd FROM conversations WHERE id = ?1", params![id], |r| r.get(0)).optional()?.flatten())
    }

    /// Folders of past conversations, the latest first.
    pub fn recent_folders(&self, limit: usize) -> Result<Vec<String>> {
        let mut st = self.conn.prepare("SELECT cwd FROM conversations WHERE cwd IS NOT NULL GROUP BY cwd ORDER BY MAX(updated_at) DESC LIMIT ?1")?;
        let rows = st.query_map(params![limit as i64], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn next_seq(&self, id: &str) -> Result<i64> {
        Ok(self.conn.query_row("SELECT COALESCE(MAX(seq), -1) + 1 FROM messages WHERE conversation = ?1", params![id], |r| r.get(0))?)
    }

    /// Writes `msgs` as the conversation's rows from `seq` on, replacing what was there (a turn saved midway).
    pub fn replace_from(&self, id: &str, seq: i64, msgs: &[Message], whys: &HashMap<String, Value>, now_ms: i64) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        self.conn.execute("DELETE FROM messages WHERE conversation = ?1 AND seq >= ?2", params![id, seq])?;
        self.append_with(id, msgs, whys, now_ms)?;
        tx.commit()?;
        Ok(())
    }

    #[cfg(test)]
    pub fn append(&self, id: &str, msgs: &[Message], now_ms: i64) -> Result<()> {
        self.append_with(id, msgs, &HashMap::new(), now_ms)
    }

    /// `whys`: call id → why it ran, kept beside the call's result.
    pub fn append_with(&self, id: &str, msgs: &[Message], whys: &HashMap<String, Value>, now_ms: i64) -> Result<()> {
        let next = self.next_seq(id)?;
        for (i, m) in msgs.iter().enumerate() {
            let m2 = strip_images(m);
            self.conn.execute(
                "INSERT INTO messages (conversation, seq, json, reasoning, at, why) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![id, next + i as i64, serde_json::to_string(&m2)?, m.reasoning, now_ms,
                        m.tool_call_id.as_ref().and_then(|c| whys.get(c)).map(Value::to_string)],
            )?;
        }
        self.conn.execute("UPDATE conversations SET updated_at = ?2 WHERE id = ?1", params![id, now_ms])?;
        Ok(())
    }

    /// Remembers that the conversation read something from this PC (see `sources::ReadPc`).
    pub fn mark_read(&self, id: &str) -> Result<()> {
        self.conn.execute("INSERT OR IGNORE INTO read_pc (conversation) VALUES (?1)", params![id])?;
        Ok(())
    }

    pub fn has_read(&self, id: &str) -> Result<bool> {
        Ok(self.conn.query_row("SELECT EXISTS(SELECT 1 FROM read_pc WHERE conversation = ?1)", params![id], |r| r.get(0))?)
    }

    /// Keeps `text` as what the user had asked when the thread started; later calls return that first one.
    pub fn asked(&self, id: &str, text: &str) -> Result<String> {
        self.conn.execute("INSERT OR IGNORE INTO asked (conversation, text) VALUES (?1, ?2)", params![id, text])?;
        Ok(self.conn.query_row("SELECT text FROM asked WHERE conversation = ?1", params![id], |r| r.get(0))?)
    }

    /// What stands in for the messages before the latest compaction, or "".
    pub fn summary(&self, id: &str) -> Result<String> {
        let q = "SELECT summary FROM summaries WHERE conversation = ?1 ORDER BY rowid DESC LIMIT 1";
        Ok(self.conn.query_row(q, params![id], |r| r.get(0)).optional()?.unwrap_or_default())
    }

    /// Compacts everything before the `keep`-th last thing said to the model: the messages stay, the model is
    /// sent `summary` instead. The divider is drawn after what is saved now.
    pub fn add_summary(&self, id: &str, keep: usize, summary: &str, tokens: (usize, usize)) -> Result<()> {
        let at = self.next_seq(id)?;
        let upto = self.numbered(id)?.iter().rev().filter(|(_, m)| m.role == "user" && user_words(m).is_some()).nth(keep.saturating_sub(1)).map_or(at, |(seq, _)| *seq);
        self.conn.execute(
            "INSERT INTO summaries (conversation, upto, at, summary, before_tokens, after_tokens) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![id, upto, at, summary, tokens.0 as i64, tokens.1 as i64],
        )?;
        Ok(())
    }

    /// Everything the user typed in the conversation (not Main's words, not the loop's notes).
    pub fn typed(&self, id: &str) -> Result<Vec<String>> {
        let all = self.numbered(id)?;
        let words = all.iter().filter(|(_, m)| m.role == "user").filter_map(|(_, m)| user_words(m));
        let words = words.map(|t| t.strip_prefix(FOLLOW_UP).unwrap_or(t));
        Ok(words.filter(|t| !t.starts_with(FROM_MAIN)).map(String::from).collect())
    }

    /// The latest thing Main wrote in the conversation.
    pub fn main_task(&self, id: &str) -> Result<Option<String>> {
        Ok(self.numbered(id)?.iter().rev().filter(|(_, m)| m.role == "user").filter_map(|(_, m)| user_words(m)).find(|t| t.starts_with(FROM_MAIN)).map(String::from))
    }

    /// Whether Main has written in the conversation: a thread it started, or added to.
    pub fn has_main_words(&self, id: &str) -> Result<bool> {
        Ok(self.main_task(id)?.is_some())
    }

    /// All messages with their place, oldest first; image parts are already placeholders.
    fn numbered(&self, id: &str) -> Result<Vec<(i64, Message)>> {
        let mut st = self.conn.prepare("SELECT seq, json, reasoning FROM messages WHERE conversation = ?1 ORDER BY seq")?;
        let rows = st.query_map(params![id], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, Option<String>>(2)?)))?;
        let mut v = Vec::new();
        for row in rows {
            let (seq, j, reasoning) = row?;
            let mut m: Message = serde_json::from_str(&j)?;
            m.reasoning = reasoning;
            v.push((seq, m));
        }
        Ok(v)
    }

    /// The last `limit` messages, oldest first, starting at a user message so tool results never lose their call.
    #[cfg(test)]
    pub fn history(&self, id: &str, limit: usize) -> Result<Vec<Message>> {
        let mut st = self.conn.prepare("SELECT json, reasoning FROM messages WHERE conversation = ?1 ORDER BY seq DESC LIMIT ?2")?;
        let rows = st.query_map(params![id, limit as i64], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?)))?;
        let mut v: Vec<Message> = Vec::new();
        for row in rows {
            let (j, reasoning) = row?;
            let mut m: Message = serde_json::from_str(&j)?;
            m.reasoning = reasoning;
            v.push(m);
        }
        v.reverse();
        let start = v.iter().position(|m| m.role == "user").unwrap_or(v.len());
        Ok(v.split_off(start))
    }

    /// What the model is sent of earlier turns: the user's words and the replies, without the other
    /// tool calls and results, so a long turn cannot push its question out of the last `limit` messages.
    /// The last turn is always whole, even past the limit.
    pub fn context(&self, id: &str, limit: usize) -> Result<Vec<Message>> {
        let mut v: Vec<Message> = Vec::new();
        let mut replies: Vec<String> = Vec::new(); // ids of the reply calls still waiting for their result
        let q = "SELECT upto FROM summaries WHERE conversation = ?1 ORDER BY rowid DESC LIMIT 1";
        let upto: i64 = self.conn.query_row(q, params![id], |r| r.get(0)).optional()?.unwrap_or(0);
        let mut all: Vec<Message> = self.numbered(id)?.into_iter().filter(|(seq, _)| *seq >= upto).map(|(_, m)| m).collect();
        if let Some(cut) = fresh(&all) {
            all = cut;
        }
        for mut m in all {
            m.reasoning = None;
            match m.role.as_str() {
                "user" => {
                    let Some(t) = user_words(&m).map(str::to_owned) else { continue };
                    m.content = Some(Content::Text(t));
                }
                "assistant" => {
                    let mut calls = m.tool_calls.take().unwrap_or_default();
                    calls.retain(|c| c.function.name == "reply");
                    if calls.is_empty() {
                        continue;
                    }
                    replies = calls.iter().map(|c| c.id.clone()).collect();
                    m.content = None;
                    m.tool_calls = Some(calls);
                }
                "tool" if m.tool_call_id.as_ref().is_some_and(|i| replies.contains(i)) => {}
                _ => continue,
            }
            v.push(m);
        }
        let from = v.len().saturating_sub(limit);
        let asks = |m: &Message| m.role == "user" && !m.text().starts_with(FOLLOW_UP);
        let start = v[from..].iter().position(asks).map(|i| from + i).or_else(|| v.iter().rposition(asks));
        Ok(v.split_off(start.unwrap_or(v.len())))
    }

    /// The conversation as the panel draws it, each tool row with why it ran.
    pub fn show(&self, id: &str) -> Result<Vec<Value>> {
        // dividers and consultations sit between turns: split the history at each
        let mut st = self.conn.prepare("SELECT at, summary, before_tokens, after_tokens FROM summaries WHERE conversation = ?1 ORDER BY rowid")?;
        let mut cuts = st
            .query_map(params![id], |r| Ok((r.get::<_, i64>(0)?, json!({"kind": "compacted", "text": r.get::<_, String>(1)?, "before": r.get::<_, i64>(2)?, "after": r.get::<_, i64>(3)?}))))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut st = self.conn.prepare("SELECT at, asker, question, answer FROM consults WHERE conversation = ?1 ORDER BY rowid")?;
        for row in st.query_map(params![id], |r| Ok((r.get::<_, i64>(0)?, json!({"kind": "asked", "from": r.get::<_, String>(1)?, "question": r.get::<_, String>(2)?, "answer": r.get::<_, String>(3)?}))))? {
            cuts.push(row?);
        }
        cuts.sort_by_key(|c| c.0);
        let mut rest = self.numbered(id)?;
        let mut out = Vec::new();
        for (at, row) in cuts {
            let later = rest.split_off(rest.partition_point(|(seq, _)| *seq < at));
            out.extend(display(&rest.into_iter().map(|(_, m)| m).collect::<Vec<_>>()));
            out.push(row);
            rest = later;
        }
        out.extend(display(&rest.into_iter().map(|(_, m)| m).collect::<Vec<_>>()));
        let mut st = self.conn.prepare("SELECT json, why FROM messages WHERE conversation = ?1 AND why IS NOT NULL ORDER BY seq DESC")?;
        let rows = st.query_map(params![id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        for row in rows {
            let (j, why) = row?;
            let call = serde_json::from_str::<Message>(&j)?.tool_call_id.unwrap_or_default();
            // newest first: some servers reuse call ids across turns
            if let Some(r) = out.iter_mut().rev().find(|r| r["kind"] == "tool" && r["id"] == call.as_str() && r["why"].is_null()) {
                r["why"] = serde_json::from_str(&why)?;
            }
        }
        Ok(out)
    }

    /// Newest first: `{id, title, updated_at}`.
    pub fn list(&self) -> Result<Vec<Value>> {
        let mut st = self.conn.prepare("SELECT id, title, updated_at FROM conversations ORDER BY updated_at DESC")?;
        let rows = st.query_map([], |r| Ok(json!({"id": r.get::<_, String>(0)?, "title": r.get::<_, String>(1)?, "updated_at": r.get::<_, i64>(2)?})))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn delete(&self, id: &str) -> Result<bool> {
        self.conn.execute("DELETE FROM messages WHERE conversation = ?1", params![id])?;
        Ok(self.conn.execute("DELETE FROM conversations WHERE id = ?1", params![id])? > 0)
    }

    /// Deletes conversations not touched since `before_ms`; returns their ids.
    pub fn prune(&self, before_ms: i64) -> Result<Vec<String>> {
        const OLD: &str = "SELECT id FROM conversations WHERE updated_at < ?1 AND id != ?2 AND id NOT IN (SELECT id FROM projects)";
        let ids = self.conn.prepare(OLD)?.query_map(params![before_ms, MAIN], |r| r.get(0))?.collect::<rusqlite::Result<Vec<String>>>()?;
        self.conn.execute(&format!("DELETE FROM messages WHERE conversation IN ({OLD})"), params![before_ms, MAIN])?;
        self.conn.execute(&format!("DELETE FROM conversations WHERE id IN ({OLD})"), params![before_ms, MAIN])?;
        Ok(ids)
    }
}

/// The handover notes of a `change_folder` call that asked for a fresh context.
/// A call's arguments as the history shows them.
fn shown(args: &str) -> String {
    serde_json::from_str::<Value>(args).ok().filter(|a| a["stdin"].is_string()).map_or_else(|| args.into(), |a| crate::shell::shown_args(&a).to_string())
}

fn handover_of(args: &str) -> Option<String> {
    let v: Value = serde_json::from_str(args).ok()?;
    v["summary"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned)
}

/// The messages cut at the last `change_folder` that handed over: the system prompt, the user's last words
/// before it with the notes, and everything from that call on. None when nothing handed over.
// shortcut: a call whose refusal was masked counts as done, and `fold` (after a progress report) drops the call and so
// the cut; keep the handover as state of the turn if either shows up in practice.
pub fn fresh(msgs: &[Message]) -> Option<Vec<Message>> {
    let done = |id: &str| msgs.iter().rev().any(|m| m.tool_call_id.as_deref() == Some(id) && !m.text().starts_with("{\"error\""));
    let (at, notes) = msgs.iter().enumerate().rev().find_map(|(i, m)| {
        let c = m.tool_calls.iter().flatten().rev().find(|c| c.function.name == "change_folder" && done(&c.id))?;
        Some((i, handover_of(&c.function.arguments)?))
    })?;
    let own = |m: &&Message| m.role == "user" && !["(system)", "[images returned by", LATE_RESULTS, FOLLOW_UP].iter().any(|p| m.text().starts_with(p));
    let asked = msgs[..at].iter().rposition(|m| own(&m))?;
    let mut request = msgs[asked].clone();
    let mut words = request.text().split("\n\n[fresh context]").next().unwrap_or_default().to_string();
    let follows: Vec<&Message> = msgs[asked + 1..at].iter().filter(|m| m.role == "user" && m.text().starts_with(FOLLOW_UP)).collect();
    for f in &follows {
        words.push_str("\n\n");
        words.push_str(&f.text());
    }
    let note = format!("\n\n[fresh context] The earlier conversation and tool results are gone. Go on from your handover notes:\n{notes}");
    match &mut request.content {
        Some(Content::Parts(parts)) => {
            parts.extend(follows.iter().map(|f| Part::Text { text: f.text() }));
            parts.push(Part::Text { text: note });
        }
        content => *content = Some(Content::Text(format!("{words}{note}"))),
    }
    let system = msgs.iter().take_while(|m| m.role == "system").cloned();
    Some(system.chain([request]).chain(msgs[at..].iter().cloned()).collect())
}

/// What the user typed in a "user" message; None for the loop's own notes and tool images.
fn user_words(m: &Message) -> Option<&str> {
    let t = match &m.content {
        Some(Content::Text(t)) => t.as_str(),
        _ => return None,
    };
    if t.starts_with("[images returned by") || t.starts_with("(system)") || t.starts_with(LATE_RESULTS) {
        return None;
    }
    t.split("\n\n(system)").next()
}

/// Puts `result` where the row's result says `{"status": .., "id": id}`.
fn fill(v: &mut Value, id: &str, result: &Value) -> bool {
    if v["status"].is_string() && v["id"] == id {
        *v = result.clone();
        return true;
    }
    match v {
        Value::Object(o) => o.values_mut().any(|x| fill(x, id, result)),
        Value::Array(a) => a.iter_mut().any(|x| fill(x, id, result)),
        _ => false,
    }
}

/// Whether something in a result is still open.
fn is_open(v: &Value) -> bool {
    match v {
        Value::Object(o) => (v["status"].is_string() && v["id"].is_string()) || o.values().any(is_open),
        Value::Array(a) => a.iter().any(is_open),
        _ => false,
    }
}

fn starts_turn(row: &Value) -> bool {
    row["kind"] == "user" && row["follow"] != true
}

/// Late results go into the rows of this turn that wait for them (ids start again every turn).
fn fill_late(out: &mut [Value], text: &str) {
    for l in text.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()) {
        let Some(id) = l["id"].as_str() else { continue };
        for row in out.iter_mut().rev().take_while(|r| !starts_turn(r)).filter(|r| r["kind"] == "tool") {
            let mut v: Value = row["result"].as_str().and_then(|r| serde_json::from_str(r).ok()).unwrap_or(Value::Null);
            if fill(&mut v, id, &l["result"]) {
                if !is_open(&v) {
                    v.as_object_mut().and_then(|o| o.remove("note")); // "it comes later" no longer holds
                }
                row["ok"] = v.get("error").is_none().into();
                row["result"] = gotoku::text::truncate(&v.to_string(), crate::SHOWN_RESULT).into();
            }
        }
    }
}

/// One plan card per question: a later plan rewrites the earlier one.
fn put_plan(out: &mut Vec<Value>, steps: &Value) {
    if steps.as_array().is_none_or(Vec::is_empty) {
        return;
    }
    let card = json!({"kind": "plan", "steps": steps});
    let since = out.iter().rposition(starts_turn).map_or(0, |i| i + 1);
    match out[since..].iter().position(|r| r["kind"] == "plan") {
        Some(i) => out[since + i] = card,
        None => out.push(card),
    }
}

/// Starts a message the user sent while a turn ran, so it is not taken for the start of a new turn.
pub const FOLLOW_UP: &str = "[follow-up] ";

/// Starts a task or message that Main wrote to a thread: shown as from Main, and never taken for the user's own
/// words (the judge must not read an AI's text as the user's permission).
pub const FROM_MAIN: &str = "[from Main] ";

/// A conversation as the panel draws it: user / assistant text, and one row per tool call.
pub fn display(msgs: &[Message]) -> Vec<Value> {
    let mut out = Vec::new();
    // rounds of the turn so far, and the step a progress report was asked for at
    let (mut rounds, mut report) = (0, None);
    for m in msgs {
        match m.role.as_str() {
            "user" => {
                if m.text().contains(REPORT) {
                    report = Some(rounds + 1);
                } else if user_words(m).is_some_and(|t| !t.starts_with(FOLLOW_UP)) {
                    (rounds, report) = (0, None);
                }
                if m.text().starts_with(LATE_RESULTS) {
                    fill_late(&mut out, &m.text());
                } else if let Some(t) = user_words(m) {
                    let (t, follow) = t.strip_prefix(FOLLOW_UP).map_or((t, false), |t| (t, true));
                    let mut row = match t.strip_prefix(FROM_MAIN) {
                        Some(t) => json!({"kind": "user", "text": t, "from": "Main"}),
                        None => json!({"kind": "user", "text": t}),
                    };
                    if follow {
                        row["follow"] = true.into();
                    }
                    out.push(row);
                }
            }
            "assistant" => {
                rounds += 1;
                if let Some(r) = m.reasoning.as_deref().filter(|r| !r.is_empty()) {
                    out.push(json!({"kind": "reasoning", "text": r}));
                }
                // plain text is not shown as a reply (the model speaks through `reply`): it was thinking
                let t = m.text();
                if !t.trim().is_empty() {
                    out.push(json!({"kind": "reasoning", "text": t}));
                }
                for c in m.tool_calls.iter().flatten() {
                    match c.function.name.as_str() {
                        "reply" => {
                            let v: Value = serde_json::from_str(&c.function.arguments).unwrap_or(Value::Null);
                            let text = v["text"].as_str().unwrap_or_default();
                            if let Some(step) = report.take() {
                                out.push(json!({"kind": "report", "step": step}));
                            }
                            match out.last_mut().filter(|r| r["kind"] == "assistant") {
                                Some(r) => r["text"] = format!("{}\n\n{text}", r["text"].as_str().unwrap_or_default()).into(),
                                None => out.push(json!({"kind": "assistant", "text": text})),
                            }
                            put_plan(&mut out, &v["plan"]);
                        }
                        "done" | "wait" => {}
                        "plan" => {
                            let v: Value = serde_json::from_str(&c.function.arguments).unwrap_or(Value::Null);
                            put_plan(&mut out, &v["steps"]);
                        }
                        _ => out.push(json!({"kind": "tool", "id": c.id, "name": c.function.name, "args": shown(&c.function.arguments), "step": rounds})),
                    }
                }
            }
            "tool" => {
                let id = m.tool_call_id.clone().unwrap_or_default();
                let v: Value = serde_json::from_str(&m.text()).unwrap_or(Value::Null);
                let ok = v.get("error").is_none();
                if let Some(row) = out.iter_mut().rev().find(|r| r["kind"] == "tool" && r["id"] == id.as_str()) {
                    row["ok"] = ok.into();
                    row["result"] = gotoku::text::truncate(&m.text(), crate::SHOWN_RESULT).into();
                    let notes = handover_of(row["args"].as_str().unwrap_or_default()).filter(|_| ok && row["name"] == "change_folder");
                    if let Some(notes) = notes {
                        out.push(json!({"kind": "handover", "folder": v["path"], "text": notes}));
                    }
                }
            }
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use gotoku::testing::{call, reply};

    #[test]
    fn a_follow_up_is_part_of_its_turn() {
        let call = |id: &str, name: &str| -> Message {
            serde_json::from_value(json!({"role": "assistant", "tool_calls": [{"id": id, "type": "function", "function": {"name": name, "arguments": "{}"}}]})).unwrap()
        };
        let msgs = vec![Message::new("user", "q"), call("1", "look"), Message::tool_result("1", r#"{"status": "running", "id": "w1"}"#.into()),
            Message::new("user", format!("{FOLLOW_UP}also this")), Message::new("user", format!("{LATE_RESULTS}\n{}", json!({"id": "w1", "result": {"seen": 1}})))];
        let d = display(&msgs);
        assert_eq!((d[2]["text"].as_str(), d[2]["follow"].as_bool()), (Some("also this"), Some(true)));
        assert_eq!(d[1]["step"], 1, "tool rows say which round they came from");
        assert_eq!(d[1]["result"], r#"{"seen":1}"#);
        let s = Store::open(":memory:").unwrap();
        s.ensure("c", "q", 0).unwrap();
        s.append("c", &msgs, 0).unwrap();
        assert_eq!(s.context("c", 1).unwrap()[0].text(), "q", "the turn starts at the question");
    }

    #[test]
    fn a_handover_cuts_what_is_sent() {
        let call = |id: &str, args: &str| -> Message {
            serde_json::from_value(json!({"role": "assistant", "tool_calls": [{"id": id, "type": "function", "function": {"name": "change_folder", "arguments": args}}]})).unwrap()
        };
        let mut msgs = vec![Message::new("system", "s"), Message::new("user", "old"), Message::new("user", "fix it"),
            call("2", r#"{"path": "a"}"#), Message::tool_result("2", "{}".into())];
        assert!(fresh(&msgs).is_none(), "no summary keeps the conversation");
        msgs.extend([call("3", r#"{"path": "b", "summary": "do X"}"#), Message::tool_result("3", r#"{"error": "no"}"#.into())]);
        assert!(fresh(&msgs).is_none(), "a refused call changes nothing");
        msgs.extend([call("4", r#"{"path": "c", "summary": "do Y"}"#), Message::tool_result("4", "{}".into())]);
        let cut = fresh(&msgs).unwrap();
        assert_eq!(cut.len(), 4);
        assert!(cut[1].text().starts_with("fix it\n\n[fresh context]") && cut[1].text().ends_with("do Y"));
        assert_eq!(fresh(&cut).unwrap()[1].text(), cut[1].text(), "cutting twice changes nothing");
    }

    #[test]
    fn a_report_gets_a_heading_and_saving_again_does_not_double_the_turn() {
        let say = |t: &str| reply(vec![call("reply", json!({"text": t}))]);
        let msgs = [Message::new("user", "q"), reply(vec![call("look", json!({}))]), Message::new("user", REPORT), say("half way")];
        let d = display(&msgs);
        assert_eq!((d[2]["kind"].as_str(), d[2]["step"].as_u64(), d[3]["text"].as_str()), (Some("report"), Some(2), Some("half way")));

        let s = Store::open(":memory:").unwrap();
        s.ensure("c", "q", 0).unwrap();
        s.append("c", &[Message::new("user", "before")], 0).unwrap();
        let seq = s.next_seq("c").unwrap();
        s.replace_from("c", seq, &msgs[..2], &HashMap::new(), 1).unwrap();
        s.replace_from("c", seq, &msgs, &HashMap::new(), 2).unwrap();
        assert_eq!(s.next_seq("c").unwrap(), 5);
    }

    #[test]
    fn late_results_fill_their_rows_and_are_not_the_users_words() {
        let id = |n: &str, id: &str| { let mut c = call(n, json!({})); c.id = id.into(); c };
        let msgs = [
            Message::new("user", "q"),
            reply(vec![id("run_shell", "a"), id("run_code", "b")]),
            Message::tool_result("a", json!({"status": "waiting", "id": "w1"}).to_string()),
            Message::tool_result("b", json!({"ok": true, "result": {"x": 1, "y": {"status": "running", "id": "w2"}}, "note": "running"}).to_string()),
            Message::new("user", format!("{LATE_RESULTS}\n{}\n{}\n\n(system) 2 rounds left", json!({"id": "w2", "result": [5]}), json!({"id": "w1", "result": {"error": "declined"}}))),
        ];
        let d = display(&msgs);
        assert_eq!(d.len(), 3);
        assert_eq!((d[1]["ok"].as_bool(), d[1]["result"].as_str()), (Some(false), Some(r#"{"error":"declined"}"#)));
        assert_eq!(serde_json::from_str::<Value>(d[2]["result"].as_str().unwrap()).unwrap(), json!({"ok": true, "result": {"x": 1, "y": [5]}}));
        assert!(user_words(&msgs[4]).is_none());
    }

    #[test]
    fn a_long_turn_still_reaches_the_next_one() {
        let s = Store::open(":memory:").unwrap();
        s.ensure("c1", "q", 1).unwrap();
        let ok = |id: &str| Message::tool_result(id, "{}".into());
        let mut turn = vec![Message::new("user", "essay in /tmp")];
        for _ in 0..13 {
            turn.push(reply(vec![call("run_code", json!({}))]));
            turn.push(ok("call_run_code"));
        }
        turn.push(Message::new("user", gotoku::agent::NUDGE));
        turn.push(reply(vec![call("reply", json!({"text": "could not"})), call("done", json!({}))]));
        turn.extend([ok("call_reply"), ok("call_done")]);
        s.append("c1", &turn, 2).unwrap();

        // even when the limit is smaller than the turn
        for limit in [1, 12] {
            let h = s.context("c1", limit).unwrap();
            assert_eq!(h.iter().map(|m| m.role.as_str()).collect::<Vec<_>>(), ["user", "assistant", "tool"]);
            assert_eq!(h[0].text(), "essay in /tmp");
            assert_eq!(h[1].tool_calls.as_ref().unwrap().len(), 1);
            assert_eq!(h[2].tool_call_id.as_deref(), Some("call_reply"));
        }
        // the limit drops whole older turns
        s.append("c1", &[Message::new("user", "next")], 3).unwrap();
        assert_eq!(s.context("c1", 3).unwrap().len(), 1);
        assert_eq!(s.context("c1", 4).unwrap().len(), 4);
    }

    #[test]
    fn saves_without_images_and_loads_from_a_user_message() {
        let s = Store::open(":memory:").unwrap();
        s.ensure("c1", "このエラーどう直す？\n詳しく", 1).unwrap();
        let q = Message::with_parts("user", vec![Part::Text { text: "このエラーどう直す？".into() }, Part::image("image/jpeg", b"x")]);
        let mut a = reply(vec![
            call("plan", json!({"steps": [{"text": "読む", "status": "done"}, {"text": "答える", "status": "doing"}]})),
            call("reply", json!({"text": "Field に multiline がない"})),
            call("done", json!({})),
        ]);
        a.reasoning = Some("考えた".into());
        let ok = || "{\"ok\":true}".to_string();
        s.append(
            "c1",
            &[
                q,
                reply(vec![call("plan", json!({"steps": [{"text": "読む", "status": "doing"}]})), call("look_screen", json!({}))]),
                Message::tool_result("call_look_screen", ok()),
                Message::new("assistant", "独り言"),
                Message::new("user", gotoku::agent::NUDGE),
                a,
                Message::tool_result("call_reply", ok()),
                Message::tool_result("call_done", ok()),
            ],
            2,
        )
        .unwrap();
        let h = s.history("c1", 50).unwrap();
        assert_eq!(h.len(), 8);
        assert_eq!(h[0].text(), "このエラーどう直す？\n[screenshot]");
        assert_eq!(h[5].reasoning.as_deref(), Some("考えた"));
        // a cut that would start at a tool result moves to the next user message
        assert!(s.history("c1", 3).unwrap().is_empty());
        assert_eq!(s.list().unwrap()[0]["title"], "このエラーどう直す？");

        let d = display(&h);
        assert_eq!(d[0]["kind"], "user");
        assert_eq!(d[1]["kind"], "plan");
        assert_eq!(d[1]["steps"][1]["status"], "doing");
        let d: Vec<_> = d.into_iter().filter(|r| r["kind"] != "plan").collect();
        assert_eq!(d[1]["kind"], "tool");
        assert_eq!(d[1]["ok"], true);
        assert_eq!(d[2]["text"], "独り言");
        assert_eq!(d[2]["kind"], "reasoning");
        assert_eq!(d[3]["kind"], "reasoning");
        assert_eq!(d[4]["kind"], "assistant");
        assert_eq!(d[4]["text"], "Field に multiline がない");
        assert_eq!(d.len(), 5);

        assert_eq!(s.prune(2).unwrap().len(), 0);
        assert_eq!(s.prune(3).unwrap().len(), 1);
        assert!(s.list().unwrap().is_empty());
        assert!(!s.delete("c1").unwrap());
    }

    #[test]
    fn a_plan_in_a_reply_is_one_card() {
        let say = |text: &str, status: &str| reply(vec![call("reply", json!({"text": text, "plan": [{"text": "読む", "status": status}]}))]);
        let d = display(&[Message::new("user", "q"), say("a", "doing"), say("b", "done"), reply(vec![call("reply", json!({"text": "c"}))])]);
        assert_eq!(d.iter().map(|r| r["kind"].as_str().unwrap()).collect::<Vec<_>>(), ["user", "assistant", "plan", "assistant"]);
        assert_eq!((&d[2]["steps"][0]["status"], &d[3]["text"]), (&json!("done"), &json!("b\n\nc")));
    }

    #[test]
    fn why_comes_back_with_the_tool_row() {
        let s = Store::open(":memory:").unwrap();
        s.ensure("c", "q", 1).unwrap();
        let mut call = Message::new("assistant", "");
        let c = gotoku::testing::call("irori__status", json!({}));
        let cid = c.id.clone();
        call.tool_calls = Some(vec![c]);
        let whys = HashMap::from([(cid.clone(), json!({"by": "you"}))]);
        s.append_with("c", &[Message::new("user", "q"), call, Message::tool_result(&cid, "{}".into())], &whys, 2).unwrap();
        let rows = s.show("c").unwrap();
        assert_eq!(rows.iter().find(|r| r["kind"] == "tool").unwrap()["why"]["by"], "you");
    }

    #[test]
    fn compaction_hides_old_turns_from_the_model_not_from_the_screen() {
        let s = Store::open(":memory:").unwrap();
        s.ensure("c", "one", 0).unwrap();
        let ask = |t: &str| vec![Message::new("user", t), reply(vec![call("reply", json!({"text": format!("re {t}")}))]), Message::tool_result("call_reply", "{}".into())];
        for t in ["one", "[follow-up] two", "(system) note", "[from Main] three", "four"] {
            s.append("c", &ask(t), 0).unwrap();
        }
        s.add_summary("c", 2, "short", (100, 10)).unwrap();
        assert_eq!(s.summary("c").unwrap(), "short");
        assert_eq!(s.context("c", usize::MAX).unwrap()[0].text(), "[from Main] three");
        let rows = s.show("c").unwrap();
        assert_eq!(rows[0]["text"], "one");
        assert_eq!(rows.last().unwrap()["kind"], "compacted");
        assert_eq!(s.typed("c").unwrap(), ["one", "two", "four"]);
        assert!(s.has_main_words("c").unwrap() && !s.has_main_words("other").unwrap());
        assert_eq!((s.asked("c", "first").unwrap(), s.asked("c", "later").unwrap()), ("first".into(), "first".into()));
    }

    #[test]
    fn a_project_keeps_its_threads_apart_and_archiving_hides_them() {
        let s = Store::open(":memory:").unwrap();
        s.save_project("p-1", "irori", "~/src/irori", "be brief", 0).unwrap();
        s.ensure("t1", "in project", 0).unwrap();
        s.set_project("t1", "p-1").unwrap();
        s.ensure("t2", "main's", 0).unwrap();
        assert_eq!(s.threads(9).unwrap().len(), 2);
        assert_eq!(s.threads_of(Some("p-1"), 9).unwrap()[0].id, "t1");
        assert_eq!(s.threads_of(None, 9).unwrap()[0].id, "t2");
        assert!(s.thread("p-1").unwrap().is_none());
        assert_eq!((s.owner("p-1").unwrap(), s.owner("t1").unwrap(), s.owner("t2").unwrap()), (Some("p-1".into()), Some("p-1".into()), None));
        s.add_consult("p-1", "Main", "can you?", "yes").unwrap();
        assert_eq!(s.show("p-1").unwrap()[0]["kind"], "asked");
        assert_eq!(s.prune(10).unwrap().len(), 2);
        assert_eq!(s.projects().unwrap().len(), 1);
        s.archive_project("p-1").unwrap();
        assert!(s.projects().unwrap().is_empty());
    }

    #[test]
    fn many_processes_can_open_a_new_database_at_once() {
        let dir = std::env::temp_dir().join(format!("irori-open-{}", std::process::id()));
        for round in 0..30 {
            std::fs::create_dir_all(&dir).unwrap();
            let db = dir.join(format!("{round}.db")).to_string_lossy().into_owned();
            std::thread::scope(|s| {
                let all: Vec<_> = (0..8).map(|_| s.spawn(|| Store::open(&db).map(drop))).collect();
                for t in all {
                    t.join().unwrap().unwrap();
                }
            });
        }
        std::fs::remove_dir_all(&dir).ok();
    }
}
