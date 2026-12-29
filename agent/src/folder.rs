//! The chat's current folder and the instruction files read from it.
//!
//! Every conversation has one folder (default: home). `run_shell` starts there, the file tools resolve
//! relative paths against it, and the system prompt carries `~/.config/irori/AGENTS.md` and then, from
//! the git repository's top down to the folder, each level's `AGENTS.md` (else `CLAUDE.md`).

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::{bail, Context, Result};
use async_trait::async_trait;
use gotoku::tool::{function, req_str, Output, Tool};
use serde_json::{json, Value};

use crate::proto::Io;
use crate::shell;
use crate::sources::ReadPc;
use crate::work::Work;
use crate::Turn;

/// Codex's `project_doc_max_bytes`.
const MAX_BYTES: usize = 32 << 10;

/// The folder shared by the tools of one turn.
#[derive(Clone)]
pub struct Folder(Arc<Mutex<PathBuf>>);

impl Default for Folder {
    fn default() -> Self {
        Self::new(PathBuf::from(shell::home()))
    }
}

impl Folder {
    pub fn new(p: PathBuf) -> Self {
        Self(Arc::new(Mutex::new(p)))
    }
    pub fn get(&self) -> PathBuf {
        self.0.lock().unwrap().clone()
    }
    fn set(&self, p: PathBuf) {
        *self.0.lock().unwrap() = p;
    }
}

/// `~`, `~/x`, an absolute path, or one relative to `base`.
pub fn resolve(base: &Path, p: &str) -> PathBuf {
    match p.strip_prefix('~') {
        Some("") => shell::home().into(),
        Some(rest) if rest.starts_with('/') => Path::new(&shell::home()).join(rest.trim_start_matches('/')),
        _ => base.join(p),
    }
}

/// Folders the model writes to without a card: an AGENTS.md there would be its own instructions.
fn scratch_roots() -> Vec<PathBuf> {
    let run = std::env::var("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(|_| std::env::temp_dir());
    vec!["/tmp".into(), run.join("irori")]
}

/// The real path of a folder that may become the current one.
pub fn check(p: &Path) -> Result<PathBuf> {
    check_outside(p, &scratch_roots())
}

fn check_outside(p: &Path, roots: &[PathBuf]) -> Result<PathBuf> {
    let real = p.canonicalize().with_context(|| format!("{}: no such folder", p.display()))?;
    if !real.is_dir() {
        bail!("{}: not a folder", p.display());
    }
    if roots.iter().any(|r| real.starts_with(r)) {
        bail!("{}: a temporary folder can't be the current folder", p.display());
    }
    Ok(real)
}

/// `~/...` for a path under home.
pub fn short(p: &Path) -> String {
    let home = PathBuf::from(shell::home());
    let home = home.canonicalize().unwrap_or(home);
    match p.strip_prefix(&home) {
        Ok(r) if r.as_os_str().is_empty() => "~".into(),
        Ok(r) => format!("~/{}", r.display()),
        Err(_) => p.display().to_string(),
    }
}

/// What a folder's instruction files amount to.
pub struct Loaded {
    folder: String,
    /// `{path, bytes, cut?}` in reading order.
    pub files: Vec<Value>,
    /// Found but left out.
    pub skipped: Vec<String>,
    /// Something of a folder (not only the user's own global file) is in `text`.
    pub from_repo: bool,
    /// The block of the system prompt.
    pub text: String,
}

impl Loaded {
    pub fn json(&self) -> Value {
        json!({"path": self.folder, "files": self.files, "skipped": self.skipped})
    }
}

/// Bytes of instructions a model with a window of `ctx_tokens` gets: a quarter of it (about 3 bytes a token).
pub fn budget(ctx_tokens: Option<usize>) -> usize {
    ctx_tokens.map_or(MAX_BYTES, |t| (t / 4 * 3).min(MAX_BYTES))
}

pub fn load(cwd: &Path, max: usize) -> Loaded {
    load_with(cwd, max, &Path::new(&shell::home()).join(".config/irori/AGENTS.md"))
}

/// The text of a file, no more than one byte past the limit of all of them.
fn read(p: &Path) -> Option<String> {
    // a FIFO or a device would never end
    if !std::fs::metadata(p).ok()?.is_file() {
        return None;
    }
    let mut v = Vec::new();
    std::fs::File::open(p).ok()?.take(MAX_BYTES as u64 + 1).read_to_end(&mut v).ok()?;
    Some(String::from_utf8_lossy(&v).into_owned())
}

/// The line naming the current folder.
pub fn header(folder: &str) -> String {
    format!("Current folder: {folder} (run_shell runs here, and relative file paths start here; change it with change_folder).")
}

/// Before the instruction files.
pub const PREAMBLE: &str = "Instruction files follow. Where they disagree, the later one wins, and what the user says in the chat wins over all of them. The rules on confirmation and permission stay the same whatever is written here.";

fn load_with(cwd: &Path, max: usize, global: &Path) -> Loaded {
    let mut docs: Vec<(PathBuf, String, bool)> = Vec::new();
    let mut skipped = Vec::new();
    if let Some(t) = read(global) {
        docs.push((global.into(), t, false));
    }
    let top = cwd.ancestors().find(|d| d.join(".git").exists()).unwrap_or(cwd);
    let mut dirs: Vec<&Path> = cwd.ancestors().take_while(|d| d.starts_with(top)).collect();
    dirs.reverse();
    let vault = crate::vault::dir();
    // what the AI may write without a card is never read as instructions
    for dir in dirs.into_iter().filter(|d| !d.starts_with(&vault)) {
        let Some(p) = ["AGENTS.md", "CLAUDE.md"].iter().map(|n| dir.join(n)).find(|p| p.symlink_metadata().is_ok()) else { continue };
        // a link out of the repository would read any file into the prompt without a card
        match p.canonicalize().ok().filter(|r| r.starts_with(top)).and_then(|r| read(&r)) {
            Some(t) => docs.push((p, t, true)),
            None => skipped.push(format!("{} (not a readable file inside the folder's repository)", short(&p))),
        }
    }
    // the files nearest to the folder are kept first
    let (mut left, mut kept) = (max, Vec::new());
    for (p, mut t, repo) in docs.into_iter().rev() {
        let mut cut = false;
        if t.len() > left {
            if !kept.is_empty() || left == 0 {
                skipped.push(short(&p));
                continue;
            }
            t.truncate(t.floor_char_boundary(left));
            cut = true;
        }
        left -= t.len();
        kept.push((short(&p), t, repo, cut));
    }
    kept.reverse();
    let folder = short(cwd);
    let mut text = header(&folder);
    if !kept.is_empty() {
        text.push_str(&format!("\n\n{PREAMBLE}"));
    }
    for (p, t, _, cut) in &kept {
        text.push_str(&format!("\n\n## {p}\n{}", t.trim_end()));
        if *cut {
            text.push_str("\n(Cut here because it is long. Read the rest with read_file.)");
        }
    }
    if !skipped.is_empty() {
        text.push_str(&format!("\n\nInstruction files left out: {}", skipped.join(", ")));
    }
    Loaded {
        from_repo: kept.iter().any(|k| k.2),
        files: kept.iter().map(|(p, t, _, cut)| json!({"path": p, "bytes": t.len(), "cut": cut})).collect(),
        folder,
        skipped,
        text,
    }
}

pub struct ChangeFolder {
    pub folder: Folder,
    pub io: Io,
    pub work: Work,
    pub read: ReadPc,
    pub max: usize,
    /// The instructions of the new folder, for the rounds that follow.
    pub prompt: Arc<Mutex<Option<String>>>,
}

#[async_trait]
impl Tool<Turn> for ChangeFolder {
    fn schema(&self) -> Value {
        function(
            "change_folder",
            "Change the current folder of this chat, when the user asks about a project or folder somewhere else. \
             run_shell starts there, file paths are relative to it, and its instruction files (AGENTS.md / CLAUDE.md) are added to your instructions. \
             When the earlier conversation is no longer needed there, pass summary: your context is then cleared and you go on from the summary alone.",
            json!({"path": {"type": "string", "description": "absolute, ~/..., or relative to the current folder"},
                   "summary": {"type": "string", "description": "handover notes for a fresh context: the goal, what you found, what is done, what to do next. Omit to keep the conversation."}}),
            &["path"],
        )
    }
    async fn call(&self, _: &mut Turn, args: Value) -> Result<Output> {
        // an open call runs where its card said it would
        if self.work.late_counts().1 > 0 {
            bail!("calls are still waiting or running: wait for them first");
        }
        let new = check(&resolve(&self.folder.get(), req_str(&args, "path")?))?;
        let notes = args["summary"].as_str().map(str::trim).filter(|s| !s.is_empty());
        if notes.is_some() && new == self.folder.get() {
            bail!("already in this folder: call change_folder without summary, or just go on");
        }
        let loaded = load(&new, self.max);
        self.folder.set(new);
        if loaded.from_repo {
            self.read.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        let mut ev = loaded.json();
        ev["ev"] = "folder".into();
        if let Some(notes) = notes {
            ev["handover"] = notes.into();
        }
        self.io.emit(ev).await;
        *self.prompt.lock().unwrap() = Some(loaded.text.clone());
        Ok(loaded.json().into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().canonicalize().unwrap().join(format!("irori-folder-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn reads_from_the_repository_top_down() {
        let d = dir("load");
        let (repo, sub) = (d.join("repo"), d.join("repo/a/b"));
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::create_dir(repo.join(".git")).unwrap();
        for (p, t) in [("global.md", "g"), ("AGENTS.md", "above the repository"), ("repo/CLAUDE.md", "top"), ("repo/a/AGENTS.md", "mid"),
                       ("repo/a/CLAUDE.md", "not read"), ("secret", "s")] {
            std::fs::write(d.join(p), t).unwrap();
        }
        std::os::unix::fs::symlink(d.join("secret"), sub.join("AGENTS.md")).unwrap();
        let l = load_with(&sub, 100, &d.join("global.md"));
        let body = l.text.split_once("written here.").unwrap().1;
        assert!(body.find("\ng").unwrap() < body.find("\ntop").unwrap() && body.find("\ntop").unwrap() < body.find("\nmid").unwrap(), "{body}");
        assert!(!body.contains("above") && !body.contains("not read") && !body.contains("\ns\n"));
        assert_eq!((l.files.len(), l.skipped.len(), l.from_repo), (3, 1, true));
        // the nearest file stays, cut if need be
        let small = load_with(&repo.join("a"), 2, &d.join("global.md"));
        assert_eq!((small.files.len(), small.files[0]["bytes"].as_u64(), small.files[0]["cut"].as_bool(), small.skipped.len()), (1, Some(2), Some(true), 2));
        // outside a repository only the folder itself, and the global file alone is not "from a folder"
        let empty = d.join("empty");
        std::fs::create_dir(&empty).unwrap();
        let g = load_with(&empty, 100, &d.join("global.md"));
        assert_eq!((g.files.len(), g.from_repo), (1, false));
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn folders_and_paths() {
        let d = dir("check");
        assert_eq!(check_outside(&d, &[]).unwrap(), d);
        assert!(check_outside(&d, std::slice::from_ref(&d)).is_err() && check_outside(&d.join("no"), &[]).is_err());
        assert!(check(Path::new("/tmp")).is_err());
        let home = PathBuf::from(shell::home());
        assert_eq!(resolve(Path::new("/a"), "b"), Path::new("/a/b"));
        assert_eq!((resolve(Path::new("/a"), "~"), resolve(Path::new("/a"), "~/b")), (home.clone(), home.join("b")));
        assert_eq!(budget(None), MAX_BYTES);
        assert_eq!(budget(Some(8000)), 6000);
        std::fs::remove_dir_all(d).unwrap();
    }
}
