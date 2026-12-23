//! web_fetch and the sites it may open without asking once the conversation has read from this PC.
//!
//! An entry is a host (`docs.rs`: every page there) or a host with a path (`github.com/me`: that page and
//! everything under it). Subdomains are other sites, except `www.`. Only plain https urls count.

use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, Mutex};

use anyhow::Result;
use async_trait::async_trait;
use gotoku::tool::{req_str, Output, Tool};
use gotoku::web::Web;
use reqwest::Url;
use serde_json::{json, Value};

use crate::proto::Io;
use crate::sources::ReadPc;
use crate::Turn;

/// The allowed sites of this turn; "Always allow" on a card adds to them while it runs.
#[derive(Clone, Default)]
pub struct Sites(Arc<Mutex<Vec<String>>>);

impl Sites {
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

fn url_of(args: &Value) -> Option<Url> {
    Url::parse(args["url"].as_str()?.trim()).ok()
}

/// Adds `web: {url, site}` to an approval event for web_fetch (direct or `agent.web_fetch`).
pub fn card_into(ev: &mut Value, name: &str, args: &Value) {
    if let Some(u) = url_of(args).filter(|_| matches!(name, "web_fetch" | "agent.web_fetch")) {
        ev["web"] = json!({"url": u.as_str(), "site": site(&u)});
    }
}

/// `web_fetch` that, once [`ReadPc`] is set, needs the user's OK for a url outside the allowed sites.
pub struct Fetch {
    pub tool: Box<dyn Tool<Turn>>,
    pub web: Arc<Web>,
    pub read: ReadPc,
    pub io: Io,
}

impl Fetch {
    fn allowed(&self, args: &Value) -> Option<String> {
        url_of(args).and_then(|u| self.io.sites.allows(&u))
    }
}

#[async_trait]
impl Tool<Turn> for Fetch {
    fn schema(&self) -> Value {
        self.tool.schema()
    }
    fn needs_approval(&self, args: &Value) -> bool {
        self.read.load(Relaxed) && self.allowed(args).is_none()
    }
    async fn call(&self, t: &mut Turn, args: Value) -> Result<Output> {
        let Some(entry) = self.allowed(&args).filter(|_| self.read.load(Relaxed)) else {
            return self.tool.call(t, args).await;
        };
        crate::work::note_why(&self.io, json!({"by": "allowed", "note": format!("{entry} is on your allowed sites")}));
        // an open redirect on an allowed site must not carry the url's data on to another one
        Ok(self.web.fetch_within(req_str(&args, "url")?, |u| self.io.sites.allows(u).is_some()).await?.into())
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
        let f = Fetch { tool: Box::new(gotoku::web::Fetch(Arc::clone(&web))), web, read: ReadPc::default(), io: io.clone() };
        let docs = json!({"url": "https://docs.rs/x"});
        assert!(!f.needs_approval(&docs));
        f.read.store(true, Relaxed);
        assert!(f.needs_approval(&docs) && f.needs_approval(&json!({})));
        io.answer(json!({"id": "q1", "ok": true, "allow_site": "docs.rs"}));
        assert!(!f.needs_approval(&docs));
        assert!(f.needs_approval(&json!({"url": "https://evil.com/"})));
    }

    #[test]
    fn the_card_offers_the_site() {
        let card = |u: &str| {
            let mut ev = json!({});
            card_into(&mut ev, "agent.web_fetch", &json!({"url": u}));
            ev["web"].clone()
        };
        assert_eq!(card("https://www.docs.rs/a"), json!({"url": "https://www.docs.rs/a", "site": "docs.rs"}));
        assert_eq!(card("http://docs.rs/a")["site"], Value::Null);
        assert_eq!(card("nope"), Value::Null);
    }
}
