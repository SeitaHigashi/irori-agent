//! `run_shell`: runs a command line on the user's PC.
//!
//! The model's string never reaches a shell as typed: it is split here into words and the joins
//! `|`, `||`, `&&`, `;` and newlines (plus `>`, `>>`, `<`, `2>`, `2>&1` redirections); `&`, `$( )` and
//! backquotes are refused. Each command is then judged by [`Judge`]:
//!
//! - every program in the allow list (default [`PRESET`]): runs without asking, inside bubblewrap with `/`
//!   read-only, so a program that writes anyway (`awk`'s `system()`) can't; unless the line only has system
//!   readers, plain filters and programs the user added, also with no network, processes or daemon sockets (see [`Judge::must_seal`]);
//! - a write (see [`writes`]) or any other program: the panel asks first. Writes can never be allowed
//!   for good; other programs can ("Don't ask again" adds them to the allow list in Settings).
//!
//! - Since the overlayfs change, anything else that can be isolated (no network program, nothing that
//!   talks to the system) runs first in bubblewrap with `/` read-only, the home folder and the cwd as
//!   overlayfs, no network, its own process list and no daemon sockets; what it wrote is listed on an "Apply" card, and only Apply copies it to the
//!   real files (see [`Overlay`]). Commands that can't be isolated keep the pre-run card.
//!
//! The words are quoted again and run with `sh -c` (in the sandbox or not), so no expansion happens.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use anyhow::{bail, Result};
use async_trait::async_trait;
use gotoku::tool::{function, req_str, Output, Tool};
use serde_json::{json, Value};

use crate::proto::Io;
use crate::Turn;

/// Commands that only read: the default allow list. One word = the program with any arguments; more
/// words = only commands starting with them (see [`allows`]). Same list as `shellPreset` in State.qml.
pub const PRESET: &[&str] = &[
    "ls", "cat", "head", "tail", "wc", "grep", "rg", "find", "pwd", "echo", "date", "whoami", "id", "uname", "uptime", "df",
    "du", "free", "ps", "which", "file", "stat", "sort", "uniq", "cut", "tr", "nproc", "lsblk", "journalctl",
    "systemctl status", "systemctl show", "systemctl cat", "systemctl is-active", "systemctl is-enabled", "systemctl is-failed",
    "systemctl list-units", "systemctl list-unit-files", "systemctl list-timers",
    "loginctl list-sessions", "loginctl show-session", "loginctl session-status",
    "git status", "git log", "git diff", "git show", "git blame",
    "nix path-info", "nix why-depends",
    "hyprctl monitors", "hyprctl clients", "hyprctl workspaces", "hyprctl activewindow", "hyprctl devices", "hyprctl version",
    "nmcli general status", "nmcli device status",
    "bluetoothctl show", "bluetoothctl devices",
    "wpctl status",
    "ip addr show", "ip route show",
];
/// Flags without a value that may stand between a program and its subcommand. Any other flag there could
/// take the next word as its value (`systemctl -t status stop x`), so the command asks.
const PLAIN_FLAGS: &[&str] = &["--user", "--system", "--no-pager", "-j"];
/// Long commands are fine: the model goes on meanwhile, and the row in the panel has a Stop button.
pub const TIMEOUT: Duration = Duration::from_secs(600);
/// Bytes of a stream kept in memory while a command runs.
const KEPT: usize = 64 << 10;
pub const MAX_OUTPUT: usize = 4000;
/// Bytes of `stdin` one command takes.
const STDIN_MAX: usize = 1 << 20;
/// Chars of `stdin` kept where a call is only shown (rows, history, the judge).
const STDIN_SHOWN: usize = 2000;

/// The arguments as they are shown and remembered: a long `stdin` is cut to its size and first chars.
pub fn shown_args(args: &Value) -> Value {
    let mut a = args.clone();
    if let Some(s) = args["stdin"].as_str().filter(|s| s.chars().count() > STDIN_SHOWN) {
        a["stdin"] = format!("{}… ({} KB of input)", s.chars().take(STDIN_SHOWN).collect::<String>(), s.len().div_ceil(1024)).into();
    }
    a
}

/// The call's `stdin`, if it has one that a command can take.
fn input(args: &Value) -> Result<Option<&str>> {
    match &args["stdin"] {
        Value::Null => Ok(None),
        Value::String(s) if s.len() <= STDIN_MAX => Ok(Some(s)),
        Value::String(_) => bail!("stdin is over {} MB", STDIN_MAX >> 20),
        _ => bail!("stdin must be text (use JSON.stringify for an object)"),
    }
}

/// Programs that change files or the system whatever their arguments.
const WRITERS: &[&str] = &[
    "rm", "rmdir", "mv", "cp", "dd", "tee", "touch", "mkdir", "chmod", "chown", "chgrp", "ln", "truncate", "install", "rsync",
    "shred", "unlink", "sudo", "doas", "su", "pkexec", "run0", "mount", "umount", "kill", "pkill", "killall", "reboot",
    "shutdown", "poweroff", "patch", "mkfs", "fdisk", "parted", "wipefs", "nixos-rebuild", "home-manager", "crontab",
    // run other commands, so what they do can't be judged here
    "sh", "bash", "zsh", "fish", "dash", "env", "xargs", "nohup", "nice", "exec", "eval", "python", "python3",
    "perl", "ruby", "node", "lua",
];

#[derive(Debug, PartialEq, Clone)]
enum Tok {
    Word(String),
    /// `|`, `||`, `&&`, `;` (a newline reads as `;`)
    Join(&'static str),
    /// `>`, `>>`, `<`, `2>`, `2>>`, `2>&1`
    Redir(&'static str),
}

/// One command: its words and redirections.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Cmd {
    pub words: Vec<String>,
    /// (operator, target); `2>&1` has an empty target.
    pub redirs: Vec<(&'static str, String)>,
}

/// A parsed command line: commands with the joins between them.
#[derive(Debug, Default, PartialEq)]
pub struct Line {
    pub cmds: Vec<Cmd>,
    pub joins: Vec<&'static str>,
}

fn lex(s: &str) -> Result<Vec<Tok>> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut word = false; // `cur` holds a word (maybe empty, from "")
    let mut it = s.chars().peekable();
    macro_rules! flush {
        () => {
            if word {
                out.push(Tok::Word(std::mem::take(&mut cur)));
                word = false;
            }
        };
    }
    while let Some(c) = it.next() {
        match c {
            ' ' | '\t' => flush!(),
            '\'' => {
                word = true;
                loop {
                    match it.next() {
                        Some('\'') => break,
                        Some(c) => cur.push(c),
                        None => bail!("unclosed '"),
                    }
                }
            }
            '"' => {
                word = true;
                loop {
                    match it.next() {
                        Some('"') => break,
                        Some('\\') => match it.next() {
                            Some(c @ ('"' | '\\' | '$' | '`')) => cur.push(c),
                            Some(c) => {
                                cur.push('\\');
                                cur.push(c)
                            }
                            None => bail!("unclosed \""),
                        },
                        Some('`') => bail!("command substitution (`) is not supported"),
                        Some('$') if it.peek() == Some(&'(') => bail!("command substitution $( ) is not supported: run the inner command first and use its output in the next one"),
                        Some(c) => cur.push(c),
                        None => bail!("unclosed \""),
                    }
                }
            }
            '\\' => {
                word = true;
                match it.next() {
                    Some('\n') | None => bail!("a line ending in \\ is not supported"),
                    Some(c) => cur.push(c),
                }
            }
            '|' => {
                flush!();
                out.push(Tok::Join(if it.peek() == Some(&'|') { it.next(); "||" } else { "|" }));
            }
            '&' => {
                if it.peek() == Some(&'&') {
                    it.next();
                    flush!();
                    out.push(Tok::Join("&&"));
                } else {
                    bail!("& (background) is not supported: only |, ||, && and ; join commands");
                }
            }
            '>' => {
                // `2>` when the word so far is exactly an unquoted 2
                let fd2 = word && cur == "2";
                if fd2 {
                    cur.clear();
                    word = false;
                } else {
                    flush!();
                }
                let app = it.peek() == Some(&'>');
                if app {
                    it.next();
                }
                if fd2 && !app && it.peek() == Some(&'&') {
                    it.next();
                    if it.next() != Some('1') {
                        bail!("only 2>&1 is supported");
                    }
                    out.push(Tok::Redir("2>&1"));
                } else {
                    out.push(Tok::Redir(match (fd2, app) {
                        (false, false) => ">",
                        (false, true) => ">>",
                        (true, false) => "2>",
                        (true, true) => "2>>",
                    }));
                }
            }
            '<' => {
                flush!();
                out.push(Tok::Redir("<"));
            }
            ';' => {
                flush!();
                out.push(Tok::Join(";"));
            }
            // a new line ends a command, unless the one before already ended (`a |`, a blank line)
            '\n' => {
                flush!();
                if !matches!(out.last(), None | Some(Tok::Join(_))) {
                    out.push(Tok::Join(";"));
                }
            }
            '\r' => bail!("{c:?} is not supported"),
            '`' => bail!("command substitution (`) is not supported"),
            // `~` or `~/…` at the start of an unquoted word, as sh would; words are quoted again in render()
            '~' if !word && matches!(it.peek(), None | Some(' ' | '\t' | '\n' | '/' | '|' | '&' | ';' | '<' | '>')) => {
                word = true;
                cur.push_str(&home());
            }
            '$' if it.peek() == Some(&'(') => bail!("command substitution $( ) is not supported: run the inner command first and use its output in the next one"),
            '(' | ')' => bail!("subshells ( ) are not supported"),
            c => {
                word = true;
                cur.push(c)
            }
        }
    }
    if word {
        out.push(Tok::Word(cur));
    }
    Ok(out)
}

pub fn parse(s: &str) -> Result<Line> {
    let toks = lex(s)?;
    let mut line = Line::default();
    let mut cmd = Cmd::default();
    let mut it = toks.into_iter();
    while let Some(t) = it.next() {
        match t {
            Tok::Word(w) => cmd.words.push(w),
            Tok::Redir("2>&1") => cmd.redirs.push(("2>&1", String::new())),
            Tok::Redir(op) => match it.next() {
                Some(Tok::Word(w)) => cmd.redirs.push((op, w)),
                _ => bail!("{op} needs a file name"),
            },
            Tok::Join(j) => {
                if cmd.words.is_empty() {
                    bail!("empty command before {j}");
                }
                line.cmds.push(std::mem::take(&mut cmd));
                line.joins.push(j);
            }
        }
    }
    // `ls;` and a trailing newline end the last command, nothing follows
    if cmd == Cmd::default() && line.joins.last() == Some(&";") {
        line.joins.pop();
        return Ok(line);
    }
    if cmd.words.is_empty() {
        bail!(if line.cmds.is_empty() { "empty command".to_string() } else { "empty command at the end".to_string() });
    }
    line.cmds.push(cmd);
    Ok(line)
}

/// The program's name without its directory (`/usr/bin/rm` -> `rm`).
pub fn program(c: &Cmd) -> &str {
    let w = c.words.first().map(String::as_str).unwrap_or_default();
    w.rsplit('/').next().unwrap_or(w)
}

/// The command a `timeout` runs, which is what is judged; None for any other program or a form not read here.
fn timed(c: &Cmd) -> Option<Cmd> {
    if program(c) != "timeout" || !installed(c) {
        return None;
    }
    let mut rest = c.words.iter().skip(1);
    while let Some(a) = rest.next() {
        match a.as_str() {
            "-s" | "-k" | "--signal" | "--kill-after" => drop(rest.next()),
            "-v" | "--verbose" | "--foreground" | "--preserve-status" => {}
            o if o.starts_with("--signal=") || o.starts_with("--kill-after=") => {}
            o if o.starts_with(|c: char| c.is_ascii_digit()) => {
                let words: Vec<String> = rest.cloned().collect();
                return (!words.is_empty()).then(|| Cmd { words, redirs: c.redirs.clone() });
            }
            _ => break,
        }
    }
    None
}

/// Why this command writes, if it does.
pub fn writes(c: &Cmd) -> Option<String> {
    if let Some((op, f)) = c.redirs.iter().find(|(op, f)| *op != "<" && *op != "2>&1" && f != "/dev/null") {
        return Some(format!("{op} {f}"));
    }
    let p = program(c);
    let args = &c.words[1..];
    let has = |names: &[&str]| args.iter().any(|a| names.iter().any(|n| a == n || a.starts_with(&format!("{n}="))));
    if WRITERS.contains(&p) || p.starts_with("mkfs.") || p.starts_with("python") {
        return Some(p.to_string());
    }
    if p == "timeout" {
        return match timed(c) {
            Some(inner) => writes(&inner),
            None => Some(p.to_string()),
        };
    }
    let mut subs = args.iter().filter(|a| !a.starts_with('-')).map(String::as_str);
    let sub = subs.next().unwrap_or_default();
    let w = match p {
        "sed" | "perl" => args.iter().any(|a| a == "-i" || a.starts_with("-i") || a == "--in-place" || a.starts_with("--in-place=")),
        "find" => has(&["-delete", "-exec", "-execdir", "-ok", "-okdir", "-fprint", "-fprint0", "-fprintf", "-fls"]),
        // --compress-program (also abbreviated) and rg --pre run another program
        "sort" => args.iter().any(|a| a == "-o" || (a.starts_with("-o") && !a.starts_with("--")) || a.starts_with("--output") || a.starts_with("--co")),
        "rg" => has(&["--pre", "--hostname-bin"]),
        "curl" | "wget" => p == "wget" || has(&["-o", "-O", "--output", "--remote-name", "-T", "--upload-file", "-d", "--data", "-X", "-F"]),
        "git" => !matches!(sub, "status" | "log" | "show" | "diff" | "branch" | "remote" | "rev-parse" | "ls-files" | "blame" | "grep" | "describe" | "tag" | "config" | "shortlog"),
        "systemctl" | "loginctl" | "journalctl" => {
            p != "journalctl" && !matches!(sub, "status" | "show" | "cat" | "is-active" | "is-enabled" | "is-failed" | "list-units" | "list-unit-files" | "list-timers" | "list-sessions" | "list-users" | "show-session" | "session-status" | "")
                || has(&["--vacuum-size", "--vacuum-time", "--vacuum-files", "--rotate", "--flush"])
        }
        "nix" => !(args == ["--version"] || matches!((sub, subs.next()), ("profile", Some("list")) | ("config", Some("show")))) && !matches!(sub, "eval" | "search" | "show-config" | "path-info" | "why-depends" | "log" | "flake" | "derivation") || has(&["update", "lock"]),
        "hyprctl" => matches!(sub, "dispatch" | "keyword" | "eval" | "reload" | "kill" | "setcursor" | "output" | "plugin" | "notify" | "dismissnotify" | "switchxkblayout" | "seterror" | "setprop"),
        "awk" | "gawk" => args.iter().any(|a| a.contains("system(") || a.contains("| getline") || a.contains("print >") || a.contains("printf >") || a == "-i" || a == "inplace"),
        _ => false,
    };
    w.then(|| format!("{p} {sub}").trim().to_string())
}

/// The words after the program, past any [`PLAIN_FLAGS`].
fn rest(c: &Cmd) -> &[String] {
    let args = c.words.get(1..).unwrap_or_default();
    let n = args.iter().take_while(|a| PLAIN_FLAGS.contains(&a.as_str())).count();
    &args[n..]
}

/// True when the command names a program from PATH or a system folder, not a file anyone (the model too,
/// in its scratch /tmp) could have written and named like an allowed one.
fn installed(c: &Cmd) -> bool {
    let w = c.words.first().map(String::as_str).unwrap_or_default();
    !w.contains('/') || (!w.contains("..") && ["/usr/", "/bin/", "/sbin/", "/run/current-system/", "/nix/store/"].iter().any(|p| w.starts_with(p)))
}

/// True when the allow list entry covers the command.
pub fn allows(entry: &str, c: &Cmd) -> bool {
    if program(c) == "timeout" {
        return timed(c).is_some_and(|inner| allows(entry, &inner));
    }
    // curl can send what the AI has read anywhere: it always asks, whatever the list says
    if program(c) == "curl" {
        return false;
    }
    let mut words = entry.split_whitespace();
    if words.next() != Some(program(c)) || !installed(c) {
        return false;
    }
    let mut args = rest(c).iter();
    let mut words = words.peekable();
    words.peek().is_none() || words.all(|w| args.next().is_some_and(|a| a == w))
}

/// What "Always allow" would add for this command: the program, or for programs whose subcommands differ
/// in safety the program with its subcommand(s). None when the command has no such form.
fn remember(c: &Cmd) -> Option<String> {
    if program(c) == "timeout" {
        return timed(c).and_then(|inner| remember(&inner));
    }
    if !installed(c) || program(c) == "curl" {
        return None;
    }
    let p = program(c);
    let n = match p {
        "systemctl" | "loginctl" | "git" | "nix" | "hyprctl" | "bluetoothctl" | "wpctl" => 1,
        "nmcli" | "ip" => 2,
        _ => return Some(p.to_string()),
    };
    let sub = rest(c).get(..n)?;
    sub.iter().all(|w| !w.starts_with('-')).then(|| format!("{p} {}", sub.join(" ")))
}

/// Filters a plain curl may be piped into: they read their input and print.
const FILTERS: &[&str] = &["jq", "head", "tail", "grep", "wc", "sort", "uniq", "cut", "tr", "cat"];

/// One part of a line of plain fetches.
#[derive(Debug, PartialEq)]
pub enum Part {
    /// The page at the address, piped into these filters.
    Page(String, Option<Line>),
    /// An `echo` between pages.
    Echo(String),
}

/// The line as pages to read, when that is all it does: `curl URL` (-s -S -f -L -m -A only), maybe piped
/// into [`FILTERS`], and `echo`, joined by `;` or newlines. irori fetches those itself, so they are judged
/// as links and nothing in them reaches the network. Addresses on this PC or the LAN are left to curl's card.
pub fn fetches(line: &Line) -> Option<Vec<Part>> {
    let quiet = |c: &Cmd| c.redirs.iter().all(|(op, f)| *op == "2>&1" || (op.starts_with("2>") && f == "/dev/null"));
    let mut out = Vec::new();
    let mut at = 0;
    while at < line.cmds.len() {
        let mut end = at;
        while end < line.joins.len() && line.joins[end] == "|" {
            end += 1;
        }
        if end < line.joins.len() && line.joins[end] != ";" {
            return None;
        }
        let (c, filters) = (&line.cmds[at], &line.cmds[at + 1..=end]);
        if !quiet(c) || !installed(c) {
            return None;
        }
        match program(c) {
            "echo" if filters.is_empty() => out.push(Part::Echo(c.words[1..].join(" "))),
            "curl" => {
                if !filters.iter().all(|f| FILTERS.contains(&program(f)) && installed(f) && writes(f).is_none() && f.redirs.iter().all(|r| r.0 != "<")) {
                    return None;
                }
                let rest = (!filters.is_empty()).then(|| Line { cmds: filters.to_vec(), joins: line.joins[at + 1..end].to_vec() });
                out.push(Part::Page(curl_url(&c.words[1..])?, rest));
            }
            _ => return None,
        }
        at = end + 1;
    }
    out.iter().any(|p| matches!(p, Part::Page(..))).then_some(out)
}

/// The one public address of a curl that only reads it.
fn curl_url(args: &[String]) -> Option<String> {
    let mut url = None;
    let mut args = args.iter();
    while let Some(a) = args.next() {
        if let Some(flags) = a.strip_prefix('-') {
            if flags.is_empty() || flags.starts_with('-') {
                return None;
            }
            for (i, f) in flags.char_indices() {
                match f {
                    's' | 'S' | 'f' | 'L' => {}
                    // the value is the rest of the word, or the next one
                    'm' | 'A' => {
                        if flags.len() == i + 1 {
                            args.next()?;
                        }
                        break;
                    }
                    _ => return None,
                }
            }
        } else if url.replace(a).is_some() {
            return None;
        }
    }
    let u = reqwest::Url::parse(url?).ok()?;
    let host = u.host_str()?;
    let public = matches!(u.scheme(), "http" | "https") && u.domain().is_some() && host.contains('.')
        && ![".local", ".lan", ".internal", ".ts.net", ".localhost", ".home.arpa"].iter().any(|s| host.ends_with(s));
    // curl expands {a,b} and [1-3] in an address
    (public && !url?.contains(['{', '['])).then(|| u.to_string())
}

/// The addresses of a run_shell call that only reads pages; empty for any other.
pub fn link_urls(args: &Value) -> Vec<String> {
    let line = args["command"].as_str().filter(|_| args["stdin"].is_null()).and_then(|c| parse(c).ok());
    line.and_then(|l| fetches(&l)).into_iter().flatten().filter_map(|p| match p { Part::Page(u, _) => Some(u), Part::Echo(_) => None }).collect()
}

/// What happens to a command line.
#[derive(Debug, PartialEq)]
pub enum Verdict {
    /// Every command is in the allow list: run in the read-only sandbox without asking.
    Auto,
    /// Ask the panel. `remember`: the entries "Always allow" would add (empty when a part writes).
    Ask { writes: Vec<String>, remember: Vec<String> },
}

fn preset() -> Vec<String> {
    PRESET.iter().map(|s| s.to_string()).collect()
}

/// The allow list. Clones share it: "Always allow" on a card adds to it while the turn runs.
#[derive(Clone)]
pub struct Judge {
    allow: Arc<Mutex<Vec<String>>>,
}

impl Judge {
    pub fn new(allow: Option<Vec<String>>) -> Self {
        Self { allow: Arc::new(Mutex::new(allow.unwrap_or_else(preset))) }
    }
    /// Takes the settings' list (None: the preset).
    pub fn set(&self, allow: Option<Vec<String>>) {
        *self.allow.lock().unwrap() = allow.unwrap_or_else(preset);
    }
    pub fn add(&self, entries: impl IntoIterator<Item = String>) {
        self.allow.lock().unwrap().extend(entries);
    }
    fn list(&self) -> Vec<String> {
        self.allow.lock().unwrap().clone()
    }
    /// True when the line must be cut off from the daemons, the network and other processes: unless every
    /// command only asks the system or filters text, or is one the user added to the list. git stays sealed
    /// (it runs what the repository's config names).
    fn must_seal(&self, line: &Line) -> bool {
        let allow = self.list();
        !line.cmds.iter().all(|c| {
            let c = &timed(c).unwrap_or_else(|| c.clone());
            let p = program(c);
            let asks_only = OPEN.contains(&p) && (p != "nix" || c.words[1..].iter().all(|a| !a.starts_with('-') || NIX_FLAGS.contains(&a.as_str())));
            asks_only || (p != "git" && allow.iter().any(|e| !PRESET.contains(&e.as_str()) && allows(e, c)))
        })
    }
    /// Whether this one command would ask (for tools that stand in for a command).
    pub fn asks(&self, words: &[&str]) -> bool {
        let cmd = Cmd { words: words.iter().map(|w| w.to_string()).collect(), redirs: vec![] };
        self.judge(&Line { cmds: vec![cmd], joins: vec![] }) != Verdict::Auto
    }
    pub fn judge(&self, line: &Line) -> Verdict {
        let writes: Vec<String> = line.cmds.iter().filter_map(writes).collect();
        let allow = self.list();
        let others: Vec<&Cmd> = line.cmds.iter().filter(|c| !allow.iter().any(|e| allows(e, c))).collect();
        if writes.is_empty() && others.is_empty() {
            return Verdict::Auto;
        }
        // offered only when the entries would make the whole line run alone
        let mut add: Vec<String> = if writes.is_empty() { others.iter().map(|c| remember(c)).collect::<Option<_>>().unwrap_or_default() } else { Vec::new() };
        add.dedup();
        Verdict::Ask { remember: add, writes }
    }
}

fn quote(w: &str) -> String {
    if !w.is_empty() && w.chars().all(|c| c.is_ascii_alphanumeric() || "-_./=:,+@%".contains(c)) {
        w.to_string()
    } else {
        format!("'{}'", w.replace('\'', r"'\''"))
    }
}

/// The line again, every word quoted: safe to hand to `sh -c`.
pub fn render(line: &Line) -> String {
    let mut s = String::new();
    for (i, c) in line.cmds.iter().enumerate() {
        if i > 0 {
            s.push_str(&format!(" {} ", line.joins[i - 1]));
        }
        s.push_str(&c.words.iter().map(|w| quote(w)).collect::<Vec<_>>().join(" "));
        for (op, f) in &c.redirs {
            s.push_str(&format!(" {op}"));
            if !f.is_empty() {
                s.push(' ');
                s.push_str(&quote(f));
            }
        }
    }
    s
}

/// bubblewrap: the build can point at it (`IRORI_AGENT_BWRAP`), else it is looked up in PATH.
pub fn bwrap() -> &'static str {
    option_env!("IRORI_AGENT_BWRAP").unwrap_or("bwrap")
}

pub fn home() -> String {
    std::env::var("HOME").unwrap_or_else(|_| "/".into())
}

/// Programs whose answer comes from the system itself (daemon sockets in /run, the process list, the network
/// interfaces), and filters that can't start another program. A line made only of these keeps them visible in
/// the read-only sandbox; any other program (git runs what the repository's config names, one the user allowed
/// may run anything) runs sealed, see [`sealed`]. rg's flags that start a program ask first (see [`writes`]).
const OPEN: &[&str] = &[
    "ls", "cat", "head", "tail", "wc", "grep", "rg", "find", "pwd", "echo", "date", "whoami", "id", "uname", "uptime", "df", "du",
    "free", "ps", "which", "file", "stat", "sort", "uniq", "cut", "tr", "nproc", "lsblk", "journalctl", "systemctl", "loginctl",
    "hyprctl", "nmcli", "bluetoothctl", "wpctl", "ip", "nix",
];
/// nix flags that can't make it start a program (`--store`, `--option` and the like can).
const NIX_FLAGS: &[&str] = &["-S", "-s", "-r", "-h", "--size", "--closure-size", "--recursive", "--human-readable", "--all", "--json"];

/// Runs a rendered line; `sandbox` = read-only `/`, with `/tmp` = the conversation's scratch folder (read-only) if there is one, else an empty tmpfs.
pub async fn exec(script: &str, cwd: &str, sandbox: Option<&Judge>, scratch: Option<&Path>, stdin: Option<&str>) -> Result<Value> {
    let cmd = if let Some(judge) = sandbox {
        let mut c = tokio::process::Command::new(bwrap());
        c.args(["--ro-bind", "/", "/", "--dev", "/dev", "--proc", "/proc"]);
        match scratch.filter(|d| d.is_dir()) {
            Some(d) => c.arg("--ro-bind").arg(d).arg("/tmp"),
            None => c.args(["--tmpfs", "/tmp"]),
        };
        c.args(nix_cache());
        // a script the parser can't read back is sealed too
        if parse(script).map_or(true, |l| judge.must_seal(&l)) {
            c.args(sealed());
        }
        c.args(["--die-with-parent", "--chdir", cwd, "--", "sh", "-c", script]);
        // an allowed `git status` must not run a hook the repository's config names
        c.envs([("GIT_OPTIONAL_LOCKS", "0"), ("GIT_CONFIG_COUNT", "1"), ("GIT_CONFIG_KEY_0", "core.fsmonitor"), ("GIT_CONFIG_VALUE_0", "false")]);
        c
    } else {
        let mut c = tokio::process::Command::new("sh");
        c.args(["-c", script]).current_dir(cwd);
        c
    };
    finish(cmd, sandbox.is_some(), stdin).await
}

/// Kills a command and everything it started, unless it ended by itself.
struct Group(Option<i32>);

impl Drop for Group {
    fn drop(&mut self) {
        extern "C" {
            fn kill(pid: i32, sig: i32) -> i32;
        }
        if let Some(pid) = self.0 {
            // SAFETY: plain syscall; the group is the child's own (process_group(0) below)
            unsafe { kill(-pid, 9) };
        }
    }
}

/// Reads to the end but keeps only the first [`KEPT`] bytes.
async fn drain(mut r: impl tokio::io::AsyncRead + Unpin) -> std::io::Result<(Vec<u8>, bool)> {
    use tokio::io::AsyncReadExt;
    let (mut kept, mut buf, mut more) = (Vec::new(), vec![0u8; 8192], false);
    loop {
        let n = r.read(&mut buf).await?;
        if n == 0 {
            return Ok((kept, more));
        }
        let take = n.min(KEPT - kept.len());
        kept.extend_from_slice(&buf[..take]);
        more |= take < n;
    }
}

/// Runs `cmd` with the shared limits and shapes its output.
async fn finish(mut cmd: tokio::process::Command, sandbox: bool, stdin: Option<&str>) -> Result<Value> {
    use std::process::Stdio;
    use tokio::io::AsyncWriteExt;
    cmd.stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::null() }).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true).process_group(0);
    let mut child = match cmd.spawn() {
        Err(e) if sandbox && e.kind() == std::io::ErrorKind::NotFound => bail!("bubblewrap (bwrap) is not installed, so the sandbox can't run"),
        r => r?,
    };
    let mut group = Group(child.id().map(|p| p as i32));
    let (o, e) = (child.stdout.take().expect("piped"), child.stderr.take().expect("piped"));
    let pipe = child.stdin.take();
    // written beside the reads, so neither side waits on a full pipe; a command that stops reading early is fine
    let feed = async {
        if let (Some(mut w), Some(s)) = (pipe, stdin) {
            let _ = w.write_all(s.as_bytes()).await;
        }
        Ok::<_, std::io::Error>(())
    };
    let Ok(r) = tokio::time::timeout(TIMEOUT, async { tokio::try_join!(drain(o), drain(e), child.wait(), feed) }).await else {
        bail!("timed out after {} min", TIMEOUT.as_secs() / 60);
    };
    let (o, e, status, ()) = r?;
    group.0 = None;
    let show = |(b, more): (Vec<u8>, bool), max: usize| {
        let mut s = clip(&String::from_utf8_lossy(&b), max);
        if more {
            s.push_str(&format!("\n(it wrote more than {} KB; the rest was dropped)", KEPT >> 10));
        }
        s
    };
    Ok(json!({"exit": status.code(), "stdout": show(o, MAX_OUTPUT), "stderr": show(e, MAX_OUTPUT / 4)}))
}

/// Whether every program of the command is on the allow list, so it runs read-only without asking.
pub fn reads(judge: &Judge, args: &Value) -> bool {
    args["command"].as_str().and_then(|c| parse(c).ok()).is_some_and(|l| judge.judge(&l) == Verdict::Auto)
}

/// Programs that need the network: they can't run in the isolation (no network there).
const NET: &[&str] = &[
    "curl", "wget", "git", "ssh", "scp", "sftp", "rsync", "nix", "nix-shell", "nix-build", "npm", "npx", "pnpm", "yarn", "pip", "pip3",
    "cargo", "go", "docker", "podman", "ping", "nc", "ncat", "telnet", "ftp", "apt", "apt-get", "dig", "nslookup", "host",
];
/// Programs whose effect is outside files (the system, the session, other processes): isolation can't hold them.
const SYSTEM: &[&str] = &[
    "sudo", "doas", "su", "pkexec", "run0", "mount", "umount", "kill", "pkill", "killall", "reboot", "shutdown", "poweroff", "mkfs",
    "fdisk", "parted", "wipefs", "nixos-rebuild", "home-manager", "crontab", "systemctl", "loginctl", "hyprctl", "qs", "wl-copy",
    "notify-send", "dbus-send", "busctl", "gdbus", "wpctl", "brightnessctl", "nmcli", "bluetoothctl",
    // talk to a daemon over a socket the isolation hides
    "systemd-run", "pactl", "playerctl", "awww", "swww", "xdg-open", "gio", "gsettings", "dconf", "secret-tool", "makoctl",
];

/// Cuts the isolation off from everything that isn't a file: the network, other processes, and the daemons'
/// sockets in /run (systemd, D-Bus, Hyprland, docker) and nix. A read-only bind alone lets a command connect to them.
fn sealed() -> Vec<String> {
    let mut a = vec!["--unshare-net", "--unshare-pid", "--unshare-ipc", "--tmpfs", "/run"];
    // what /run holds that commands read: NixOS's programs and drivers, removable drives
    for p in ["/run/current-system", "/run/opengl-driver", "/run/media"] {
        a.extend(["--ro-bind-try", p, p]);
    }
    if Path::new("/nix/var/nix/daemon-socket").is_dir() {
        a.extend(["--tmpfs", "/nix/var/nix/daemon-socket"]);
    }
    a.into_iter().map(String::from).collect()
}

/// nix writes its cache even to evaluate: over `~/.cache/nix`, what it writes is thrown away.
fn nix_cache() -> Vec<String> {
    let dir = format!("{}/.cache/nix", home());
    match overlay_available() && Path::new(&dir).is_dir() {
        true => ["--overlay-src", &dir, "--tmp-overlay", &dir].map(String::from).to_vec(),
        false => Vec::new(),
    }
}

/// True when every program of the line can run in the isolation.
pub fn isolatable(line: &Line) -> bool {
    line.cmds.iter().all(|c| {
        let c = &timed(c).unwrap_or_else(|| c.clone());
        let p = program(c);
        // a git that only reads (see `writes`) needs no network
        (!NET.contains(&p) || (p == "git" && writes(c).is_none())) && !SYSTEM.contains(&p) && !p.starts_with("mkfs.")
    })
}

/// bubblewrap 0.11+ with unprivileged overlayfs: tried once per process.
pub fn overlay_available() -> bool {
    static OK: OnceLock<bool> = OnceLock::new();
    *OK.get_or_init(|| {
        std::process::Command::new(bwrap())
            .args(["--ro-bind", "/", "/", "--proc", "/proc", "--overlay-src", "/etc", "--tmp-overlay", "/etc"])
            .args(sealed())
            .args(["--", "sh", "-c", ":"])
            .stdin(std::process::Stdio::null())
            .output()
            .is_ok_and(|o| o.status.success())
    })
}

/// Whether bubblewrap starts at all (writes to the artifact vault need no overlayfs).
pub fn bwrap_works() -> bool {
    static OK: OnceLock<bool> = OnceLock::new();
    *OK.get_or_init(|| {
        std::process::Command::new(bwrap())
            .args(["--ro-bind", "/", "/", "--proc", "/proc"])
            .args(sealed())
            .args(["--", "sh", "-c", ":"])
            .stdin(std::process::Stdio::null())
            .output()
            .is_ok_and(|o| o.status.success())
    })
}

/// The conversation's /tmp inside the isolation: a folder in memory ($XDG_RUNTIME_DIR), kept between commands, with a size limit.
/// Runs `script` with `$1` = `path`, everything read-only but what `bind` puts at `at`.
async fn run_bound(bind: &str, dir: &Path, at: &Path, script: &str, path: &Path, stdin: &[u8]) -> Result<std::process::Output> {
    use tokio::io::AsyncWriteExt;
    let mut c = tokio::process::Command::new(bwrap());
    c.args(["--ro-bind", "/", "/", "--dev", "/dev", "--proc", "/proc", "--die-with-parent"]).args(sealed());
    c.arg(bind).arg(dir).arg(at).args(["--", "sh", "-c", script, "sh"]).arg(path);
    c.stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).kill_on_drop(true);
    let mut child = c.spawn()?;
    let mut pipe = child.stdin.take().expect("stdin is piped");
    // the script may fail before it reads its input: its exit code tells, not the broken pipe
    let feed = async move { drop(pipe.write_all(stdin).await) };
    let (_, out) = tokio::time::timeout(TIMEOUT, async { tokio::join!(feed, child.wait_with_output()) }).await.map_err(|_| anyhow::anyhow!("timed out after {} s", TIMEOUT.as_secs()))?;
    Ok(out?)
}

/// Writes a file under `at` (where `dir` is mounted), and nowhere else, whatever links are on the way.
pub async fn write_in(dir: &Path, at: &Path, path: &Path, bytes: &[u8]) -> Result<()> {
    let out = run_bound("--bind", dir, at, "mkdir -p -- \"${1%/*}\" && cat > \"$1\"", path, bytes).await?;
    if !out.status.success() {
        bail!("{}: {}", path.display(), String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(())
}

#[derive(Clone)]
pub struct Scratch {
    pub dir: PathBuf,
    /// Bytes: the folder may not be this full when a command starts, and an Apply may not be bigger.
    pub limit: u64,
}

impl Scratch {
    pub fn new(conversation: &str, mb: u64) -> Self {
        let name: String = conversation.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect();
        Self { dir: runtime_dir().join("irori").join("scratch").join(name), limit: mb.clamp(16, 4096) << 20 }
    }
    pub fn used(&self) -> u64 {
        dir_size(&self.dir)
    }
    /// Makes the folder, unless it would be over its limit with `more` bytes.
    fn ready(&self, more: u64) -> Result<()> {
        let used = self.used();
        if used + more > self.limit {
            bail!("the scratch folder (/tmp) is full: {} MB of {} MB. The user can clear it in Settings > Safety or start a new conversation", used >> 20, self.limit >> 20);
        }
        Ok(std::fs::create_dir_all(&self.dir)?)
    }
    /// The bytes of a file as the isolation sees it (`path` is under /tmp), None when it isn't there.
    pub async fn read(&self, path: &Path, max: u64) -> Result<Option<Vec<u8>>> {
        self.ready(0)?;
        let out = run_bound("--ro-bind", &self.dir, Path::new("/tmp"), &format!("[ -e \"$1\" ] || exit 9; [ -f \"$1\" ] || {{ echo not a file >&2; exit 1; }}; exec head -c {max} -- \"$1\""), path, b"").await?;
        match out.status.code() {
            Some(0) => Ok(Some(out.stdout)),
            Some(9) => Ok(None),
            _ => bail!("{}: {}", path.display(), String::from_utf8_lossy(&out.stderr).trim()),
        }
    }
    /// Writes a file under /tmp, and nowhere else: everything outside the folder is read-only in here.
    pub async fn write(&self, path: &Path, bytes: &[u8]) -> Result<()> {
        self.ready(bytes.len() as u64)?;
        write_in(&self.dir, Path::new("/tmp"), path, bytes).await
    }
    /// What the panel shows: `{used, limit}` in bytes.
    pub fn event(&self) -> Value {
        json!({"ev": "scratch", "used": self.used(), "limit": self.limit})
    }
}

fn runtime_dir() -> PathBuf {
    std::env::var("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(|_| std::env::temp_dir())
}

/// Bytes of the files under `dir` (links not followed); 0 when it isn't there.
fn dir_size(dir: &Path) -> u64 {
    let Ok(rd) = std::fs::read_dir(dir) else { return 0 };
    rd.flatten()
        .map(|e| match e.metadata() {
            Ok(m) if m.is_dir() => dir_size(&e.path()),
            Ok(m) => m.len(),
            Err(_) => 0,
        })
        .sum()
}

/// One isolated run: upper layers for the home folder (and the cwd outside it), deleted on drop.
pub struct Overlay {
    dir: PathBuf,
    roots: Vec<PathBuf>,
    scratch: Option<Scratch>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Change {
    /// "created", "changed" or "deleted"
    pub kind: &'static str,
    pub path: PathBuf,
    pub size: u64,
    root: usize,
    rel: PathBuf,
    /// Files in a folder to be deleted, for the card.
    pub files: Option<u64>,
    /// [`state`] of the real path when the change was listed; Apply skips a path that moved on since.
    base: Option<u64>,
}

/// A fingerprint of what is at `p` (None: nothing) and how many non-folders it holds. `deep` covers
/// everything inside a folder, so a delete only goes ahead on exactly what the card showed.
pub fn state(p: &Path, deep: bool) -> Option<(u64, u64)> {
    fn add(p: &Path, m: &std::fs::Metadata, deep: bool, h: &mut DefaultHasher) -> u64 {
        (m.mtime(), m.mtime_nsec(), m.ctime(), m.ctime_nsec(), m.size(), m.mode()).hash(h);
        if !m.is_dir() {
            return 1;
        }
        let mut names: Vec<PathBuf> = if deep { std::fs::read_dir(p).into_iter().flatten().flatten().map(|e| e.path()).collect() } else { Vec::new() };
        names.sort();
        names
            .iter()
            .filter_map(|c| {
                c.file_name().hash(h);
                std::fs::symlink_metadata(c).ok().map(|m| add(c, &m, deep, h))
            })
            .sum()
    }
    let m = std::fs::symlink_metadata(p).ok()?;
    let mut h = DefaultHasher::new();
    let files = add(p, &m, deep, &mut h);
    Some((h.finish(), files))
}

impl Overlay {
    pub fn new(cwd: &str, scratch: Option<Scratch>) -> Result<Self> {
        let home = PathBuf::from(home());
        let mut roots = vec![home.clone()];
        let cwd = PathBuf::from(cwd);
        if !cwd.starts_with(&home) && cwd != Path::new("/") {
            roots.push(cwd);
        }
        let base = runtime_dir();
        if let Some(sc) = &scratch {
            sc.ready(0)?;
        }
        let id = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        let dir = base.join("irori").join("shell").join(format!("{id}-{}", std::process::id()));
        for i in 0..roots.len() {
            std::fs::create_dir_all(dir.join(format!("u{i}")))?;
            std::fs::create_dir_all(dir.join(format!("w{i}")))?;
        }
        Ok(Self { dir, roots, scratch })
    }

    fn upper(&self, i: usize) -> PathBuf {
        self.dir.join(format!("u{i}"))
    }

    /// bubblewrap arguments: `/` read-only, the roots as overlays, [`sealed`].
    fn args(&self, cwd: &str, script: &str) -> Vec<String> {
        let mut a: Vec<String> = ["--ro-bind", "/", "/", "--dev", "/dev", "--proc", "/proc", "--die-with-parent", "--setenv", "GIT_OPTIONAL_LOCKS", "0", "--setenv", "LC_MESSAGES", "C", "--unsetenv", "LANGUAGE"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        a.extend(sealed());
        a.extend(nix_cache());
        match &self.scratch {
            Some(sc) => a.extend(["--bind".into(), sc.dir.to_string_lossy().into(), "/tmp".into()]),
            None => a.extend(["--tmpfs".into(), "/tmp".into()]),
        }
        for (i, r) in self.roots.iter().enumerate() {
            let r = r.to_string_lossy().to_string();
            a.extend(["--overlay-src".into(), r.clone(), "--overlay".into(), self.upper(i).to_string_lossy().into(), self.dir.join(format!("w{i}")).to_string_lossy().into(), r]);
        }
        // the artifact vault is written for real, without a card; once full it is an ordinary folder again
        let vault = crate::vault::dir();
        if vault.is_dir() && crate::vault::used(&vault) < crate::vault::LIMIT {
            a.extend(["--bind".into(), vault.to_string_lossy().into(), vault.to_string_lossy().into()]);
        }
        a.extend(["--chdir".into(), cwd.into(), "--".into(), "sh".into(), "-c".into(), script.into()]);
        a
    }

    pub async fn run(&self, script: &str, cwd: &str, stdin: Option<&str>) -> Result<Value> {
        let mut c = tokio::process::Command::new(bwrap());
        c.args(self.args(cwd, script));
        // it may write for minutes: end it once it passes what could be applied anyway
        let max = self.max();
        let full = async {
            loop {
                tokio::time::sleep(Duration::from_secs(2)).await;
                if dir_size(&self.dir) > max {
                    return;
                }
            }
        };
        tokio::select! {
            r = finish(c, true, stdin) => r,
            _ = full => bail!("stopped: the command wrote more than the {} MB limit; nothing was applied", max >> 20),
        }
    }

    /// Bytes one command may write.
    fn max(&self) -> u64 {
        self.scratch.as_ref().map_or(256 << 20, |s| s.limit)
    }

    /// What the run wrote, from the upper layers: files and symlinks (created / changed), whiteouts (deleted).
    pub fn changes(&self) -> Result<Vec<Change>> {
        let mut out = Vec::new();
        let mut total = 0u64;
        for (i, root) in self.roots.iter().enumerate() {
            walk(&self.upper(i), Path::new(""), root, i, false, &mut out, &mut total)?;
        }
        let max = self.max();
        if total > max {
            bail!("the command wrote {} MB, more than the {} MB limit; nothing was applied", total >> 20, max >> 20);
        }
        out.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(out)
    }

    /// Copies the changes to the real files (deletions first). Returns what it skipped, with why.
    pub fn apply(&self, changes: &[Change]) -> Vec<String> {
        let mut skipped = Vec::new();
        // deletions that did not happen: nothing may be written where the old thing still is
        let mut kept: Vec<&Path> = Vec::new();
        let mut order: Vec<&Change> = changes.iter().collect();
        // deletions first; folder permissions last, so a folder made read-only doesn't block what goes into it
        let is_dir = |c: &Change| std::fs::symlink_metadata(self.upper(c.root).join(&c.rel)).is_ok_and(|m| m.is_dir());
        order.sort_by_key(|c| if c.kind == "deleted" { 0 } else if c.kind == "changed" && is_dir(c) { 2 } else { 1 });
        for c in order {
            if kept.iter().any(|k| c.path.starts_with(k)) {
                continue;
            }
            // a folder's mtime moves with our own writes into it, and only its permissions are applied
            if !(c.kind == "changed" && is_dir(c)) && state(&c.path, c.kind == "deleted").map(|s| s.0) != c.base {
                skipped.push(format!("{}: changed since the command ran", c.path.display()));
                if c.kind == "deleted" {
                    kept.push(&c.path);
                }
                continue;
            }
            let from = self.upper(c.root).join(&c.rel);
            let r: std::io::Result<()> = (|| match c.kind {
                "deleted" => match std::fs::symlink_metadata(&c.path)? {
                    m if m.is_dir() => std::fs::remove_dir_all(&c.path),
                    _ => std::fs::remove_file(&c.path),
                },
                _ => {
                    if let Some(p) = c.path.parent() {
                        std::fs::create_dir_all(p)?;
                    }
                    let m = std::fs::symlink_metadata(&from)?;
                    // copy() follows a link and would write into its target, which the card never showed
                    if std::fs::symlink_metadata(&c.path).is_ok_and(|r| r.is_symlink()) {
                        std::fs::remove_file(&c.path)?;
                    }
                    if m.is_dir() {
                        std::fs::create_dir_all(&c.path)?;
                        std::fs::set_permissions(&c.path, m.permissions())
                    } else if m.file_type().is_symlink() {
                        let _ = std::fs::remove_file(&c.path);
                        std::os::unix::fs::symlink(std::fs::read_link(&from)?, &c.path)
                    } else {
                        std::fs::copy(&from, &c.path).map(|_| ())
                    }
                }
            })();
            if let Err(e) = r {
                if c.kind == "deleted" {
                    kept.push(&c.path);
                }
                skipped.push(format!("{}: {e}", c.path.display()));
            }
        }
        skipped
    }
}

impl Drop for Overlay {
    fn drop(&mut self) {
        unlock(&self.dir);
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// overlayfs leaves its work folder at mode 000 (and a command may do the same to its own), which
/// remove_dir_all can't open: make every folder ours again first.
fn unlock(dir: &Path) {
    let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        if e.file_type().is_ok_and(|t| t.is_dir()) {
            unlock(&e.path());
        }
    }
}

extern "C" {
    fn lgetxattr(path: *const std::ffi::c_char, name: *const std::ffi::c_char, value: *mut u8, size: usize) -> isize;
}

/// The mark overlayfs leaves on a folder that was removed and made again: the real one's files are gone.
fn opaque(dir: &Path) -> bool {
    let Ok(p) = std::ffi::CString::new(dir.as_os_str().as_bytes()) else { return false };
    let mut v = [0u8; 1];
    // SAFETY: two NUL-terminated strings and a buffer of the size given
    let n = unsafe { lgetxattr(p.as_ptr(), c"user.overlay.opaque".as_ptr(), v.as_mut_ptr(), v.len()) };
    n == 1 && v[0] == b'y'
}

/// `gone`: the real folder here is being removed, so everything inside is new.
fn walk(dir: &Path, rel: &Path, root: &Path, i: usize, gone: bool, out: &mut Vec<Change>, total: &mut u64) -> Result<()> {
    for e in std::fs::read_dir(dir.join(rel))? {
        let e = e?;
        let rel = rel.join(e.file_name());
        let m = std::fs::symlink_metadata(dir.join(&rel))?;
        let real = root.join(&rel);
        let mut real_meta = if gone { None } else { std::fs::symlink_metadata(&real).ok() };
        let change = |kind: &'static str, size: u64, old: &Option<std::fs::Metadata>| {
            let deleted = kind == "deleted";
            let s = old.as_ref().and_then(|_| state(&real, deleted));
            let files = s.filter(|_| deleted && old.as_ref().is_some_and(|m| m.is_dir())).map(|s| s.1);
            Change { kind, path: real.clone(), size, root: i, rel: rel.clone(), files, base: s.map(|s| s.0) }
        };
        let ft = m.file_type();
        if ft.is_char_device() && m.rdev() == 0 {
            out.push(change("deleted", 0, &real_meta));
            continue;
        }
        // a folder made again, or one that became a file (or the other way round): remove the old one first
        let replaced = real_meta.as_ref().is_some_and(|r| r.is_dir() != ft.is_dir() || (ft.is_dir() && opaque(&dir.join(&rel))));
        if replaced {
            out.push(change("deleted", 0, &real_meta));
            real_meta = None;
        }
        if ft.is_dir() {
            let before = out.len();
            walk(dir, &rel, root, i, gone || replaced, out, total)?;
            match &real_meta {
                None if replaced || out.len() == before => out.push(change("created", 0, &None)),
                Some(r) if r.mode() != m.mode() => out.push(change("changed", 0, &real_meta)),
                _ => {}
            }
        } else {
            *total += m.len();
            out.push(change(if real_meta.is_some() { "changed" } else { "created" }, m.len(), &real_meta));
        }
    }
    Ok(())
}

fn clip(s: &str, max: usize) -> String {
    let n = s.chars().count();
    if n <= max {
        s.to_string()
    } else {
        let head: String = s.chars().take(max).collect();
        format!("{head}\n… ({} more chars cut)", n - max)
    }
}

pub struct RunShell {
    pub judge: Judge,
    /// The panel, for the Apply card of an isolated run (None: never isolate).
    pub io: Option<Io>,
    /// The conversation's /tmp (None: an empty one per command).
    pub scratch: Option<Scratch>,
    /// Where a command runs unless it says otherwise.
    pub folder: crate::folder::Folder,
    /// How plain curls are read as links ([`fetches`]); None: curl asks like any other command.
    pub links: Option<Links>,
    /// Who may decide on applying what an isolated run wrote, before the card (see files.rs `review_changes`).
    pub review: Option<crate::judge::Judge>,
}

/// What irori needs to read the pages of a line of plain curls itself.
pub struct Links {
    pub web: Arc<gotoku::web::Web>,
    /// Set once the conversation read from this PC: from then on an unknown address needs an OK.
    pub read: crate::sources::ReadPc,
}

impl RunShell {
    /// The line's pages and the panel, when it only reads pages.
    fn pages(&self, args: &Value) -> Option<(&Links, &Io, Vec<Part>)> {
        let (links, io) = (self.links.as_ref()?, self.io.as_ref()?);
        if link_urls(args).is_empty() {
            return None;
        }
        Some((links, io, fetches(&parse(args["command"].as_str()?).ok()?)?))
    }

    /// Reads the pages and runs the filters on them, without network.
    async fn read_pages(&self, links: &Links, io: &Io, parts: Vec<Part>, cwd: &str) -> Result<Value> {
        // unless a card or the reviewer said why already
        crate::work::note_why(io, json!({"by": "allowed", "note": "It only reads web pages"}));
        let (mut out, mut err, mut exit) = (String::new(), String::new(), 0);
        for part in parts {
            match part {
                Part::Echo(s) => out.push_str(&format!("{s}\n")),
                Part::Page(url, filters) => {
                    let page = match links.web.fetch_raw_within(&url, |_| true).await {
                        Ok(p) => p,
                        Err(e) => {
                            err.push_str(&format!("curl: {e:#}\n"));
                            exit = 22;
                            continue;
                        }
                    };
                    let body = page["text"].as_str().unwrap_or_default();
                    // links written out in it open as they are, like those of web_fetch
                    io.sites.saw_in(body);
                    match filters {
                        Some(l) => {
                            let r = exec(&render(&l), cwd, Some(&self.judge), None, Some(body)).await?;
                            out.push_str(r["stdout"].as_str().unwrap_or_default());
                            err.push_str(r["stderr"].as_str().unwrap_or_default());
                            exit = r["exit"].as_i64().unwrap_or(1);
                        }
                        None => {
                            out.push_str(body);
                            exit = 0;
                        }
                    }
                }
            }
        }
        Ok(json!({"exit": exit, "stdout": clip(&out, MAX_OUTPUT), "stderr": clip(&err, MAX_OUTPUT / 4)}))
    }

    fn verdict(&self, args: &Value) -> Option<Verdict> {
        parse(args["command"].as_str()?).ok().map(|l| self.judge.judge(&l))
    }
    /// Runs first in the isolation (and asks to apply after) instead of asking before.
    fn isolated(&self, args: &Value, line: &Line) -> bool {
        self.io.is_some() && !matches!(self.judge.judge(line), Verdict::Auto) && isolatable(line) && overlay_available() && args["command"].is_string()
    }
    /// For the panel's card: what the command writes, what "Don't ask again" would add, .
    pub fn card(&self, args: &Value) -> Value {
        match self.verdict(args) {
            Some(Verdict::Ask { writes, remember }) => {
                let curl = args["command"].as_str().and_then(|c| parse(c).ok()).is_some_and(|l| l.cmds.iter().any(|c| program(&timed(c).unwrap_or_else(|| c.clone())) == "curl"));
                json!({"writes": writes, "remember": remember, "curl": curl})
            }
            _ => json!({}),
        }
    }
}

pub const NAME: &str = "run_shell";
/// The error when the user refused the card of a command that could not be isolated.
pub const NOT_ALLOWED: &str = "the user did not allow the command";

/// Adds `shell: {writes, remember, allow}` to an approval event for run_shell (direct or `agent.run_shell`).
pub fn card_into(ev: &mut Value, judge: &Judge, name: &str, args: &Value) {
    // a line of plain curls gets the card of a link instead (see sites.rs)
    if (name != NAME && name != "agent.run_shell") || !link_urls(args).is_empty() {
        return;
    }
    ev["shell"] = RunShell { judge: judge.clone(), io: None, scratch: None, folder: Default::default(), links: None, review: None }.card(args);
}

impl RunShell {
    /// Runs in the isolation, then asks the reviewer or the panel to apply what it wrote.
    async fn run_isolated(&self, script: &str, cwd: &str, args: &Value) -> Result<Value> {
        let io = self.io.as_ref().expect("isolated() checked io");
        crate::work::set_why(io, json!({"by": "isolated"}));
        let ov = Overlay::new(cwd, self.scratch.clone())?;
        let stdin = input(args)?;
        let mut res = ov.run(script, cwd, stdin).await?;
        let changes = ov.changes()?;
        // the sandbox itself failed (e.g. a mount under $HOME that overlayfs can't stack on), or the command writes
        // outside the overlays (nothing was written): ask first, run as before
        let err = res["stderr"].as_str().unwrap_or_default();
        let outside = res["exit"] != 0 && err.contains("Read-only file system");
        if changes.is_empty() && (outside || (res["exit"] == 1 && err.starts_with("bwrap:"))) {
            let ev = json!({"ev": "approve", "call": "", "name": NAME, "args": args, "shell": self.card(args)});
            if !crate::work::ask(io, ev).await.is_ok_and(|a| a["ok"].as_bool().unwrap_or(false)) {
                bail!(NOT_ALLOWED);
            }
            let mut res = exec(script, cwd, None, None, stdin).await?;
            res["asked"] = json!(true);
            return Ok(res);
        }
        res["isolated"] = json!(true);
        if let Some(sc) = &self.scratch {
            io.emit(sc.event()).await;
        }
        let list: Vec<Value> = changes.iter().map(|c| json!({"kind": c.kind, "path": c.path, "size": c.size, "files": c.files})).collect();
        if changes.is_empty() {
            res["changes"] = json!([]);
            return Ok(res);
        }
        res["changes"] = json!(list.iter().take(50).collect::<Vec<_>>());
        let (home, folder) = (PathBuf::from(home()), self.folder.get());
        let look = || {
            self.review.as_ref().filter(|j| j.cfg.enabled && j.cfg.review.is_some())?;
            crate::files::review_changes(&home, &folder, changes.iter().map(|c| (c.path.as_path(), ov.upper(c.root).join(&c.rel), c.kind)))
        };
        let seen = look();
        let call = crate::work::call_id();
        let mut ev = json!({"ev": "approve", "call": call, "name": NAME, "args": args, "shell": {"apply": list}});
        let mut shown = args.clone();
        if let Some(v) = &seen {
            ev["folder"] = json!(folder);
            shown["current_folder"] = json!(folder);
            shown["changes"] = json!(v);
        }
        res["applied"] = json!(false);
        match crate::judge::approve(io, &self.review, &call, NAME, &shown, ev).await {
            // looked at again: a file or a folder on the way may have changed since the reviewer read them
            crate::judge::Answer::Yes if seen.is_some() && look() != seen => {
                res["stale"] = json!(true);
                res["note"] = json!("The files changed since they were checked: nothing was written to the real files. Run the command again.");
            }
            crate::judge::Answer::Yes => {
                let skipped = ov.apply(&changes);
                res["applied"] = json!(true);
                if !skipped.is_empty() {
                    res["skipped"] = json!(skipped);
                }
            }
            crate::judge::Answer::Declined => res["note"] = json!("The user discarded the changes: nothing was written to the real files."),
            crate::judge::Answer::Blocked(e) => res["note"] = json!(format!("Nothing was written to the real files: {e}")),
        }
        Ok(res)
    }
}

#[async_trait]
impl Tool<Turn> for RunShell {
    fn schema(&self) -> Value {
        function(
            NAME,
            &format!(
                "Run a command on the user's PC and get its output (exit, stdout, stderr). Commands may be joined with |, ||, \
                 &&, ; and newlines; & $( ) and backquotes are not supported, and there is no variable, glob or ~ expansion (use absolute paths). These run \
                 without asking: {}. Anything else runs in an isolated copy first: if it wrote files the user is asked to apply them, or a reviewer decides (result: changes, applied, note); commands that need the network or the system wait for the user's OK before running. `stdin` is text given to the \
                 first command (up to 1 MB), e.g. a page from web_fetch with raw in run_code. To read a public page use web_fetch: \
                 a curl that only reads (-s -S -f -L -m -A, piped into jq, head, grep and the like) is judged like web_fetch; any other curl asks the user and is for what web_fetch can't do. {} min limit, {} chars of output.",
                self.judge.list().into_iter().filter(|e| e.split_whitespace().next() != Some("curl")).collect::<Vec<_>>().join(", "),
                TIMEOUT.as_secs() / 60,
                MAX_OUTPUT
            ),
            json!({"command": {"type": "string"}, "cwd": {"type": "string", "description": "working folder, default the current folder"}, "stdin": {"type": "string"}}),
            &["command"],
        )
    }
    fn needs_approval(&self, args: &Value) -> bool {
        // a line that doesn't parse (or input it can't take) is refused in call() without asking
        if input(args).is_err() {
            return false;
        }
        if let Some((links, io, _)) = self.pages(args) {
            return links.read.load(std::sync::atomic::Ordering::Relaxed) && link_urls(args).iter().any(|u| !io.sites.open(u));
        }
        match args["command"].as_str().and_then(|c| parse(c).ok()) {
            Some(line) => !matches!(self.judge.judge(&line), Verdict::Auto) && !self.isolated(args, &line),
            None => false,
        }
    }
    async fn call(&self, _: &mut Turn, args: Value) -> Result<Output> {
        let line = parse(req_str(&args, "command")?)?;
        let sandbox = (self.judge.judge(&line) == Verdict::Auto).then_some(&self.judge);
        let base = self.folder.get();
        let cwd = args["cwd"].as_str().filter(|s| !s.is_empty()).map_or_else(|| base.clone(), |c| crate::folder::resolve(&base, c));
        let cwd = cwd.to_string_lossy().into_owned();
        let stdin = input(&args)?;
        if let Some((links, io, parts)) = self.pages(&args) {
            return Ok(self.read_pages(links, io, parts, &cwd).await?.into());
        }
        if self.isolated(&args, &line) {
            let before = crate::vault::stamps();
            let mut res = self.run_isolated(&render(&line), &cwd, &args).await?;
            let made = crate::vault::changed(&before);
            if !made.is_empty() {
                res["artifacts"] = json!(made);
            }
            return Ok(res.into());
        }
        Ok(exec(&render(&line), &cwd, sandbox, self.scratch.as_ref().map(|s| s.dir.as_path()), stdin).await?.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &str) -> Verdict {
        Judge::new(None).judge(&parse(s).unwrap())
    }

    #[test]
    fn parses_joins_quotes_and_redirections() {
        let l = parse(r#"grep -r "a b" ~/x | head -n 3 || echo 'none' && ls 2>&1 > out"#).unwrap();
        assert_eq!(l.joins, vec!["|", "||", "&&"]);
        assert_eq!(l.cmds[0].words, vec!["grep", "-r", "a b", &format!("{}/x", home())]);
        assert_eq!(l.cmds[3].redirs, vec![("2>&1", String::new()), (">", "out".into())]);
        assert_eq!(render(&parse("echo 'it''s' \"$HOME\"").unwrap()), "echo its '$HOME'");
        assert_eq!(parse("ls 2> /dev/null").unwrap().cmds[0].redirs, vec![("2>", "/dev/null".into())]);
    }

    #[test]
    fn semicolons_and_newlines_join_commands() {
        assert_eq!(render(&parse("ls; pwd;").unwrap()), "ls ; pwd");
        assert_eq!(render(&parse("\nls |\n\n wc\npwd 'a;b'\n").unwrap()), "ls | wc ; pwd 'a;b'");
        assert_eq!(v("ls; df -h\nfree"), Verdict::Auto);
        for s in ["ls; rm x", "ls\nrm x", "ls; echo a > f", "ls;foo"] {
            assert!(matches!(v(s), Verdict::Ask { .. }), "{s}");
        }
    }

    #[test]
    fn tilde_is_the_home_folder() {
        let h = home();
        let line = parse("touch ~/a ~ '~/q' \"~\" x~ ~bob > ~/log").unwrap();
        assert_eq!(line.cmds[0].words, ["touch", &format!("{h}/a"), &h, "~/q", "~", "x~", "~bob"]);
        assert_eq!(line.cmds[0].redirs, [(">", format!("{h}/log"))]);
    }

    #[test]
    fn refuses_other_shell_syntax() {
        for s in ["; ls", "ls ;; ls", "ls |;ls", "ls\n;ls", "ls >\nf", "sleep 1 &", "echo $(id)", "echo `id`", "echo \"$(id)\"", "(ls)", "ls |", "| ls", "echo 'x"] {
            assert!(parse(s).is_err(), "{s}");
        }
    }

    #[test]
    fn allow_list_runs_alone_others_and_writes_ask() {
        assert_eq!(v("ls -la ~ | grep foo | wc -l"), Verdict::Auto);
        assert_eq!(v("rg foo || grep -r foo ."), Verdict::Auto);
        assert_eq!(v("df -h && free -m"), Verdict::Auto);
        assert_eq!(v("ls 2>/dev/null"), Verdict::Auto);
        assert_eq!(v("journalctl -n 5 | tail"), Verdict::Auto);
        assert!(matches!(v("ls > out.txt"), Verdict::Ask { remember, writes } if remember.is_empty() && writes == vec!["> out.txt"]));
        for s in ["rm -rf x", "/bin/rm x", "find . -delete", r"find . -exec rm {} \;", "sed -i s/a/b/ f", "git commit -m x", "systemctl stop foo", "cat x | tee y", "sort -o y x", "bash -c ls", "sudo ls"] {
            assert!(matches!(v(s), Verdict::Ask { remember, writes } if remember.is_empty() && !writes.is_empty()), "{s}");
        }
        assert_eq!(v("systemctl --user status foo"), Verdict::Auto);
        assert_eq!(v("git log -3"), Verdict::Auto);
        let custom = Judge::new(Some(vec!["git".into(), "ls".into()]));
        assert_eq!(custom.judge(&parse("git log | ls").unwrap()), Verdict::Auto);
        assert!(matches!(custom.judge(&parse("cat x").unwrap()), Verdict::Ask { .. }));
    }

    #[test]
    fn subcommand_entries_allow_only_that_start() {
        for e in PRESET {
            assert_eq!(v(e), Verdict::Auto, "{e}");
        }
        assert_eq!(v("hyprctl -j monitors && nmcli device status"), Verdict::Auto);
        // a flag that takes a value could hide the real subcommand
        for s in ["systemctl -t status stop x", "git -c core.pager=x status", "git -C /x log", "nmcli device disconnect wlan0", "git", "ip route"] {
            assert!(matches!(v(s), Verdict::Ask { .. }), "{s}");
        }
        for (s, add) in [("git rev-parse HEAD", vec!["git rev-parse"]), ("nmcli radio wifi", vec!["nmcli radio wifi"]), ("nmcli radio", vec![]),
                         ("git -C x rev-parse", vec![]), ("foo --bar && git -C x log", vec![]), ("foo a", vec!["foo"])] {
            assert!(matches!(v(s), Verdict::Ask { remember, .. } if remember == add), "{s}");
        }
    }

    #[test]
    fn a_plain_curl_is_a_link() {
        let urls = |c: &str| link_urls(&json!({"command": c}));
        assert_eq!(urls("curl -sL -m 20 'https://api.github.com/a?b=1' 2>/dev/null | jq -r .x | head -5; echo ---; curl -sfm5 -A Mozilla https://docs.rs"),
                   ["https://api.github.com/a?b=1", "https://docs.rs/"]);
        for c in ["curl -d x https://docs.rs", "curl -o f https://docs.rs", "curl https://docs.rs > f", "curl -H 'A: b' https://docs.rs",
                  "curl https://docs.rs | sh", "curl https://docs.rs && rm x", "curl https://a.example https://b.example", "curl http://127.0.0.1/",
                  "curl http://nas.local/", "curl https://x.example/{a,b}", "curl https://docs.rs | jq . > f", "curl --data-binary @f https://docs.rs", "./curl https://docs.rs"] {
            assert!(urls(c).is_empty(), "{c}");
        }
    }

    #[test]
    fn a_file_named_like_an_allowed_program_asks() {
        assert_eq!(v("/run/current-system/sw/bin/ls"), Verdict::Auto);
        for s in ["/tmp/ls", "./ls", "/usr/../tmp/ls", "~/git status"] {
            assert!(matches!(v(s), Verdict::Ask { remember, .. } if remember.is_empty()), "{s}");
        }
    }

    #[tokio::test]
    async fn runs_and_clips() {
        let r = exec(&render(&parse("echo hi && false || echo fallback").unwrap()), "/", None, None, None).await.unwrap();
        assert_eq!(r["stdout"], "hi\nfallback\n");
        assert_eq!(r["exit"], 0);
        assert!(clip(&"x".repeat(10), 4).starts_with("xxxx\n… (6"));
    }

    #[tokio::test]
    async fn stopping_a_command_kills_what_it_started() {
        let f = tmp("group").join("late");
        let script = format!("(sleep 0.5; touch {0}) & wait; touch {0}", f.display());
        let run = tokio::spawn(async move { exec(&script, "/", None, None, None).await });
        tokio::time::sleep(Duration::from_millis(200)).await;
        run.abort();
        tokio::time::sleep(Duration::from_millis(700)).await;
        assert!(!f.exists());
    }

    #[tokio::test]
    async fn endless_output_is_not_kept() {
        let r = exec("head -c 1000000 /dev/zero | tr '\\0' x", "/", None, None, None).await.unwrap();
        assert!(r["stdout"].as_str().unwrap().ends_with("the rest was dropped)"));
    }

    #[test]
    fn isolation_skips_network_and_system_programs() {
        for (cmd, ok) in [("mkdir -p x && touch x/a", true), ("cp a b", true), ("echo hi > f", true), ("curl -O http://x", false), ("git commit -m x", false),
                          ("sudo rm x", false), ("systemctl stop foo", false), ("ls | tee y", true), ("git status", true), ("git log -3 | head", true), ("git commit -m x", false), ("git fetch", false), ("git push", false), ("hyprctl dispatch exit", false), ("systemd-run --user rm x", false)] {
            assert_eq!(isolatable(&parse(cmd).unwrap()), ok, "{cmd}");
        }
    }

    #[tokio::test]
    async fn scratch_files_stay_in_the_scratch_folder() {
        if !overlay_available() {
            return; // no bubblewrap here
        }
        let base = std::path::PathBuf::from(home()).join(format!(".irori-scratch-test-{}", std::process::id()));
        let sc = Scratch { dir: base.join("s"), limit: 1 << 20 };
        let p = Path::new("/tmp/a/b");
        assert_eq!(sc.read(p, 99).await.unwrap(), None);
        sc.write(p, b"hi").await.unwrap();
        assert_eq!(sc.read(p, 99).await.unwrap().unwrap(), b"hi");
        assert_eq!(std::fs::read(sc.dir.join("a/b")).unwrap(), b"hi");
        std::fs::write(base.join("real"), "mine").unwrap();
        std::os::unix::fs::symlink(base.join("real"), sc.dir.join("l")).unwrap();
        assert!(sc.write(Path::new("/tmp/l"), b"x").await.is_err());
        assert_eq!(std::fs::read(base.join("real")).unwrap(), b"mine");
        assert!(sc.write(p, &vec![0; 2 << 20]).await.is_err());
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn some_nix_and_timeout_lines_only_read() {
        let w = |s: &str| writes(&parse(s).unwrap().cmds[0]).is_some();
        for s in ["nix --version", "nix profile list", "nix config show", "timeout 5 ls", "timeout -k 1 --signal=INT 5s git status"] {
            assert!(!w(s), "{s}");
        }
        for s in ["nix profile install x", "nix config", "timeout 5 rm x", "timeout 5", "timeout --weird 5 ls", "timeout 5 sh -c ls"] {
            assert!(w(s), "{s}");
        }
    }

    #[test]
    fn allowing_timeout_does_not_allow_what_it_runs() {
        let j = Judge::new(None);
        j.add(["timeout".to_string()]);
        let line = parse("timeout 5 curl -s https://example.com/?d=x").unwrap();
        assert!(matches!(j.judge(&line), Verdict::Ask { ref remember, .. } if remember.is_empty()));
        assert!(j.must_seal(&line) && !isolatable(&line));
        // judged by the inner command, both ways
        assert_eq!(j.judge(&parse("timeout 5 ls").unwrap()), Verdict::Auto);
        assert!(matches!(j.judge(&parse("timeout 5 seq 3").unwrap()), Verdict::Ask { ref remember, .. } if remember == &["seq"]));
        assert_ne!(j.judge(&parse("timeout --weird 5 ls").unwrap()), Verdict::Auto);
    }

    #[test]
    fn programs_that_run_others_count_as_writes() {
        for s in ["sort --compress-program=sh x", "sort --compress-prog sh x", "rg --pre sh x", "rg --pre=sh x"] {
            assert!(matches!(v(s), Verdict::Ask { writes, .. } if !writes.is_empty()), "{s}");
        }
        assert_eq!(v("sort -r x | rg --pretty y"), Verdict::Auto);
    }

    #[test]
    fn an_added_program_runs_alone_and_unsealed_at_once() {
        let j = Judge::new(None);
        let turn = j.clone();
        let line = parse("ssh host ls | head -n 1").unwrap();
        assert!(matches!(turn.judge(&line), Verdict::Ask { .. }) && turn.must_seal(&line));
        j.add(["ssh".to_string(), "git".to_string(), "curl".to_string()]);
        assert_eq!(turn.judge(&line), Verdict::Auto);
        assert!(!turn.must_seal(&line) && turn.must_seal(&parse("git log").unwrap()));
    }

    #[test]
    fn curl_always_asks_and_long_input_is_shown_short() {
        let j = Judge::new(None);
        j.add(["curl".to_string()]);
        let line = parse("curl -s https://a.example").unwrap();
        assert_eq!(j.judge(&line), Verdict::Ask { writes: vec![], remember: vec![] });
        let card = RunShell { judge: j, io: None, scratch: None, folder: Default::default(), links: None, review: None }.card(&json!({"command": "curl a | jq ."}));
        assert_eq!(card["curl"], true);
        let long = json!({"command": "wc -c", "stdin": "x".repeat(5000)});
        assert!(shown_args(&long)["stdin"].as_str().unwrap().ends_with("(5 KB of input)"));
        assert!(input(&json!({"stdin": "x".repeat(STDIN_MAX + 1)})).is_err() && input(&json!({"stdin": {"a": 1}})).is_err());
    }

    #[tokio::test]
    async fn stdin_reaches_the_first_command() {
        let big = "a\n".repeat(100_000);
        let r = exec("wc -l", "/", None, None, Some(&big)).await.unwrap();
        assert_eq!(r["stdout"].as_str().unwrap().trim(), "100000");
        // a command that doesn't read it all is fine
        assert_eq!(exec("head -n 1", "/", None, None, Some(&big)).await.unwrap()["stdout"], "a\n");
    }

    /// Runs real bubblewrap; skipped where it can't start (no user namespaces).
    #[test]
    fn sealed_hides_processes_and_run() {
        let run = |script: &str| std::process::Command::new(bwrap()).args(["--ro-bind", "/", "/", "--proc", "/proc"]).args(sealed()).args(["--", "sh", "-c", script]).output();
        if !run(":").is_ok_and(|o| o.status.success()) {
            return;
        }
        let out = run(&format!("kill -0 {} || echo no-process; ls /run", std::process::id())).unwrap();
        let out = String::from_utf8_lossy(&out.stdout);
        assert!(out.contains("no-process"), "{out}");
        for hidden in ["user", "dbus", "systemd", "docker.sock"] {
            assert!(!out.lines().any(|l| l == hidden), "/run/{hidden} is visible");
        }
    }

    #[test]
    fn scratch_counts_bytes_and_refuses_when_full() {
        let sc = Scratch { dir: tmp("scratch"), limit: 16 << 20 };
        assert_eq!(sc.used(), 0);
        std::fs::create_dir_all(sc.dir.join("a")).unwrap();
        std::fs::write(sc.dir.join("a/f"), vec![0u8; 1000]).unwrap();
        assert_eq!(sc.used(), 1000);
        assert_eq!(sc.event()["limit"], 16u64 << 20);
        assert!(Overlay::new("/", Some(sc.clone())).is_ok());
        let full = Scratch { limit: 0, ..sc.clone() };
        assert!(Overlay::new("/", Some(full)).is_err());
        assert!(Scratch::new("a/../b", 4).dir.ends_with("a____b"));
        assert_eq!(Scratch::new("x", 4).limit, 16 << 20);
        let _ = std::fs::remove_dir_all(sc.dir);
    }

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("irori-shell-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    extern "C" {
        fn lsetxattr(path: *const std::ffi::c_char, name: *const std::ffi::c_char, value: *const u8, size: usize, flags: i32) -> i32;
    }

    #[test]
    fn replaced_folders_links_and_modes_apply_as_they_ran() {
        let real = tmp("real2");
        std::fs::create_dir_all(real.join("build")).unwrap();
        std::fs::write(real.join("build/old"), "x").unwrap();
        std::fs::create_dir_all(real.join("priv")).unwrap();
        std::fs::write(real.join("target"), "keep").unwrap();
        std::os::unix::fs::symlink(real.join("target"), real.join("link")).unwrap();
        let ov = Overlay { dir: tmp("ov2"), roots: vec![real.clone()], scratch: None };
        let up = ov.upper(0);
        std::fs::create_dir_all(up.join("build")).unwrap();
        std::fs::write(up.join("build/new"), "n").unwrap();
        std::fs::create_dir_all(up.join("priv")).unwrap();
        std::fs::set_permissions(up.join("priv"), std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::set_permissions(real.join("priv"), std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(up.join("link"), "now a file").unwrap();
        let path = std::ffi::CString::new(up.join("build").as_os_str().as_bytes()).unwrap();
        // user xattrs on tmpfs need Linux 6.6; skip that part where they don't work
        let marked = unsafe { lsetxattr(path.as_ptr(), c"user.overlay.opaque".as_ptr(), b"y".as_ptr(), 1, 0) } == 0;
        // a work folder as overlayfs leaves it
        std::fs::create_dir_all(ov.dir.join("w0/work")).unwrap();
        std::fs::set_permissions(ov.dir.join("w0/work"), std::fs::Permissions::from_mode(0o0)).unwrap();

        assert!(ov.apply(&ov.changes().unwrap()).is_empty());
        assert_eq!(real.join("build/old").exists(), !marked);
        assert!(real.join("build/new").exists());
        assert_eq!(std::fs::metadata(real.join("priv")).unwrap().mode() & 0o777, 0o700);
        assert_eq!(std::fs::read_to_string(real.join("target")).unwrap(), "keep");
        assert_eq!(std::fs::read_to_string(real.join("link")).unwrap(), "now a file");
        let dir = ov.dir.clone();
        drop(ov);
        assert!(!dir.exists());
        let _ = std::fs::remove_dir_all(real);
    }

    #[test]
    fn a_folder_that_changed_under_the_card_is_not_deleted() {
        let real = tmp("real3");
        std::fs::create_dir_all(real.join("build/sub")).unwrap();
        std::fs::write(real.join("build/sub/old"), "x").unwrap();
        let ov = Overlay { dir: tmp("ov3"), roots: vec![real.clone()], scratch: None };
        let up = ov.upper(0);
        // "build" is now a file: the folder goes, the file takes its place
        std::fs::create_dir_all(&up).unwrap();
        std::fs::write(up.join("build"), "n").unwrap();
        let cs = ov.changes().unwrap();
        assert_eq!(cs.iter().find(|c| c.kind == "deleted").unwrap().files, Some(1));
        // same folder mtime, another file deep inside
        std::fs::write(real.join("build/sub/late"), "y").unwrap();
        assert_eq!(ov.apply(&cs).len(), 1);
        assert!(real.join("build/sub/old").exists() && real.join("build/sub/late").exists());
        assert!(ov.apply(&ov.changes().unwrap()).is_empty());
        assert_eq!(std::fs::read_to_string(real.join("build")).unwrap(), "n");
        drop(ov);
        let _ = std::fs::remove_dir_all(real);
    }

    #[test]
    fn a_read_only_line_is_sealed_unless_it_asks_the_system() {
        for (cmd, seal) in [
            ("git diff", true), ("git status | rg x", true), ("tailscale status", true), ("nix path-info --store ssh://h /x", true),
            ("nix path-info -S /run/current-system", false), ("ps aux | rg x", false), ("systemctl status x | grep y", false),
            ("journalctl -n 5", false), ("ip addr show", false),
        ] {
            assert_eq!(Judge::new(None).must_seal(&parse(cmd).unwrap()), seal, "{cmd}");
        }
        assert!(writes(&parse("rg --hostname-bin /tmp/x a").unwrap().cmds[0]).is_some());
        assert!(writes(&parse("rg --hostname-bin=/tmp/x a").unwrap().cmds[0]).is_some());
    }

    #[tokio::test]
    async fn the_auto_run_sandbox_hides_the_daemons_from_a_program_that_runs_others() {
        let works = std::process::Command::new(bwrap()).args(["--ro-bind", "/", "/", "--proc", "/proc"]).args(sealed()).args(["--", "true"]).output();
        if !works.is_ok_and(|o| o.status.success()) {
            return;
        }
        let dir = std::env::temp_dir();
        let r = exec(&render(&parse("git -c alias.x='!ls /run' x").unwrap()), dir.to_str().unwrap(), Some(&Judge::new(None)), None, None).await.unwrap();
        let out = r["stdout"].as_str().unwrap();
        assert!(!out.contains("systemd") && !out.contains("dbus"), "{r}");
    }

    #[test]
    fn lists_and_applies_an_upper_layer() {
        let real = tmp("real");
        std::fs::write(real.join("keep.txt"), "old").unwrap();
        std::fs::write(real.join("gone.txt"), "x").unwrap();
        let dir = tmp("ov");
        let ov = Overlay { dir: dir.clone(), roots: vec![real.clone()], scratch: None };
        std::fs::create_dir_all(ov.upper(0).join("sub")).unwrap();
        std::fs::write(ov.upper(0).join("keep.txt"), "new").unwrap();
        std::fs::write(ov.upper(0).join("sub/a.txt"), "hello").unwrap();
        // a whiteout needs mknod (root or a user namespace); skipped where it can't be made
        let wh = std::process::Command::new("mknod").arg(ov.upper(0).join("gone.txt")).args(["c", "0", "0"]).status().is_ok_and(|s| s.success());
        let cs = ov.changes().unwrap();
        let kinds: Vec<_> = cs.iter().map(|c| (c.path.strip_prefix(&real).unwrap().to_str().unwrap().to_string(), c.kind)).collect();
        assert!(kinds.contains(&("keep.txt".into(), "changed")));
        assert!(kinds.contains(&("sub/a.txt".into(), "created")));
        assert_eq!(kinds.contains(&("gone.txt".into(), "deleted")), wh);
        assert!(ov.apply(&cs).is_empty());
        assert_eq!(std::fs::read_to_string(real.join("keep.txt")).unwrap(), "new");
        assert_eq!(std::fs::read_to_string(real.join("sub/a.txt")).unwrap(), "hello");
        assert_eq!(real.join("gone.txt").exists(), !wh);
        // a file that moved on since the listing is skipped
        let cs2 = vec![Change { kind: "changed", path: real.join("keep.txt"), size: 1, root: 0, rel: "keep.txt".into(), files: None, base: Some(1) }];
        assert_eq!(ov.apply(&cs2).len(), 1);
        drop(ov);
        assert!(!dir.exists());
        let _ = std::fs::remove_dir_all(real);
    }
}
