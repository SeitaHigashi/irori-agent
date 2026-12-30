//! `read_file`, `write_file`, `edit_file`: text files on the user's PC without going through a shell.
//!
//! - A read runs without asking exactly when `cat <path>` would (the shell's allow list), else the usual card.
//! - A write to a real file is worked out in memory first and shown as a diff on an Apply card, always: the
//!   judge's say is only advice there (see [`crate::judge::Judge::hard`]). Nothing is written before Apply, and
//!   not at all when the file changed since the card was made.
//! - `/tmp` is the conversation's scratch folder, as in `run_shell`. It is reached inside bubblewrap with
//!   everything else read-only, so a link the model left there can't lead a card-less write to a real file.

use std::collections::HashSet;
use std::io::{Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::{anyhow, bail, Context, Result};
use async_trait::async_trait;
use gotoku::tool::{function, req_str, Output, Tool};
use serde_json::{json, Value};
use similar::{ChangeTag, TextDiff};

use crate::folder::Folder;
use crate::judge;
use crate::proto::Io;
use crate::shell::{self, Scratch};
use crate::Turn;

/// Chars of a read the model gets at once: under gotoku's 8000-char clip, which would cut out the middle.
pub const READ_DIRECT: usize = 6000;
/// The same inside run_code, where the text stays in the program.
pub const READ_IN_CODE: usize = 64 << 10;
/// Biggest file that is read at all, and biggest one that is written.
const MAX_READ: u64 = 100 << 20;
const MAX_WRITE: usize = 1 << 20;
/// Diff lines sent to the card, and chars of the diff the judge reads.
const MAX_DIFF: usize = 2000;
const JUDGE_DIFF: usize = 2000;
/// Longest diff the reviewer decides on: it must see all of it.
const REVIEW_DIFF: usize = 20_000;

/// What the three tools share in one turn.
pub struct Files {
    pub io: Io,
    pub shell: shell::Judge,
    pub judge: Option<judge::Judge>,
    pub scratch: Option<Scratch>,
    /// Relative paths start here.
    pub folder: Folder,
    /// Chars one read returns.
    pub max_read: usize,
    /// The artifact vault.
    vault: PathBuf,
    /// Real files whose Apply card is still open.
    waiting: Mutex<HashSet<PathBuf>>,
}

/// Where a path the model gave leads.
#[derive(Debug, PartialEq)]
enum Place {
    /// In the conversation's /tmp (as the shell sees it).
    Scratch(PathBuf),
    /// In the artifact vault: no card.
    Vault(PathBuf),
    /// A real file, links followed; `exists` or to be created.
    Real { path: PathBuf, exists: bool },
}

/// Takes a path off the waiting list when its card is answered or the turn is stopped.
struct Waiting<'a>(&'a Files, PathBuf);

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        self.0.waiting.lock().unwrap().remove(&self.1);
    }
}

extern "C" {
    fn access(path: *const std::ffi::c_char, mode: i32) -> i32;
}

fn writable(p: &Path) -> bool {
    const W_OK: i32 = 2;
    // SAFETY: a NUL-terminated string
    std::ffi::CString::new(p.as_os_str().as_bytes()).is_ok_and(|c| unsafe { access(c.as_ptr(), W_OK) } == 0)
}

/// `~/x`, an absolute path or one relative to `base`; `..` is refused because it means something else once a folder is a link.
fn absolute(base: &Path, path: &str) -> Result<PathBuf> {
    let p = crate::folder::resolve(base, path);
    if path.is_empty() || !p.is_absolute() || p.components().any(|c| c == Component::ParentDir) {
        bail!("{path}: give an absolute path, ~/... or a path in the current folder, without ..");
    }
    Ok(p.components().collect())
}

/// Follows the links of a real path, also when its last parts don't exist yet.
fn real(p: &Path) -> Result<Place> {
    if std::fs::symlink_metadata(p).is_ok() {
        let path = p.canonicalize().with_context(|| format!("{}: a link that leads nowhere", p.display()))?;
        return Ok(Place::Real { path, exists: true });
    }
    let (Some(dir), Some(name)) = (p.parent(), p.file_name()) else { bail!("{}: not a file", p.display()) };
    let Place::Real { path, exists } = real(dir)? else { unreachable!("real() returns real places") };
    if exists && !path.is_dir() {
        bail!("{}: not a folder", path.display());
    }
    Ok(Place::Real { path: path.join(name), exists: false })
}

/// Whether a write changes something in irori's config folder `conf`, which (or whose settings.json) may be a link into a dotfiles repo.
fn in_settings(conf: &Path, given: &Path, real: &Path) -> bool {
    given.starts_with(conf)
        || real.starts_with(conf)
        || conf.canonicalize().is_ok_and(|c| real.starts_with(c))
        || conf.join("settings.json").canonicalize().is_ok_and(|s| s == real)
}

/// Whether the reviewer may decide on a write to `file` (links resolved) in the chat's folder: not when the folder is
/// all of home or holds settings or keys, and not for git's own files, secrets and what the AI reads as instructions.
fn reviewable(home: &Path, folder: &Path, file: &Path) -> bool {
    let (Ok(home), Ok(folder)) = (home.canonicalize(), folder.canonicalize()) else { return false };
    let Ok(rel) = file.strip_prefix(&folder) else { return false };
    let private = [".config", ".local", ".cache", ".ssh", ".gnupg"].iter().any(|d| file.starts_with(home.join(d)));
    if home.starts_with(&folder) || private {
        return false;
    }
    // the folder itself may be inside a .git
    let git = file.components().any(|c| c.as_os_str().eq_ignore_ascii_case(".git"));
    let hidden = rel.components().any(|c| [".ssh", ".gnupg"].iter().any(|d| c.as_os_str().eq_ignore_ascii_case(d)));
    let name = file.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
    let secret = name.starts_with(".env")
        || name.starts_with("id_")
        || [".netrc", ".npmrc", ".pypirc", ".git-credentials", "credentials", "credentials.json"].contains(&name.as_str())
        || [".pem", ".key", ".p12", ".pfx", ".age", ".gpg", ".kdbx"].iter().any(|e| name.ends_with(e));
    // also when the instruction file is a link to this one
    let instructions = ["AGENTS.md", "CLAUDE.md"];
    let linked = file.ancestors().skip(1).any(|d| instructions.iter().any(|n| d.join(n).canonicalize().is_ok_and(|p| p == file)));
    !(git || hidden || secret || linked || instructions.iter().any(|n| name == n.to_lowercase()))
}

/// What the reviewer reads of the changes an isolated command made: (real path, its copy in the isolation, kind).
/// None when one of them is not for the reviewer to decide, or they are too long for it to see whole.
pub fn review_changes<'a>(home: &Path, folder: &Path, changes: impl Iterator<Item = (&'a Path, PathBuf, &'a str)>) -> Option<Vec<Value>> {
    let text = |p: &Path| {
        let m = std::fs::metadata(p).ok().filter(|m| m.is_file() && m.len() <= MAX_WRITE as u64)?;
        let t = String::from_utf8(std::fs::read(p).ok()?).ok().filter(|t| !t.contains('\0'))?;
        Some((t, m.mode() & 0o7777))
    };
    let (mut out, mut left) = (Vec::new(), REVIEW_DIFF);
    for (path, copy, kind) in changes {
        let Ok(Place::Real { path: real, exists }) = real(path) else { return None };
        let link = |p: &Path| std::fs::symlink_metadata(p).is_ok_and(|m| m.is_symlink());
        if kind == "deleted" || link(path) || link(&copy) || in_settings(&home.join(".config/irori"), path, &real) || !reviewable(home, folder, &real) {
            return None;
        }
        let mut c = json!({"path": real});
        let mut shown = String::new();
        if copy.is_dir() {
            if exists {
                return None; // only its permissions changed
            }
            c["new_folder"] = json!(true);
        } else {
            let (new, mode) = text(&copy)?;
            let (old, was) = if exists { text(&real)? } else { Default::default() };
            shown = diff(&old, &new).0.join("\n");
            c["new_file"] = json!(!exists);
            // Apply copies the permissions too
            if exists && was != mode {
                c["mode"] = json!(format!("{was:04o} -> {mode:04o}"));
            } else if !exists && mode & 0o7111 != 0 {
                c["mode"] = json!(format!("{mode:04o}"));
            }
        }
        left = left.checked_sub(shown.chars().count() + real.as_os_str().len())?;
        c["diff"] = json!(shown);
        out.push(c);
    }
    Some(out)
}

fn read_all(p: &Path) -> Result<Vec<u8>> {
    let m = std::fs::metadata(p).with_context(|| p.display().to_string())?;
    if !m.is_file() {
        bail!("{}: not a file{}", p.display(), if m.is_dir() { " but a folder: list it with run_shell ls" } else { "" });
    }
    let mut v = Vec::new();
    std::fs::File::open(p).and_then(|f| f.take(MAX_READ + 1).read_to_end(&mut v)).with_context(|| p.display().to_string())?;
    Ok(v)
}

/// Lines `offset`.. (from 1) of a file, at most `limit` lines and `max` chars as the model gets them.
fn page(path: &str, bytes: &[u8], offset: usize, limit: usize, max: usize) -> Result<Value> {
    if bytes.len() as u64 > MAX_READ {
        bail!("{path}: over {} MB; look into it with run_shell (grep, tail)", MAX_READ >> 20);
    }
    if bytes.contains(&0) {
        bail!("{path}: not a text file");
    }
    let text = String::from_utf8_lossy(bytes);
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let total = lines.len();
    if offset > total.max(1) {
        bail!("{path} has only {total} lines");
    }
    // JSON escapes count: they are part of what the loop clips
    let cost = |s: &str| Value::from(s).to_string().chars().count() - 2;
    let (mut out, mut used, mut n, mut cut) = (String::new(), 0, 0, false);
    for l in lines.iter().skip(offset - 1).take(limit) {
        let c = cost(l);
        if used + c > max {
            if n == 0 {
                // one line longer than a whole page
                let mut left = max;
                out.extend(l.chars().take_while(|ch| {
                    let c = cost(ch.encode_utf8(&mut [0; 4]));
                    let fits = c <= left;
                    left = left.saturating_sub(c);
                    fits
                }));
                n = 1;
                cut = true;
            }
            break;
        }
        out.push_str(l);
        used += c;
        n += 1;
    }
    let mut v = json!({"path": path, "content": out, "from": offset, "to": offset + n - usize::from(n > 0), "total_lines": total});
    if offset - 1 + n < total {
        v["next_offset"] = json!(offset + n);
    }
    if cut {
        v["note"] = json!(format!("line {offset} is too long and was cut"));
    }
    Ok(v)
}

/// Applies the replacements in order; an `old` that isn't there exactly once (without `all`) fails the lot.
fn replace(text: &str, edits: &[Value]) -> Result<String> {
    if edits.is_empty() {
        bail!("edits is empty");
    }
    let mut text = text.to_string();
    for (i, e) in edits.iter().enumerate() {
        let n = i + 1;
        let (Some(old), Some(new)) = (e["old"].as_str().filter(|s| !s.is_empty()), e["new"].as_str()) else {
            bail!("edit {n}: needs old (not empty) and new");
        };
        match text.matches(old).count() {
            0 => bail!("edit {n}: old is not in the file; nothing was written. Copy it exactly from read_file, spaces and line breaks too"),
            1 => text = text.replacen(old, new, 1),
            _ if e["all"] == true => text = text.replace(old, new),
            c => bail!("edit {n}: old is in the file {c} times; nothing was written. Add lines around it, or set all"),
        }
    }
    Ok(text)
}

/// Diff lines (` `, `+`, `-` first; `⋯` between parts) with 2 lines around each change, and the counts.
fn diff(old: &str, new: &str) -> (Vec<String>, usize, usize) {
    let d = TextDiff::from_lines(old, new);
    let (mut out, mut add, mut del) = (Vec::new(), 0, 0);
    for (i, group) in d.grouped_ops(2).iter().enumerate() {
        if i > 0 {
            out.push("⋯".into());
        }
        for c in group.iter().flat_map(|op| d.iter_changes(op)) {
            let sign = match c.tag() {
                ChangeTag::Equal => ' ',
                ChangeTag::Insert => {
                    add += 1;
                    '+'
                }
                ChangeTag::Delete => {
                    del += 1;
                    '-'
                }
            };
            let line = c.value();
            let end = if line.ends_with('\n') { "" } else { "  (no line break at the end)" };
            out.push(format!("{sign}{}{end}", line.trim_end_matches('\n').replace('\r', "␍")));
        }
    }
    (out, add, del)
}

impl Files {
    pub fn new(io: Io, shell: shell::Judge, judge: Option<judge::Judge>, scratch: Option<Scratch>, folder: Folder, max_read: usize) -> Arc<Self> {
        Arc::new(Self { io, shell, judge, scratch, folder, max_read, vault: crate::vault::dir(), waiting: Default::default() })
    }

    pub fn tools(self: &Arc<Self>) -> Vec<Box<dyn Tool<Turn>>> {
        vec![Box::new(ReadFile(Arc::clone(self))), Box::new(WriteFile(Arc::clone(self))), Box::new(EditFile(Arc::clone(self)))]
    }

    /// The scratch folder when `/tmp` means it: only where the isolation works (elsewhere run_shell uses the real /tmp).
    fn place(&self, path: &str) -> Result<Place> {
        let p = absolute(&self.folder.get(), path)?;
        if p.starts_with("/tmp") && self.scratch.is_some() && shell::overlay_available() {
            return Ok(Place::Scratch(p));
        }
        let place = real(&p)?;
        let at = |p: &Path| p.starts_with(&self.vault);
        match place {
            Place::Real { path: real, .. } if at(&real) && shell::bwrap_works() => Ok(Place::Vault(real)),
            // a path given in the vault is never a way to a file outside it
            Place::Real { .. } if at(&p) && shell::bwrap_works() => bail!("{path}: a link out of the artifacts folder"),
            place => Ok(place),
        }
    }

    /// The file's bytes, None when it isn't there.
    async fn load(&self, place: &Place) -> Result<Option<Vec<u8>>> {
        match place {
            Place::Scratch(p) => self.scratch.as_ref().expect("place() checked scratch").read(p, MAX_READ + 1).await,
            Place::Real { exists: false, .. } => Ok(None),
            Place::Vault(p) if !p.exists() => Ok(None),
            Place::Vault(path) | Place::Real { path, .. } => {
                let p = path.clone();
                tokio::task::spawn_blocking(move || read_all(&p)).await?.map(Some)
            }
        }
    }

    async fn read(&self, args: &Value) -> Result<Value> {
        let path = req_str(args, "path")?;
        let place = self.place(path)?;
        let bytes = self.load(&place).await?.ok_or_else(|| anyhow!("{path}: no such file"))?;
        let num = |k: &str, d: usize| args[k].as_u64().map_or(d, |n| (n as usize).max(1));
        let mut v = page(path, &bytes, num("offset", 1), num("limit", usize::MAX), self.max_read)?;
        if matches!(&place, Place::Real { path, .. } if self.waiting.lock().unwrap().contains(path)) {
            v["pending"] = json!("a change to this file is waiting for the user's OK and is not in this content");
        }
        Ok(v)
    }

    /// Writes what `make` turns the present content (None: no file) into, after the user's Apply for a real file.
    async fn write(&self, name: &str, path: &str, make: impl FnOnce(Option<String>) -> Result<String>) -> Result<Value> {
        let place = self.place(path)?;
        let mut card = json!({"path": path});
        let mut base = None;
        let mut _waiting = None;
        if let Place::Real { path: real, exists } = &place {
            if real.starts_with("/nix/store") {
                bail!("{path} leads to {}: Nix manages it. Change the Nix or home-manager config it comes from", real.display());
            }
            let at = if *exists { Some(real.as_path()) } else { real.ancestors().find(|a| a.exists()) };
            if !at.is_some_and(writable) {
                bail!("{}: no permission to write here", real.display());
            }
            if !self.waiting.lock().unwrap().insert(real.clone()) {
                bail!("{}: an earlier change to this file is still waiting for the user's answer; wait for its result first", real.display());
            }
            _waiting = Some(Waiting(self, real.clone()));
            card = json!({"path": real});
            // before reading, so a change in between counts as one
            base = shell::state(real, false).map(|s| s.0);
        }
        let old = match self.load(&place).await? {
            Some(b) if b.len() > MAX_WRITE => bail!("{path}: over {} MB, too big to change here", MAX_WRITE >> 20),
            Some(b) => Some(String::from_utf8(b).ok().filter(|s| !s.contains('\0')).ok_or_else(|| anyhow!("{path}: not a UTF-8 text file"))?),
            None => None,
        };
        let created = old.is_none();
        let before = old.clone().unwrap_or_default();
        let new = make(old)?;
        if new.len() > MAX_WRITE {
            bail!("the content is over {} MB", MAX_WRITE >> 20);
        }
        if !created && new == before {
            return Ok(json!({"path": path, "changed": false, "note": "the file already has this content"}));
        }
        let (lines, added, removed) = diff(&before, &new);
        let mut res = json!({"path": card["path"], "created": created, "added": added, "removed": removed});
        if let Place::Vault(p) = &place {
            if crate::vault::used(&self.vault) - before.len().min(MAX_WRITE) as u64 + new.len() as u64 > crate::vault::LIMIT {
                bail!("the artifacts folder is full ({} MB); the user can delete artifacts in the panel", crate::vault::LIMIT >> 20);
            }
            if !created {
                crate::vault::keep(&self.vault, p, before.as_bytes())?;
            }
            std::fs::create_dir_all(&self.vault)?;
            shell::write_in(&self.vault, &self.vault, p, new.as_bytes()).await?;
            res["path"] = json!(p);
            res["artifact"] = json!(crate::vault::name_of(&self.vault, p));
            return Ok(res);
        }
        let Place::Real { path: real, .. } = &place else {
            let sc = self.scratch.as_ref().expect("place() checked scratch");
            sc.write(&absolute(&self.folder.get(), path)?, new.as_bytes()).await?;
            self.io.emit(sc.event()).await;
            res["isolated"] = json!(true);
            return Ok(res);
        };
        card["created"] = json!(created);
        card["added"] = json!(added);
        card["removed"] = json!(removed);
        card["more"] = json!(lines.len().saturating_sub(MAX_DIFF));
        // irori's allow list and judge settings live there
        let home = PathBuf::from(shell::home());
        let folder = self.folder.get();
        let settings = in_settings(&home.join(".config/irori"), &absolute(&folder, path)?, real);
        card["settings"] = json!(settings);
        let all = lines.join("\n");
        let review = self.judge.as_ref().is_some_and(|j| j.cfg.review.is_some())
            && !settings
            && all.chars().count() <= REVIEW_DIFF
            && reviewable(&home, &folder, real);
        let seen = if review { all } else { gotoku::text::truncate(&all, JUDGE_DIFF) };
        card["diff"] = json!(lines.into_iter().take(MAX_DIFF).collect::<Vec<_>>());
        let mut args = json!({"path": real, "diff": seen});
        let call = crate::work::call_id();
        let mut ev = json!({"ev": "approve", "call": call, "name": name, "args": {"path": real}, "file": card});
        if review {
            args["current_folder"] = json!(folder);
            args["new_file"] = json!(created);
            ev["folder"] = json!(folder);
        }
        match judge::approve(&self.io, &self.judge, &call, name, &args, ev).await {
            judge::Answer::Yes => {}
            judge::Answer::Declined => {
                res["applied"] = json!(false);
                res["note"] = json!("The user discarded the change: nothing was written.");
                return Ok(res);
            }
            judge::Answer::Blocked(e) => bail!(e),
        }
        // resolved again: a folder on the way may have become a link to somewhere else
        if self::real(real).ok().as_ref() != Some(&place) || shell::state(real, false).map(|s| s.0) != base {
            bail!("{}: changed since the card was shown, so nothing was written. Read it again", real.display());
        }
        put(real, &new, created).with_context(|| format!("{}: could not write", real.display()))?;
        res["applied"] = json!(true);
        Ok(res)
    }
}

fn put(p: &Path, text: &str, created: bool) -> std::io::Result<()> {
    let mut o = std::fs::OpenOptions::new();
    o.write(true);
    if created {
        std::fs::create_dir_all(p.parent().unwrap_or(p))?;
        o.create_new(true);
    } else {
        o.truncate(true);
    }
    o.open(p)?.write_all(text.as_bytes())
}

struct ReadFile(Arc<Files>);
struct WriteFile(Arc<Files>);
struct EditFile(Arc<Files>);

#[async_trait]
impl Tool<Turn> for ReadFile {
    fn schema(&self) -> Value {
        function(
            "read_file",
            "Read a text file on the user's PC, by lines. Returns content, from, to, total_lines, and next_offset when there is more. \
             Use this instead of cat.",
            json!({"path": {"type": "string", "description": "absolute, ~/..., or relative to the current folder"},
                   "offset": {"type": "integer", "description": "first line, default 1"},
                   "limit": {"type": "integer", "description": "number of lines, default as many as fit"}}),
            &["path"],
        )
    }
    fn needs_approval(&self, args: &Value) -> bool {
        if matches!(self.0.place(args["path"].as_str().unwrap_or_default()), Ok(Place::Vault(_))) {
            return false;
        }
        self.0.shell.asks(&["cat", args["path"].as_str().unwrap_or_default()])
    }
    async fn call(&self, _: &mut Turn, args: Value) -> Result<Output> {
        Ok(self.0.read(&args).await?.into())
    }
}

#[async_trait]
impl Tool<Turn> for WriteFile {
    fn schema(&self) -> Value {
        function(
            "write_file",
            "Create a text file on the user's PC. The user sees it and applies or discards it (result: applied); /tmp is your scratch \
             folder and needs no OK. To change part of a file use edit_file; replacing a whole existing file needs overwrite.",
            json!({"path": {"type": "string", "description": "absolute, ~/..., or relative to the current folder"}, "content": {"type": "string"}, "overwrite": {"type": "boolean"}}),
            &["path", "content"],
        )
    }
    async fn call(&self, _: &mut Turn, args: Value) -> Result<Output> {
        let path = req_str(&args, "path")?;
        let content = args["content"].as_str().ok_or_else(|| anyhow!("content is missing"))?;
        let make = |old: Option<String>| {
            if old.is_some() && args["overwrite"] != true {
                bail!("{path} already exists: change it with edit_file, or set overwrite to replace all of it");
            }
            Ok(content.to_string())
        };
        Ok(self.0.write("write_file", path, make).await?.into())
    }
}

#[async_trait]
impl Tool<Turn> for EditFile {
    fn schema(&self) -> Value {
        function(
            "edit_file",
            "Change parts of a text file on the user's PC: each edit replaces old with new. old must be copied exactly from the file and \
             occur once (or set all). Put all changes to one file in one call. The user sees the diff and applies or discards it (result: applied).",
            json!({"path": {"type": "string", "description": "absolute, ~/..., or relative to the current folder"}, "edits": {"type": "array", "items": {"type": "object", "properties": {
                "old": {"type": "string"}, "new": {"type": "string"}, "all": {"type": "boolean"}}, "required": ["old", "new"]}}}),
            &["path", "edits"],
        )
    }
    async fn call(&self, _: &mut Turn, args: Value) -> Result<Output> {
        let path = req_str(&args, "path")?;
        let edits = args["edits"].as_array().ok_or_else(|| anyhow!("edits is missing"))?;
        let make = |old: Option<String>| replace(&old.ok_or_else(|| anyhow!("{path}: no such file; create it with write_file"))?, edits);
        Ok(self.0.write("edit_file", path, make).await?.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().canonicalize().unwrap().join(format!("irori-files-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// Files whose cards are answered by `answer` (which may change the disk first).
    fn files(answer: impl Fn(&Value) -> bool + Send + 'static) -> Arc<Files> {
        let (w, r) = tokio::io::duplex(1 << 20);
        let io = Io::new(w);
        let (mut feed, inp) = tokio::io::duplex(1 << 16);
        let reader = io.clone();
        tokio::spawn(async move { reader.read_answers(tokio::io::BufReader::new(inp)).await });
        tokio::spawn(async move {
            use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
            let mut lines = tokio::io::BufReader::new(r).lines();
            while let Ok(Some(l)) = lines.next_line().await {
                let ev: Value = serde_json::from_str(&l).unwrap();
                if ev["ev"] == "approve" {
                    let a = json!({"id": ev["id"], "ok": answer(&ev)});
                    feed.write_all(format!("{a}\n").as_bytes()).await.unwrap();
                }
            }
        });
        Files::new(io, shell::Judge::new(None), None, None, Folder::default(), READ_DIRECT)
    }

    async fn call(f: &Arc<Files>, i: usize, args: Value) -> Result<Value> {
        f.tools()[i].call(&mut Turn::default(), args).await.map(|o| o.value)
    }

    #[tokio::test]
    async fn the_vault_needs_no_card_and_links_cannot_leave_it() {
        if !shell::bwrap_works() {
            return;
        }
        let d = dir("vault");
        let (vault, outside) = (d.join("vault"), d.join("secret"));
        std::fs::create_dir_all(&vault).unwrap();
        std::fs::write(&outside, "s").unwrap();
        std::os::unix::fs::symlink(&outside, vault.join("link")).unwrap();
        // a card would be refused, so anything that succeeds went without one
        let mut f = files(|_| false);
        Arc::get_mut(&mut f).unwrap().vault = vault.clone();
        let p = vault.join("page/index.html");
        let made = call(&f, 1, json!({"path": p, "content": "a"})).await.unwrap();
        assert_eq!((made["artifact"].as_str(), std::fs::read_to_string(&p).unwrap().as_str()), (Some("page"), "a"));
        assert!(!f.tools()[0].needs_approval(&json!({"path": p})));
        for i in [0, 1] {
            assert!(call(&f, i, json!({"path": vault.join("link"), "content": "x", "overwrite": true})).await.is_err());
        }
        assert_eq!(std::fs::read_to_string(&outside).unwrap(), "s");
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn pages_by_lines_and_chars() {
        let v = page("f", b"a\nb\nc\nd", 2, 2, 100).unwrap();
        assert_eq!((v["content"].as_str(), v["to"].as_u64(), v["next_offset"].as_u64(), v["total_lines"].as_u64()), (Some("b\nc\n"), Some(3), Some(4), Some(4)));
        // "a\n" costs 3 once escaped
        assert_eq!(page("f", b"a\nb\nc\n", 1, 99, 7).unwrap()["next_offset"], 3);
        let long = page("f", "あああ\nb".as_bytes(), 1, 99, 2).unwrap();
        assert_eq!((long["content"].as_str(), long["next_offset"].as_u64()), (Some("ああ"), Some(2)));
        assert_eq!(page("f", b"", 1, 99, 10).unwrap()["total_lines"], 0);
        assert!(page("f", b"a\n", 5, 1, 10).is_err());
        assert!(page("f", b"\x89PNG\0", 1, 1, 10).is_err());
    }

    #[test]
    fn edits_need_one_match_each() {
        let e = |v: Value| replace("a b a\nc", v.as_array().unwrap());
        assert_eq!(e(json!([{"old": "b", "new": "x"}, {"old": "x a", "new": "y"}])).unwrap(), "a y\nc");
        assert_eq!(e(json!([{"old": "a", "new": "z", "all": true}])).unwrap(), "z b z\nc");
        for bad in [json!([]), json!([{"old": "a", "new": "z"}]), json!([{"old": "q", "new": ""}]), json!([{"old": "", "new": "z"}])] {
            assert!(e(bad).is_err());
        }
    }

    #[test]
    fn diff_shows_changes_with_context() {
        let (l, add, del) = diff("1\n2\n3\n4\n5\n6\n7\n8\n9\n", "1\n2\n3\nx\n5\n6\n7\n8\n9");
        assert_eq!((add, del), (2, 2));
        assert_eq!(l, [" 2", " 3", "-4", "+x", " 5", " 6", " 7", " 8", "-9", "+9  (no line break at the end)"]);
    }

    #[test]
    fn paths_resolve_from_the_folder() {
        let base = Path::new("/a");
        assert_eq!(absolute(base, "~/a").unwrap(), Path::new(&shell::home()).join("a"));
        assert_eq!(absolute(base, "./b").unwrap(), Path::new("/a/b"));
        for bad in ["/tmp/../etc/x", "~/../x", "../x", ""] {
            assert!(absolute(base, bad).is_err(), "{bad}");
        }
    }

    #[tokio::test]
    async fn reads_ask_only_when_cat_would() {
        let mut f = files(|_| true);
        assert!(!f.tools()[0].needs_approval(&json!({"path": "/etc/hostname"})));
        Arc::get_mut(&mut f).unwrap().shell = shell::Judge::new(Some(vec!["ls".into()]));
        assert!(f.tools()[0].needs_approval(&json!({"path": "/etc/hostname"})));
    }

    #[tokio::test]
    async fn writes_only_after_apply() {
        let d = dir("apply");
        let p = d.join("sub/n.txt");
        let no = files(|_| false);
        assert_eq!(call(&no, 1, json!({"path": p, "content": "hi\n"})).await.unwrap()["applied"], false);
        assert!(!p.exists() && !d.join("sub").exists());
        let f = files(|ev| {
            assert!(ev["file"]["diff"].is_array());
            true
        });
        assert_eq!(call(&f, 1, json!({"path": p, "content": "hi\n"})).await.unwrap()["applied"], true);
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "hi\n");
        assert!(call(&f, 1, json!({"path": p, "content": "x"})).await.unwrap_err().to_string().contains("already exists"));
        assert_eq!(call(&f, 2, json!({"path": p, "edits": [{"old": "hi", "new": "ho"}]})).await.unwrap()["applied"], true);
        assert_eq!(call(&f, 0, json!({"path": p})).await.unwrap()["content"], "ho\n");
        // the card shows where a link really leads
        let link = d.join("l");
        std::os::unix::fs::symlink(&p, &link).unwrap();
        assert_eq!(call(&f, 1, json!({"path": link, "content": "", "overwrite": true})).await.unwrap()["path"], json!(p));
        assert!(link.is_symlink() && std::fs::read(&p).unwrap().is_empty());
        std::fs::remove_dir_all(d).unwrap();
    }

    #[tokio::test]
    async fn a_file_changed_behind_the_card_is_kept() {
        let d = dir("stale");
        let p = d.join("f");
        std::fs::write(&p, "one").unwrap();
        let q = p.clone();
        let f = files(move |_| std::fs::write(&q, "theirs").is_ok());
        assert!(call(&f, 2, json!({"path": p, "edits": [{"old": "one", "new": "two"}]})).await.unwrap_err().to_string().contains("changed since"));
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "theirs");
        assert!(f.waiting.lock().unwrap().is_empty());
        std::fs::remove_dir_all(d).unwrap();
    }

    #[tokio::test]
    async fn one_open_card_per_file() {
        let d = dir("open");
        let p = d.join("f");
        std::fs::write(&p, "one").unwrap();
        let f = files(|_| true);
        f.waiting.lock().unwrap().insert(p.clone());
        assert!(call(&f, 1, json!({"path": p, "content": "x", "overwrite": true})).await.unwrap_err().to_string().contains("still waiting"));
        assert!(call(&f, 0, json!({"path": p})).await.unwrap()["pending"].is_string());
        assert!(f.waiting.lock().unwrap().contains(&p), "the refused call must not free the first one");
        std::fs::remove_dir_all(d).unwrap();
    }

    #[tokio::test]
    async fn a_folder_swapped_for_a_link_behind_the_card_is_refused() {
        let d = dir("swap");
        let (a, b) = (d.join("a"), d.join("b"));
        std::fs::create_dir(&a).unwrap();
        std::fs::create_dir(&b).unwrap();
        let (from, to) = (a.clone(), b.clone());
        let f = files(move |_| std::fs::remove_dir(&from).and_then(|_| std::os::unix::fs::symlink(&to, &from)).is_ok());
        assert!(call(&f, 1, json!({"path": a.join("n"), "content": "x"})).await.unwrap_err().to_string().contains("changed since"));
        assert!(!b.join("n").exists());
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn the_reviewer_gets_only_ordinary_files_of_the_folder() {
        let home = dir("review");
        let repo = home.join("src/x");
        std::fs::create_dir_all(repo.join("sub")).unwrap();
        std::fs::create_dir_all(home.join(".config/app")).unwrap();
        std::fs::write(repo.join("RULES.md"), "").unwrap();
        std::os::unix::fs::symlink("RULES.md", repo.join("AGENTS.md")).unwrap();
        let ok = |folder: &Path, f: &str| reviewable(&home, folder, &folder.join(f));
        for f in ["a.rs", "sub/new/b.md", ".github/x.yml", "environment.nix"] {
            assert!(ok(&repo, f), "{f}");
        }
        for f in [".git/hooks/pre-commit", ".env", "sub/.env.local", "tls.PEM", "id_ed25519", "sub/claude.md", "AGENTS.md", "RULES.md"] {
            assert!(!ok(&repo, f), "{f}");
        }
        assert!(!reviewable(&home, &repo, &home.join("src/other")), "outside");
        assert!(!reviewable(&home, &repo, &home.join("src/xy")), "a longer name is not inside");
        assert!(!ok(&home, "a.rs") && !ok(home.parent().unwrap(), "a.rs"), "home and above");
        assert!(!ok(&home.join(".config/app"), "a.conf"));
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn the_reviewer_sees_all_an_isolated_command_changed_or_nothing() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let home = dir("changes");
        let (repo, up) = (home.join("src/x"), home.join("up"));
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::create_dir_all(up.join("d")).unwrap();
        for (p, t) in [(repo.join("a"), "1\n"), (up.join("a"), "2\n"), (up.join("n"), "new\n"), (up.join("bin"), "\0"), (up.join(".env"), "x")] {
            std::fs::write(p, t).unwrap();
        }
        std::fs::write(up.join("big"), "x".repeat(REVIEW_DIFF)).unwrap();
        std::fs::set_permissions(up.join("a"), std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::set_permissions(repo.join("a"), std::fs::Permissions::from_mode(0o644)).unwrap();
        symlink("a", up.join("l")).unwrap();
        symlink("a", repo.join("was_link")).unwrap();
        std::fs::write(up.join("was_link"), "x").unwrap();
        let see = |l: &[(&str, &str)]| {
            let l: Vec<_> = l.iter().map(|(f, k)| (repo.join(f), up.join(f), *k)).collect();
            review_changes(&home, &repo, l.iter().map(|(p, c, k)| (p.as_path(), c.clone(), *k)))
        };
        let v = see(&[("a", "changed"), ("d", "created"), ("n", "created")]).unwrap();
        assert_eq!((v[0]["diff"].as_str(), v[0]["mode"].as_str()), (Some("-1\n+2"), Some("0644 -> 0755")));
        assert_eq!((v[1]["new_folder"].as_bool(), v[2]["new_file"].as_bool(), v[2]["diff"].as_str()), (Some(true), Some(true), Some("+new")));
        for (f, k) in [("a", "deleted"), ("bin", "created"), (".env", "created"), ("big", "created"), ("l", "created"), ("was_link", "changed"), ("../up/n", "created")] {
            assert!(see(&[("n", "created"), (f, k)]).is_none(), "{f}");
        }
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn linked_settings_are_still_settings() {
        let d = dir("settings");
        let (conf, dots) = (d.join("conf"), d.join("dots"));
        std::fs::create_dir(&conf).unwrap();
        std::fs::create_dir(&dots).unwrap();
        let s = dots.join("settings.json");
        std::fs::write(&s, "{}").unwrap();
        std::fs::write(dots.join("other"), "").unwrap();
        std::os::unix::fs::symlink(&s, conf.join("settings.json")).unwrap();
        assert!(in_settings(&conf, &conf.join("settings.json"), &s));
        assert!(in_settings(&conf, &s, &s), "the target named directly");
        assert!(!in_settings(&conf, &dots.join("other"), &dots.join("other")));
        let whole = d.join("linked");
        std::os::unix::fs::symlink(&dots, &whole).unwrap();
        assert!(in_settings(&whole, &dots.join("other"), &dots.join("other")), "the whole folder is a link");
        std::fs::remove_dir_all(d).unwrap();
    }
}
