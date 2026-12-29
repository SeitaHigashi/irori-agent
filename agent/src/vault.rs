//! The artifact vault: one folder, shared by every chat, that the AI reads and writes without a card.
//!
//! A path there is only ever followed inside the folder (a link out of it is refused), writes happen in
//! bubblewrap with everything else read-only, and its pages open in a browser that has no network.

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, UNIX_EPOCH};

use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Value};

use crate::shell;

/// Bytes all artifacts may take together.
pub const LIMIT: u64 = 1 << 30;

fn base(var: &str, default: &str) -> PathBuf {
    std::env::var_os(var).map(PathBuf::from).filter(|p| p.is_absolute()).unwrap_or_else(|| Path::new(&shell::home()).join(default))
}

/// `~/.local/share/irori/artifacts`, links followed once it exists.
pub fn dir() -> PathBuf {
    let d = base("XDG_DATA_HOME", ".local/share").join("irori/artifacts");
    d.canonicalize().unwrap_or(d)
}

/// The versions the file tools replaced, outside the vault.
fn kept() -> PathBuf {
    base("XDG_STATE_HOME", ".local/state").join("irori/ai/artifacts")
}

pub fn ensure() {
    if let Err(e) = std::fs::create_dir_all(dir()) {
        tracing::warn!(error = %e, "no artifacts folder");
    }
}

/// The artifact a path of the vault belongs to.
pub fn name_of(vault: &Path, p: &Path) -> Option<String> {
    p.strip_prefix(vault).ok()?.components().next().map(|c| c.as_os_str().to_string_lossy().into_owned())
}

/// Files under `p` (links are not followed): path, size, seconds since 1970.
fn files(p: &Path, out: &mut Vec<(PathBuf, u64, u64)>) {
    let Ok(m) = std::fs::symlink_metadata(p) else { return };
    if m.is_dir() {
        std::fs::read_dir(p).into_iter().flatten().flatten().for_each(|e| files(&e.path(), out));
    } else if m.is_file() {
        let at = m.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs());
        out.push((p.into(), m.len(), at));
    }
}

/// name -> (newest change, bytes, the file Open shows)
fn entries(vault: &Path) -> BTreeMap<String, (u64, u64, PathBuf)> {
    let mut all = Vec::new();
    files(vault, &mut all);
    let mut out: BTreeMap<String, (u64, u64, PathBuf)> = BTreeMap::new();
    let mut newest: BTreeMap<String, u64> = BTreeMap::new();
    for (p, size, at) in all {
        let Some(name) = name_of(vault, &p) else { continue };
        let e = out.entry(name.clone()).or_insert((0, 0, p.clone()));
        e.0 = e.0.max(at);
        e.1 += size;
        let index = vault.join(&name).join("index.html");
        let top = newest.entry(name).or_insert(0);
        if p == index || (e.2 != index && at >= *top) {
            *top = at;
            e.2 = p;
        }
    }
    out
}

pub fn used(vault: &Path) -> u64 {
    entries(vault).values().map(|e| e.1).sum()
}

/// What a shell command may have changed: compare with [`changed`].
pub fn stamps() -> BTreeMap<String, (u64, u64)> {
    entries(&dir()).into_iter().map(|(n, e)| (n, (e.0, e.1))).collect()
}

pub fn changed(before: &BTreeMap<String, (u64, u64)>) -> Vec<String> {
    stamps().into_iter().filter(|(n, s)| before.get(n) != Some(s)).map(|(n, _)| n).collect()
}

/// Keeps what a file held, so it can be swapped back.
pub fn keep(vault: &Path, p: &Path, old: &[u8]) -> Result<()> {
    let to = kept().join(p.strip_prefix(vault)?);
    std::fs::create_dir_all(to.parent().ok_or_else(|| anyhow!("no folder"))?)?;
    Ok(std::fs::write(to, old)?)
}

pub fn list() -> Value {
    let vault = dir();
    let all = entries(&vault);
    let used: u64 = all.values().map(|e| e.1).sum();
    let mut items: Vec<(u64, Value)> = all
        .into_iter()
        .map(|(name, (at, size, file))| {
            let rel = file.strip_prefix(&vault).unwrap_or(&file);
            let previous = kept().join(rel).is_file();
            let file = file.strip_prefix(vault.join(&name)).ok().filter(|f| !f.as_os_str().is_empty()).map_or_else(|| name.clone(), |f| f.to_string_lossy().into_owned());
            (at, json!({"name": name, "file": file, "size": size, "at": at, "previous": previous}))
        })
        .collect();
    items.sort_by_key(|i| std::cmp::Reverse(i.0));
    json!({"artifacts": items.into_iter().map(|i| i.1).collect::<Vec<_>>(), "used": used, "limit": LIMIT, "browser": browser().is_some(), "folder": vault})
}

/// The folder (or lone file) of an artifact the panel named; never anything outside the vault.
fn item(vault: &Path, name: &str) -> Result<PathBuf> {
    let mut parts = Path::new(name).components();
    if !matches!((parts.next(), parts.next()), (Some(Component::Normal(_)), None)) {
        bail!("{name}: not an artifact");
    }
    let p = vault.join(name).canonicalize().with_context(|| format!("{name}: no such artifact"))?;
    if p.parent() != Some(vault) {
        bail!("{name}: a link out of the artifacts folder");
    }
    Ok(p)
}

/// The file Open shows, as a real path inside the artifact.
fn main_file(vault: &Path, name: &str) -> Result<(PathBuf, PathBuf)> {
    let root = item(vault, name)?;
    let file = entries(vault).remove(name).ok_or_else(|| anyhow!("{name}: empty"))?.2;
    Ok((root, file))
}

pub fn delete(name: &str) -> Result<()> {
    let p = item(&dir(), name)?;
    if p.is_dir() {
        std::fs::remove_dir_all(&p)?;
    } else {
        std::fs::remove_file(&p)?;
    }
    let old = kept().join(name);
    let _ = if old.is_dir() { std::fs::remove_dir_all(old) } else { std::fs::remove_file(old) };
    Ok(())
}

/// Swaps the file Open shows with the version before it (again to go back).
pub fn previous(name: &str) -> Result<()> {
    let vault = dir();
    let (_, file) = main_file(&vault, name)?;
    let old = kept().join(file.strip_prefix(&vault)?);
    let before = std::fs::read(&old).context("no previous version")?;
    let now = std::fs::read(&file)?;
    std::fs::write(&file, before)?;
    Ok(std::fs::write(old, now)?)
}

/// A Chromium-type browser from PATH, as the store path it leads to.
fn browser() -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    ["brave", "chromium", "chromium-browser", "google-chrome-stable", "google-chrome", "vivaldi"]
        .iter()
        .flat_map(|n| std::env::split_paths(&path).map(move |d| d.join(n)))
        .find(|p| p.is_file())
        .and_then(|p| p.canonicalize().ok())
}

/// Pictures and plain text go to the usual app; everything else (a browser would run it) to the offline window.
fn harmless(p: &Path) -> bool {
    let ext = p.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    ["txt", "md", "csv", "json", "log", "png", "jpg", "jpeg", "gif", "webp"].contains(&ext.as_str())
}

fn url(p: &Path) -> String {
    let mut s = String::from("file://");
    for b in p.to_string_lossy().bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b'-' | b'_' | b'.' | b'~' => s.push(b as char),
            _ => s.push_str(&format!("%{b:02X}")),
        }
    }
    s
}

/// bubblewrap arguments for the offline window: no network, no home, only the artifact and the Wayland socket.
fn window_args(root: &Path, file: &Path, browser: &Path, socket: &Path) -> Result<Vec<String>> {
    let s = |p: &Path| p.to_string_lossy().into_owned();
    // a folder is mounted at /artifact, a lone file inside it
    let inside = |p: &Path| match p.strip_prefix(root) {
        Ok(r) if !r.as_os_str().is_empty() => Path::new("/artifact").join(r),
        _ => Path::new("/artifact").join(root.file_name().unwrap_or_default()),
    };
    let at = if root.is_dir() { PathBuf::from("/artifact") } else { inside(root) };
    let mut a: Vec<String> = Vec::new();
    for p in ["/nix", "/etc", "/sys", "/usr", "/bin", "/sbin", "/lib", "/lib64", "/opt"] {
        a.extend(["--ro-bind-try".into(), p.into(), p.into()]);
    }
    let fixed = ["--dev", "/dev", "--dev-bind-try", "/dev/dri", "/dev/dri", "--proc", "/proc", "--tmpfs", "/tmp", "--tmpfs", "/run",
        "--ro-bind-try", "/run/current-system", "/run/current-system", "--ro-bind-try", "/run/opengl-driver", "/run/opengl-driver"];
    a.extend(fixed.map(String::from));
    if Path::new("/nix/var/nix/daemon-socket").is_dir() {
        a.extend(["--tmpfs".into(), "/nix/var/nix/daemon-socket".into()]);
    }
    a.extend(["--dir".into(), "/run/u".into(), "--ro-bind".into(), s(socket), "/run/u/wayland".into(), "--ro-bind".into(), s(root), s(&at)]);
    let fixed = ["--unshare-net", "--unshare-pid", "--unshare-ipc", "--clearenv", "--setenv", "PATH", "/run/current-system/sw/bin:/usr/bin:/bin",
        "--setenv", "HOME", "/tmp", "--setenv", "XDG_RUNTIME_DIR", "/run/u", "--setenv", "WAYLAND_DISPLAY", "wayland", "--setenv", "LANG", "C.UTF-8", "--new-session", "--chdir", "/"];
    a.extend(fixed.map(String::from));
    // a new profile every time; Brave's first-run notice bar is answered in it
    a.extend(["--", "/bin/sh", "-c", r#"mkdir -p /tmp/p && printf %s "$0" > "/tmp/p/Local State" && exec "$@""#, r#"{"brave":{"p3a":{"notice_acknowledged":true}}}"#].map(String::from));
    a.extend([s(browser), "--ozone-platform=wayland".into(), "--user-data-dir=/tmp/p".into(), "--no-first-run".into(), format!("--app={}", url(&inside(file)))]);
    Ok(a)
}

/// Opens an artifact: the usual app for pictures and text, the offline window for the rest.
pub fn open(name: &str) -> Result<()> {
    let vault = dir();
    let (root, file) = main_file(&vault, name)?;
    if harmless(&file) {
        std::process::Command::new("xdg-open").arg(&file).spawn().context("xdg-open")?;
        return Ok(());
    }
    let browser = browser().ok_or_else(|| anyhow!("Can't open it offline: no Chromium-based browser was found."))?;
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).ok_or_else(|| anyhow!("XDG_RUNTIME_DIR is not set"))?;
    let socket = runtime.join(std::env::var_os("WAYLAND_DISPLAY").ok_or_else(|| anyhow!("no Wayland session"))?);
    let log = runtime.join("irori-artifact-open.log");
    let mut c = std::process::Command::new(shell::bwrap());
    c.args(window_args(&root, &file, &browser, &socket)?);
    std::os::unix::process::CommandExt::process_group(&mut c, 0);
    let mut child = c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(std::fs::File::create(&log)?).spawn().context("bubblewrap")?;
    // a sandbox that can't start fails at once: say why instead of doing nothing
    std::thread::sleep(Duration::from_millis(800));
    if child.try_wait()?.is_some_and(|s| !s.success()) {
        let err = std::fs::read_to_string(&log).unwrap_or_default();
        bail!("Could not open it offline: {}", err.lines().last().unwrap_or("bubblewrap failed"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(n: &str) -> PathBuf {
        let d = std::env::temp_dir().canonicalize().unwrap().join(format!("irori-vault-{n}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn lists_by_artifact_and_stays_inside() {
        let d = tmp("list");
        std::fs::create_dir_all(d.join("a/img")).unwrap();
        std::fs::write(d.join("a/index.html"), "12").unwrap();
        std::fs::write(d.join("a/img/x.svg"), "3").unwrap();
        std::fs::write(d.join("note.md"), "4444").unwrap();
        std::os::unix::fs::symlink("/etc", d.join("out")).unwrap();
        let e = entries(&d);
        assert_eq!(e.keys().collect::<Vec<_>>(), ["a", "note.md"]);
        assert_eq!((e["a"].1, &e["a"].2), (3, &d.join("a/index.html")));
        assert_eq!(used(&d), 7);
        assert!(item(&d, "a").is_ok());
        for bad in ["out", "..", "a/img", "/etc", ""] {
            assert!(item(&d, bad).is_err(), "{bad}");
        }
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn the_window_has_no_network_and_only_the_artifact() {
        let d = tmp("args");
        std::fs::write(d.join("a b.html"), "x").unwrap();
        let f = d.join("a b.html");
        let a = window_args(&f, &f, Path::new("/bin/brave"), Path::new("/run/w")).unwrap();
        assert!(a.contains(&"--unshare-net".to_string()) && a.last().unwrap() == "--app=file:///artifact/a%20b.html", "{a:?}");
        assert!(!a.iter().any(|x| x == &shell::home()));
        assert!(!harmless(Path::new("x.html")) && !harmless(Path::new("x.svg")) && !harmless(Path::new("x.pdf")) && !harmless(Path::new("x")) && harmless(Path::new("x.MD")));
        std::fs::remove_dir_all(d).unwrap();
    }
}
