//! `run_shell`: runs a command line on the user's PC.
//!
//! The model's string never reaches a shell as typed: it is split here into words and the joins
//! `|`, `||`, `&&` (plus `>`, `>>`, `<`, `2>`, `2>&1` redirections); `;`, `&`, `$( )`, backquotes and
//! newlines are refused. Each command is then judged by [`Judge`]:
//!
//! - every program in the allow list (default [`PRESET`]): runs without asking, inside bubblewrap with `/`
//!   read-only, so a program that writes anyway (`awk`'s `system()`) can't;
//! - a write (see [`writes`]) or any other program: the panel asks first. Writes can never be allowed
//!   for good; other programs can ("Don't ask again" adds them to the allow list in Settings).
//!
//! The words are quoted again and run with `sh -c` (in the sandbox or not), so no expansion happens.

use std::time::Duration;

use anyhow::{bail, Result};
use async_trait::async_trait;
use gotoku::tool::{function, req_str, Output, Tool};
use serde_json::{json, Value};

use crate::Turn;

/// Programs that only read: the default allow list.
pub const PRESET: &[&str] = &[
    "ls", "cat", "head", "tail", "wc", "grep", "rg", "find", "pwd", "echo", "date", "whoami", "id", "uname", "uptime", "df",
    "du", "free", "ps", "which", "file", "stat", "sort", "uniq", "cut", "tr", "nproc", "lsblk",
];
pub const TIMEOUT: Duration = Duration::from_secs(10);
pub const MAX_OUTPUT: usize = 4000;

/// Programs that change files or the system whatever their arguments.
const WRITERS: &[&str] = &[
    "rm", "rmdir", "mv", "cp", "dd", "tee", "touch", "mkdir", "chmod", "chown", "chgrp", "ln", "truncate", "install", "rsync",
    "shred", "unlink", "sudo", "doas", "su", "pkexec", "run0", "mount", "umount", "kill", "pkill", "killall", "reboot",
    "shutdown", "poweroff", "patch", "mkfs", "fdisk", "parted", "wipefs", "nixos-rebuild", "home-manager", "crontab",
    // run other commands, so what they do can't be judged here
    "sh", "bash", "zsh", "fish", "dash", "env", "xargs", "nohup", "timeout", "nice", "exec", "eval", "python", "python3",
    "perl", "ruby", "node", "lua",
];

#[derive(Debug, PartialEq, Clone)]
enum Tok {
    Word(String),
    /// `|`, `||`, `&&`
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
                        Some('$') if it.peek() == Some(&'(') => bail!("command substitution $( ) is not supported"),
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
                    bail!("& (background) is not supported: only |, || and && join commands");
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
            ';' | '\n' | '\r' => bail!("{c:?} is not supported: only |, || and && join commands"),
            '`' => bail!("command substitution (`) is not supported"),
            '$' if it.peek() == Some(&'(') => bail!("command substitution $( ) is not supported"),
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
    let sub = args.iter().find(|a| !a.starts_with('-')).map(String::as_str).unwrap_or_default();
    let w = match p {
        "sed" | "perl" => args.iter().any(|a| a == "-i" || a.starts_with("-i") || a == "--in-place" || a.starts_with("--in-place=")),
        "find" => has(&["-delete", "-exec", "-execdir", "-ok", "-okdir", "-fprint", "-fprint0", "-fprintf", "-fls"]),
        "sort" => args.iter().any(|a| a == "-o" || (a.starts_with("-o") && !a.starts_with("--")) || a.starts_with("--output")),
        "curl" | "wget" => p == "wget" || has(&["-o", "-O", "--output", "--remote-name", "-T", "--upload-file", "-d", "--data", "-X", "-F"]),
        "git" => !matches!(sub, "status" | "log" | "show" | "diff" | "branch" | "remote" | "rev-parse" | "ls-files" | "blame" | "grep" | "describe" | "tag" | "config" | "shortlog"),
        "systemctl" | "loginctl" | "journalctl" => {
            p != "journalctl" && !matches!(sub, "status" | "show" | "cat" | "is-active" | "is-enabled" | "is-failed" | "list-units" | "list-unit-files" | "list-timers" | "list-sessions" | "list-users" | "show-session" | "")
                || has(&["--vacuum-size", "--vacuum-time", "--vacuum-files", "--rotate", "--flush"])
        }
        "nix" => !matches!(sub, "eval" | "search" | "show-config" | "path-info" | "why-depends" | "log" | "flake" | "derivation") || has(&["update", "lock"]),
        "hyprctl" => matches!(sub, "dispatch" | "keyword" | "eval" | "reload" | "kill" | "setcursor" | "output" | "plugin" | "notify" | "dismissnotify" | "switchxkblayout" | "seterror" | "setprop"),
        "awk" | "gawk" => args.iter().any(|a| a.contains("system(") || a.contains("| getline") || a.contains("print >") || a.contains("printf >") || a == "-i" || a == "inplace"),
        _ => false,
    };
    w.then(|| format!("{p} {sub}").trim().to_string())
}

/// What happens to a command line.
#[derive(Debug, PartialEq)]
pub enum Verdict {
    /// Every program is in the allow list: run in the read-only sandbox without asking.
    Auto,
    /// Ask the panel. `remember`: the programs "Don't ask again" would allow (empty when a part writes).
    Ask { writes: Vec<String>, remember: Vec<String> },
}

pub struct Judge {
    pub allow: Vec<String>,
}

impl Judge {
    pub fn new(allow: Option<Vec<String>>) -> Self {
        Self { allow: allow.unwrap_or_else(|| PRESET.iter().map(|s| s.to_string()).collect()) }
    }
    pub fn judge(&self, line: &Line) -> Verdict {
        let writes: Vec<String> = line.cmds.iter().filter_map(writes).collect();
        let others: Vec<String> = {
            let mut v: Vec<String> = line.cmds.iter().map(|c| program(c).to_string()).filter(|p| !self.allow.contains(p)).collect();
            v.dedup();
            v
        };
        if writes.is_empty() && others.is_empty() {
            Verdict::Auto
        } else {
            Verdict::Ask { remember: if writes.is_empty() { others } else { Vec::new() }, writes }
        }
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
fn bwrap() -> &'static str {
    option_env!("IRORI_AGENT_BWRAP").unwrap_or("bwrap")
}

/// Seita (2026-12-20): a line whose only writes are redirections into files that don't exist yet
/// (it creates them, overwrites nothing) may go to the judge model instead of always carding.
pub fn creates_only(line: &Line, cwd: &str) -> bool {
    let mut any = false;
    for c in &line.cmds {
        let (w, rest): (Vec<_>, Vec<_>) = c.redirs.iter().cloned().partition(|(op, f)| *op != "<" && *op != "2>&1" && f != "/dev/null");
        if writes(&Cmd { words: c.words.clone(), redirs: rest }).is_some() {
            return false;
        }
        for (_, f) in w {
            let f = if let Some(r) = f.strip_prefix('~') { format!("{}{r}", home()) } else { f };
            if std::path::Path::new(cwd).join(&f).symlink_metadata().is_ok() {
                return false;
            }
            any = true;
        }
    }
    any
}

fn cwd_of(args: &Value) -> String {
    match args["cwd"].as_str().filter(|s| !s.is_empty()) {
        Some(c) if c.starts_with('~') => format!("{}{}", home(), &c[1..]),
        Some(c) => c.to_string(),
        None => home(),
    }
}

pub fn home() -> String {
    std::env::var("HOME").unwrap_or_else(|_| "/".into())
}

/// Runs a rendered line; `sandbox` = read-only `/` (writable empty /tmp).
pub async fn exec(script: &str, cwd: &str, sandbox: bool) -> Result<Value> {
    let mut cmd = if sandbox {
        let mut c = tokio::process::Command::new(bwrap());
        c.args(["--ro-bind", "/", "/", "--dev", "/dev", "--proc", "/proc", "--tmpfs", "/tmp", "--die-with-parent", "--chdir", cwd, "--", "sh", "-c", script]);
        c
    } else {
        let mut c = tokio::process::Command::new("sh");
        c.args(["-c", script]).current_dir(cwd);
        c
    };
    cmd.stdin(std::process::Stdio::null()).kill_on_drop(true);
    let out = match tokio::time::timeout(TIMEOUT, cmd.output()).await {
        Err(_) => bail!("timed out after {} s", TIMEOUT.as_secs()),
        Ok(Err(e)) if sandbox && e.kind() == std::io::ErrorKind::NotFound => bail!("bubblewrap (bwrap) is not installed, so the read-only sandbox can't run"),
        Ok(r) => r?,
    };
    Ok(json!({
        "exit": out.status.code(),
        "stdout": clip(&String::from_utf8_lossy(&out.stdout), MAX_OUTPUT),
        "stderr": clip(&String::from_utf8_lossy(&out.stderr), MAX_OUTPUT / 4),
    }))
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
}

impl RunShell {
    fn verdict(&self, args: &Value) -> Option<Verdict> {
        parse(args["command"].as_str()?).ok().map(|l| self.judge.judge(&l))
    }
    /// For the panel's card: what the command writes and what "Don't ask again" would allow.
    pub fn card(&self, args: &Value) -> Value {
        match self.verdict(args) {
            Some(Verdict::Ask { writes, remember }) => json!({"writes": writes, "remember": remember}),
            _ => json!({}),
        }
    }
}

pub const NAME: &str = "run_shell";

/// Adds `shell: {writes, remember, allow}` to an approval event for run_shell (direct or `agent.run_shell`).
pub fn card_into(ev: &mut Value, allow: &Option<Vec<String>>, name: &str, args: &Value) {
    if name != NAME && name != "agent.run_shell" {
        return;
    }
    let judge = Judge::new(allow.clone());
    let mut card = RunShell { judge }.card(args);
    card["allow"] = json!(Judge::new(allow.clone()).allow);
    card["creates_only"] = json!(args["command"].as_str().and_then(|c| parse(c).ok()).is_some_and(|l| creates_only(&l, &cwd_of(args))));
    ev["shell"] = card;
}

#[async_trait]
impl Tool<Turn> for RunShell {
    fn schema(&self) -> Value {
        function(
            NAME,
            &format!(
                "Run a command on the user's PC and get its output (exit, stdout, stderr). Commands may be joined with |, || \
                 and &&; ; & $( ) and backquotes are not supported, and there is no variable or glob expansion. These run \
                 without asking: {}. Anything else, and anything that writes, waits for the user's OK. {} s limit, {} chars of output.",
                self.judge.allow.join(", "),
                TIMEOUT.as_secs(),
                MAX_OUTPUT
            ),
            json!({"command": {"type": "string"}, "cwd": {"type": "string", "description": "working folder, default home"}}),
            &["command"],
        )
    }
    fn needs_approval(&self, args: &Value) -> bool {
        // a line that doesn't parse is refused in call() without asking
        matches!(self.verdict(args), Some(Verdict::Ask { .. }))
    }
    async fn call(&self, _: &mut Turn, args: Value) -> Result<Output> {
        let line = parse(req_str(&args, "command")?)?;
        let sandbox = self.judge.judge(&line) == Verdict::Auto;
        let cwd = cwd_of(&args);
        Ok(exec(&render(&line), &cwd, sandbox).await?.into())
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
        assert_eq!(l.cmds[0].words, vec!["grep", "-r", "a b", "~/x"]);
        assert_eq!(l.cmds[3].redirs, vec![("2>&1", String::new()), (">", "out".into())]);
        assert_eq!(render(&parse("echo 'it''s' \"$HOME\"").unwrap()), "echo its '$HOME'");
        assert_eq!(parse("ls 2> /dev/null").unwrap().cmds[0].redirs, vec![("2>", "/dev/null".into())]);
    }

    #[test]
    fn refuses_other_shell_syntax() {
        for s in ["ls; rm x", "sleep 1 &", "echo $(id)", "echo `id`", "echo \"$(id)\"", "ls\nrm x", "(ls)", "ls |", "| ls", "echo 'x"] {
            assert!(parse(s).is_err(), "{s}");
        }
    }

    #[test]
    fn creating_new_files_only() {
        let d = std::env::temp_dir();
        let cwd = d.to_str().unwrap();
        std::fs::write(d.join("irori-exists.txt"), "").unwrap();
        assert!(creates_only(&parse("echo hi > irori-new-x9.txt").unwrap(), cwd));
        assert!(!creates_only(&parse("echo hi > irori-exists.txt").unwrap(), cwd));
        assert!(!creates_only(&parse("rm a > irori-new-x9.txt").unwrap(), cwd));
        assert!(!creates_only(&parse("ls").unwrap(), cwd));
    }

    #[test]
    fn allow_list_runs_alone_others_and_writes_ask() {
        assert_eq!(v("ls -la ~ | grep foo | wc -l"), Verdict::Auto);
        assert_eq!(v("rg foo || grep -r foo ."), Verdict::Auto);
        assert_eq!(v("df -h && free -m"), Verdict::Auto);
        assert_eq!(v("ls 2>/dev/null"), Verdict::Auto);
        assert_eq!(v("journalctl -n 5 | tail"), Verdict::Ask { writes: vec![], remember: vec!["journalctl".into()] });
        assert!(matches!(v("ls > out.txt"), Verdict::Ask { remember, writes } if remember.is_empty() && writes == vec!["> out.txt"]));
        for s in ["rm -rf x", "/bin/rm x", "find . -delete", r"find . -exec rm {} \;", "sed -i s/a/b/ f", "git commit -m x", "systemctl stop foo", "cat x | tee y", "sort -o y x", "bash -c ls", "sudo ls"] {
            assert!(matches!(v(s), Verdict::Ask { remember, writes } if remember.is_empty() && !writes.is_empty()), "{s}");
        }
        assert!(matches!(v("systemctl status foo"), Verdict::Ask { writes, .. } if writes.is_empty()));
        assert!(matches!(v("git log -3"), Verdict::Ask { writes, .. } if writes.is_empty()));
        let custom = Judge::new(Some(vec!["git".into(), "ls".into()]));
        assert_eq!(custom.judge(&parse("git log | ls").unwrap()), Verdict::Auto);
        assert!(matches!(custom.judge(&parse("cat x").unwrap()), Verdict::Ask { .. }));
    }

    #[tokio::test]
    async fn runs_and_clips() {
        let r = exec(&render(&parse("echo hi && false || echo fallback").unwrap()), "/", false).await.unwrap();
        assert_eq!(r["stdout"], "hi\nfallback\n");
        assert_eq!(r["exit"], 0);
        assert!(clip(&"x".repeat(10), 4).starts_with("xxxx\n… (6"));
    }
}
