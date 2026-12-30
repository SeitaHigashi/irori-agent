//! web_fetch and the sites it may open without asking once the conversation has read from this PC.
//!
//! An entry is a host (`docs.rs`: every page there) or a host with a path (`github.com/me`: that page and
//! everything under it). Subdomains are other sites, except `www.`. Only plain https urls count.

use std::collections::HashSet;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, Mutex};

use anyhow::{bail, Result};
use async_trait::async_trait;
use gotoku::tool::{req_str, Output, Tool};
use gotoku::web::Web;
use reqwest::Url;
use serde_json::{json, Value};

use crate::proto::Io;
use crate::sources::ReadPc;
use crate::Turn;

/// The allowed sites of this turn; "Always allow" on a card adds to them while it runs. Also the urls that may
/// be opened exactly as they are: the ones the user typed and the ones web_search returned (the model did not
/// put them together, so they carry nothing it read).
#[derive(Clone, Default)]
pub struct Sites(Arc<Mutex<Vec<String>>>, Arc<Mutex<HashSet<String>>>);

impl Sites {
    pub fn saw(&self, url: &str) {
        self.1.lock().unwrap().insert(url.into());
    }
    /// Remembers the urls written in something the user typed.
    pub fn saw_in(&self, text: &str) {
        for word in text.split(|c: char| !c.is_ascii() || c.is_ascii_whitespace() || "<>\"'`".contains(c)) {
            let Some(at) = word.find("https://").or_else(|| word.find("http://")) else { continue };
            self.saw(&word[at..]);
            self.saw(word[at..].trim_end_matches(['.', ',', ';', ':', '!', '?', ')', ']', '}']));
        }
    }
    pub fn seen(&self, url: &str) -> bool {
        self.1.lock().unwrap().contains(url)
    }

    /// Opens without asking: the address as given, or on an allowed site.
    pub fn open(&self, url: &str) -> bool {
        self.seen(url) || Url::parse(url).is_ok_and(|u| self.allows(&u).is_some())
    }

    pub fn add(&self, entries: impl IntoIterator<Item = String>) {
        self.0.lock().unwrap().extend(entries);
    }
    /// The entry that lets this url open without asking.
    pub fn allows(&self, url: &Url) -> Option<String> {
        self.0.lock().unwrap().iter().find(|e| covers(e, url)).cloned()
    }
}

/// The host "Always allow" is offered for: None for a url no entry could cover.
fn site(url: &Url) -> Option<&str> {
    let plain = url.scheme() == "https" && url.username().is_empty() && url.password().is_none() && url.port().is_none();
    url.host_str().filter(|_| plain).map(|h| h.strip_prefix("www.").unwrap_or(h))
}

fn covers(entry: &str, url: &Url) -> bool {
    let entry = entry.trim();
    let Ok(e) = Url::parse(&format!("https://{}", entry.strip_prefix("https://").unwrap_or(entry))) else { return false };
    if e.query().is_some() || e.fragment().is_some() || site(&e).is_none() || site(&e) != site(url) {
        return false;
    }
    let (want, path) = (e.path().trim_end_matches('/'), url.path());
    if want.is_empty() {
        return true;
    }
    // an encoded slash or backslash could climb out of the path on the server
    let lower = path.to_ascii_lowercase();
    !lower.contains("%2f") && !lower.contains("%5c") && path.strip_prefix(want).is_some_and(|r| r.is_empty() || r.starts_with('/'))
}

/// Why this address needs the user's eyes, whatever a reviewer would say: None when it looks plain.
/// `home`: the user's home folder.
pub fn suspicious(url: &str, home: &str) -> Option<String> {
    let Ok(u) = Url::parse(url.trim()) else { return Some("The address can't be read.".into()) };
    if u.scheme() != "https" {
        return Some("The address is not https.".into());
    }
    if !u.username().is_empty() || u.password().is_some() || u.port().is_some() {
        return Some("The address carries a user name or a port.".into());
    }
    let query = u.query().map_or(0, str::len);
    if query > 200 {
        return Some(format!("The address has a long query ({query} characters)."));
    }
    let run = url.split(|c: char| !c.is_ascii_alphanumeric()).map(str::len).max().unwrap_or(0);
    if run >= 48 {
        return Some(format!("The address has a long coded text ({run} characters)."));
    }
    let plain = decoded(url);
    let secret = ["sk-", "ghp_", "gho_", "ghs_", "github_pat_", "AKIA", "AIza", "xoxb-", "xoxp-", "eyJ", "token=", "password=", "secret=", "api_key=", "apikey="];
    if secret.iter().any(|s| plain.match_indices(s).any(|(i, _)| !plain[..i].ends_with(|c: char| c.is_ascii_alphanumeric()))) {
        return Some("The address looks like it holds a key or password.".into());
    }
    (home.len() > 1 && plain.contains(home)).then(|| "The address holds a path in your home folder.".into())
}

/// `%XX` read back, for the checks only.
fn decoded(s: &str) -> String {
    let mut out = Vec::new();
    let mut b = s.bytes();
    while let Some(c) = b.next() {
        if c != b'%' {
            out.push(c);
            continue;
        }
        let (h, l) = (b.next(), b.next());
        match h.zip(l).and_then(|(h, l)| Some((char::from(h).to_digit(16)? * 16 + char::from(l).to_digit(16)?) as u8)) {
            Some(x) => out.push(x),
            None => out.extend([Some(c), h, l].into_iter().flatten()),
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn url_of(args: &Value) -> Option<Url> {
    Url::parse(args["url"].as_str()?.trim()).ok()
}

/// Adds `web: {url, site, urls}` to an approval event that only opens pages: web_fetch (direct or
/// `agent.web_fetch`), or a run_shell line of plain curls ([`crate::shell::fetches`]), where the card
/// is about the first address that is not open already.
pub fn card_into(ev: &mut Value, sites: &Sites, name: &str, args: &Value) {
    let urls: Vec<String> = match name {
        "web_fetch" | "agent.web_fetch" => url_of(args).map(|u| u.to_string()).into_iter().collect(),
        "run_shell" | "agent.run_shell" => crate::shell::link_urls(args).into_iter().filter(|u| !sites.open(u)).collect(),
        _ => return,
    };
    let Some(u) = urls.first().and_then(|u| Url::parse(u).ok()) else { return };
    ev["web"] = json!({"url": u.as_str(), "site": site(&u), "urls": urls});
}

/// `web_fetch` that, once [`ReadPc`] is set, needs the user's OK for a url outside the allowed sites.
pub struct Fetch {
    pub tool: Box<dyn Tool<Turn>>,
    pub web: Arc<Web>,
    pub read: ReadPc,
    pub io: Io,
    /// Offers `raw` (code mode with a shell to pipe into; elsewhere the whole page would fill the context).
    pub raw: bool,
}

impl Fetch {
    /// Links written out in an opened page open as they are: the model did not put them together.
    fn saw_links(&self, out: &Output) {
        self.io.sites.saw_in(out.value["text"].as_str().unwrap_or_default());
    }
    fn allowed(&self, args: &Value) -> Option<String> {
        url_of(args).and_then(|u| self.io.sites.allows(&u))
    }
    fn as_given(&self, args: &Value) -> bool {
        args["url"].as_str().is_some_and(|u| self.io.sites.seen(u.trim()))
    }
}

#[async_trait]
impl Tool<Turn> for Fetch {
    fn schema(&self) -> Value {
        let mut s = self.tool.schema();
        if self.raw {
            let f = &mut s["function"];
            f["parameters"]["properties"]["raw"] = json!({"type": "boolean"});
            // The first sentence is all that run_code's function list shows.
            f["description"] = format!(
                "Fetch a page as a string, the whole body with raw: true (to pass to run_shell's stdin). {} \
                 In run_code the result is the string itself; raw: true returns the body as sent (HTML untouched, nothing cut, \
                 up to 1 MB), so return only what you need of it.",
                f["description"].as_str().unwrap_or_default()
            )
            .into();
        }
        s
    }
    fn needs_approval(&self, args: &Value) -> bool {
        self.read.load(Relaxed) && self.allowed(args).is_none() && !self.as_given(args)
    }
    async fn call(&self, t: &mut Turn, args: Value) -> Result<Output> {
        let raw = args["raw"] == true;
        if raw && !self.raw {
            bail!("raw is only for code mode");
        }
        let Some(entry) = self.allowed(&args).filter(|_| self.read.load(Relaxed)) else {
            if self.read.load(Relaxed) && self.as_given(&args) {
                crate::work::note_why(&self.io, json!({"by": "allowed", "note": "the address is as you wrote it, or as a search or a page gave it"}));
            }
            let out: Output = match raw {
                true => self.web.fetch_raw_within(req_str(&args, "url")?, |_| true).await?.into(),
                false => self.tool.call(t, args).await?,
            };
            self.saw_links(&out);
            return Ok(out);
        };
        crate::work::note_why(&self.io, json!({"by": "allowed", "note": format!("{entry} is on your allowed sites")}));
        // an open redirect on an allowed site must not carry the url's data on to another one
        let (url, follow) = (req_str(&args, "url")?, |u: &Url| self.io.sites.allows(u).is_some());
        let page = if raw { self.web.fetch_raw_within(url, follow).await } else { self.web.fetch_within(url, follow).await };
        let out = page?.into();
        self.saw_links(&out);
        Ok(out)
    }
}

/// `web_search` that remembers the addresses of its results (only those, not links inside their text).
pub struct Search {
    pub tool: Box<dyn Tool<Turn>>,
    pub io: Io,
}

#[async_trait]
impl Tool<Turn> for Search {
    fn schema(&self) -> Value {
        self.tool.schema()
    }
    fn result_chars(&self) -> usize {
        self.tool.result_chars()
    }
    fn needs_approval(&self, args: &Value) -> bool {
        self.tool.needs_approval(args)
    }
    async fn call(&self, t: &mut Turn, args: Value) -> Result<Output> {
        let out = self.tool.call(t, args).await?;
        for url in out.value["results"].as_array().into_iter().flatten().filter_map(|r| r["url"].as_str()) {
            self.io.sites.saw(url);
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ok(entry: &str, url: &str) -> bool {
        covers(entry, &Url::parse(url).unwrap())
    }

    #[test]
    fn a_host_covers_its_pages_only() {
        for u in ["https://docs.rs", "https://docs.rs/a/b?q=1#x", "https://www.docs.rs/a", "https://DOCS.rs/", "https://docs.rs:443/"] {
            assert!(ok("docs.rs", u), "{u}");
        }
        for u in ["http://docs.rs/", "https://x.docs.rs/", "https://docs.rs.evil.com/", "https://evil.com/docs.rs", "https://docs.rs:8443/",
                  "https://docs.rs@evil.com/", "https://me@docs.rs/", r"https://evil.com\@docs.rs/"] {
            assert!(!ok("docs.rs", u), "{u}");
        }
        assert!(ok("https://www.docs.rs/", "https://docs.rs/a"));
        for e in ["", " ", "/", "http://docs.rs", "docs.rs?x", "docs.rs:8443"] {
            assert!(!ok(e, "https://docs.rs/"), "{e}");
        }
    }

    #[test]
    fn a_path_covers_what_is_under_it() {
        for u in ["https://github.com/me", "https://github.com/me/", "https://github.com/me/x?y"] {
            assert!(ok("github.com/me/", u), "{u}");
        }
        for u in ["https://github.com/", "https://github.com/me2", "https://github.com/me/../you", "https://github.com/me/%2e%2e/you", "https://github.com/me/..%2Fyou"] {
            assert!(!ok("github.com/me", u), "{u}");
        }
    }

    #[test]
    fn asks_after_a_read_unless_allowed() {
        let web = Arc::new(Web::new(None, "t/0").unwrap());
        let io = Io::new(tokio::io::sink());
        let f = Fetch { tool: Box::new(gotoku::web::Fetch(Arc::clone(&web))), web, read: ReadPc::default(), io: io.clone(), raw: false };
        let docs = json!({"url": "https://docs.rs/x"});
        assert!(!f.needs_approval(&docs));
        f.read.store(true, Relaxed);
        assert!(f.needs_approval(&docs) && f.needs_approval(&json!({})));
        io.answer(json!({"id": "q1", "ok": true, "allow_site": "docs.rs"}));
        assert!(!f.needs_approval(&docs));
        assert!(f.needs_approval(&json!({"url": "https://evil.com/"})));
    }

    #[test]
    fn addresses_the_user_typed_open_as_they_are_only() {
        let s = Sites::default();
        s.saw_in("これ読んで（https://a.example/x?q=1）. and <http://b.example/>");
        for u in ["https://a.example/x?q=1", "http://b.example/"] {
            assert!(s.seen(u), "{u}");
        }
        for u in ["https://a.example/x?q=2", "https://a.example/x?q=1&d=secret", "https://a.example/"] {
            assert!(!s.seen(u), "{u}");
        }
    }

    #[test]
    fn odd_addresses_go_to_the_user() {
        let ok = |u: &str| suspicious(u, "/home/me").is_none();
        for u in ["https://api.github.com/repos/a/b/commits/0123456789abcdef0123456789abcdef01234567", "https://docs.rs/a?q=nest+hub", "https://x.example/task-list"] {
            assert!(ok(u), "{u}");
        }
        for u in ["http://docs.rs/", "https://a@x.example/", "https://x.example:8443/", "https://x.example/?d=aG9tZS9zZWl0YS8uY29uZmlnL2lyb3JpL3NldHRpbmdzLmpzb24gdG9rZW4",
                  "https://x.example/?k=sk-abc", "https://x.example/?token=1", "https://x.example/?p=%2Fhome%2Fme%2Fx", &format!("https://x.example/?q={}", "a-".repeat(101))] {
            assert!(!ok(u), "{u}");
        }
    }

    #[test]
    fn the_card_offers_the_site() {
        let card = |u: &str| {
            let mut ev = json!({});
            card_into(&mut ev, &Sites::default(), "agent.web_fetch", &json!({"url": u}));
            ev["web"].clone()
        };
        assert_eq!(card("https://www.docs.rs/a"), json!({"url": "https://www.docs.rs/a", "site": "docs.rs", "urls": ["https://www.docs.rs/a"]}));
        assert_eq!(card("http://docs.rs/a")["site"], Value::Null);
        assert_eq!(card("nope"), Value::Null);
    }
}
