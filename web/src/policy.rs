//! `Content-Security-Policy`: what a page says it needs. If somebody manages to put something
//! of their own into the page, it then does not run and has nowhere to go.

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;

use sha2::Digest;

use crate::Document;

/// What is loaded, or where something goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Script,
    Style,
    Picture,
    /// What scripts ask for.
    Connect,
    Media,
    Frame,
    /// Where a form is sent.
    Form,
    /// `<base>`
    Base,
    /// Which pages may show this one within them.
    Around,
}

impl Kind {
    /// The first of these that a policy has counts.
    fn names(self) -> &'static [&'static str] {
        match self {
            Self::Script => &["script-src-elem", "script-src", "default-src"],
            Self::Style => &["style-src-elem", "style-src", "default-src"],
            Self::Picture => &["img-src", "default-src"],
            Self::Connect => &["connect-src", "default-src"],
            Self::Media => &["media-src", "default-src"],
            Self::Frame => &["frame-src", "child-src", "default-src"],
            Self::Form => &["form-action"],
            Self::Base => &["base-uri"],
            Self::Around => &["frame-ancestors"],
        }
    }
}

/// Text in the page itself that is to run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Inline {
    Script,
    /// `onclick="..."` and links with `javascript:`.
    Handler,
    /// Text that a script makes and runs.
    Eval,
}

/// Longer policies are cut off; what is missing then only forbids less.
const MAX_SOURCES: usize = 2000;

#[derive(Debug, Clone, Default)]
pub struct Policy {
    /// All of them must allow something.
    all: Vec<BTreeMap<String, Vec<String>>>,
    /// Address of the page.
    own: String,
}

/// Scheme, host, port and path. Addresses are written as `Url` writes them.
fn parts(address: &str) -> (&str, &str, &str, &str) {
    let is_scheme = |s: &str| s.bytes().all(|b| b.is_ascii_alphanumeric() || b"+-.".contains(&b));
    // Only split on `://` if what precedes it is a scheme, so `data:...http://...` keeps `data`.
    let Some((scheme, rest)) = address.split_once("://").filter(|(s, _)| is_scheme(s)) else {
        return (address.split(':').next().unwrap_or(""), "", "", "");
    };
    let (place, path) = rest.split_at(rest.find(['/', '?', '#']).unwrap_or(rest.len()));
    let path = &path[..path.find(['?', '#']).unwrap_or(path.len())];
    let usual = if matches!(scheme, "https" | "wss") { "443" } else { "80" };
    let (host, port) = match place.rsplit_once(':') {
        Some((host, port)) if !port.ends_with(']') => (host, port),
        _ => (place, usual),
    };
    (scheme, host, port, path)
}

/// Whether a scheme stands for another: also for its encrypted form.
fn covers(said: &str, scheme: &str) -> bool {
    said.eq_ignore_ascii_case(scheme)
        || match said.to_ascii_lowercase().as_str() {
            "http" => matches!(scheme, "https" | "ws" | "wss"),
            "https" | "ws" => scheme == "wss",
            _ => false,
        }
}

impl Policy {
    /// `said`: the values of all headers with this name, separated by commas.
    pub fn new(said: &str, own: &str) -> Self {
        let mut policy = Self { all: Vec::new(), own: own.into() };
        policy.add(said, &[]);
        policy
    }

    /// With what the page itself says in its head.
    pub fn with_page(mut self, doc: &Document) -> Self {
        for n in (0..doc.nodes.len()).filter(|n| doc.tag(*n) == "meta" && doc.is_inside(*n, "body").is_none()) {
            if doc.attr(n, "http-equiv").is_some_and(|h| h.eq_ignore_ascii_case("content-security-policy")) {
                // There it can say nothing about pages around it.
                self.add(doc.attr(n, "content").unwrap_or(""), &["frame-ancestors"]);
            }
        }
        self
    }

    fn add(&mut self, said: &str, without: &[&str]) {
        let mut left = MAX_SOURCES;
        for one in said.split(',').take(20) {
            let mut rules = BTreeMap::new();
            for rule in one.split(';') {
                let mut words = rule.split_ascii_whitespace();
                let Some(name) = words.next().map(str::to_ascii_lowercase).filter(|n| !without.contains(&n.as_str())) else { continue };
                let sources: Vec<String> = words.take(left).map(String::from).collect();
                left -= sources.len();
                // If it is said twice, the first counts.
                rules.entry(name).or_insert(sources);
            }
            if !rules.is_empty() {
                self.all.push(rules);
            }
        }
    }

    /// Whether it says anything about this.
    pub fn speaks_of(&self, what: Kind) -> bool {
        self.rules(what.names()).next().is_some()
    }

    /// All that is said by the header and in the head of the page, for what is made with it.
    pub fn text_with_page(said: &str, doc: &Document) -> String {
        let metas = (0..doc.nodes.len()).filter(|n| doc.tag(*n) == "meta" && doc.is_inside(*n, "body").is_none());
        let is_policy = |n: &usize| doc.attr(*n, "http-equiv").is_some_and(|h| h.eq_ignore_ascii_case("content-security-policy"));
        metas.filter(is_policy).fold(said.into(), |all: String, n| all + "," + doc.attr(n, "content").unwrap_or(""))
    }

    pub fn is_empty(&self) -> bool {
        self.all.is_empty()
    }

    fn rules<'a>(&'a self, names: &'a [&str]) -> impl Iterator<Item = &'a Vec<String>> {
        self.all.iter().filter_map(|p| names.iter().find_map(|n| p.get(*n)))
    }

    /// `nonce`: what the element has under this name. `moved`: a server sent it there, so
    /// that the page must not find out the path.
    pub fn allows(&self, what: Kind, address: &str, nonce: &str, moved: bool) -> bool {
        self.rules(what.names()).all(|sources| {
            if matches!(what, Kind::Script | Kind::Style) && has_nonce(sources, nonce) {
                return true;
            }
            !(what == Kind::Script && is_strict(sources)) && sources.iter().any(|s| self.fits(s, address, moved))
        })
    }

    /// Whether a script that another script adds may be loaded from anywhere.
    pub fn trusts_added(&self) -> bool {
        self.rules(Kind::Script.names()).all(|s| is_strict(s))
    }

    /// Whether a script may load a module. `trusted`: that script was allowed for its nonce,
    /// which then also counts for what it loads.
    pub fn allows_import(&self, address: &str, trusted: bool) -> bool {
        self.rules(Kind::Script.names()).all(|s| {
            is_strict(s) || s.iter().any(|s| trusted && quoted(s, "nonce-").is_some() || self.fits(s, address, false))
        })
    }

    /// Whether the nonce of a script is that of the policy: everywhere where one is said.
    pub fn knows_nonce(&self, nonce: &str) -> bool {
        let mut said = self.rules(Kind::Script.names()).filter(|s| s.iter().any(|s| quoted(s, "nonce-").is_some())).peekable();
        said.peek().is_some() && said.all(|s| has_nonce(s, nonce))
    }

    pub fn allows_text(&self, what: Inline, text: &str, nonce: &str) -> bool {
        let names: &[&str] = match what {
            Inline::Script => Kind::Script.names(),
            Inline::Handler => &["script-src-attr", "script-src", "default-src"],
            Inline::Eval => &["script-src", "default-src"],
        };
        self.rules(names).all(|sources| {
            let has = |word: &str| sources.iter().any(|s| s.eq_ignore_ascii_case(word));
            match what {
                Inline::Eval => return has("'unsafe-eval'"),
                Inline::Script if has_nonce(sources, nonce) => return true,
                _ => {}
            }
            let is_exact = |s: &String| hash(s).is_some() || quoted(s, "nonce-").is_some();
            let mut hashes = sources.iter().filter(|_| what == Inline::Script || has("'unsafe-hashes'")).filter_map(|s| hash(s));
            // Those who understand the exact ways are not to use the old one.
            has("'unsafe-inline'") && !sources.iter().any(is_exact) && !is_strict(sources) || hashes.any(|(kind, value)| sum(kind, text) == value)
        })
    }

    fn fits(&self, source: &str, address: &str, moved: bool) -> bool {
        let own = parts(&self.own);
        let (scheme, host, port, path) = parts(address);
        let is_web = matches!(scheme, "http" | "https" | "ws" | "wss");
        if source == "*" {
            return is_web;
        }
        if source.eq_ignore_ascii_case("'self'") {
            let upgraded = matches!(scheme, "https" | "wss") && (own.2, port) == ("80", "443");
            return is_web && !host.is_empty() && own.1 == host && covers(own.0, scheme) && (own.2 == port || upgraded);
        }
        if source.starts_with('\'') {
            return false;
        }
        if let Some(said) = source.strip_suffix(':') {
            return covers(said, scheme);
        }
        let (said, rest) = source.split_once("://").unwrap_or((own.0, source));
        if !covers(said, scheme) {
            return false;
        }
        let (place, wanted) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
        let (name, number) = match place.rsplit_once(':') {
            Some((name, number)) if !number.ends_with(']') => (name, Some(number)),
            _ => (place, None),
        };
        let name = name.to_ascii_lowercase();
        let place_fits = match name.strip_prefix('*') {
            Some("") => true,
            Some(end) => end.starts_with('.') && host.len() > end.len() && host.ends_with(end),
            None => name == host,
        };
        let usual = if matches!(scheme, "https" | "wss") { "443" } else { "80" };
        let port_fits = match number {
            Some("*") => true,
            Some(n) => n == port || (n, port) == ("80", "443"),
            None => port == usual,
        };
        let wanted = &wanted[..wanted.find(['?', '#']).unwrap_or(wanted.len())];
        let path_fits = moved || wanted.is_empty() || if wanted.ends_with('/') { path.starts_with(wanted) } else { path == wanted };
        place_fits && port_fits && path_fits
    }
}

/// What stands in quotes after this word.
fn quoted<'a>(source: &'a str, word: &str) -> Option<&'a str> {
    let inside = source.strip_prefix('\'')?.strip_suffix('\'')?;
    inside.get(..word.len())?.eq_ignore_ascii_case(word).then(|| &inside[word.len()..])
}

fn has_nonce(sources: &[String], nonce: &str) -> bool {
    !nonce.is_empty() && sources.iter().any(|s| quoted(s, "nonce-") == Some(nonce))
}

fn is_strict(sources: &[String]) -> bool {
    sources.iter().any(|s| s.eq_ignore_ascii_case("'strict-dynamic'"))
}

fn hash(source: &str) -> Option<(u32, String)> {
    let kind = [256, 384, 512].into_iter().find(|k| quoted(source, &alloc::format!("sha{k}-")).is_some())?;
    Some((kind, source[8..source.len() - 1].replace('-', "+").replace('_', "/")))
}

/// The sum of a text, written as in policies.
fn sum(kind: u32, text: &str) -> String {
    crate::base64(&match kind {
        256 => sha2::Sha256::digest(text).to_vec(),
        384 => sha2::Sha384::digest(text).to_vec(),
        _ => sha2::Sha512::digest(text).to_vec(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: &str = "https://a.com/dir/page";

    fn allows(said: &str, what: Kind, address: &str) -> bool {
        Policy::new(said, PAGE).allows(what, address, "", false)
    }

    #[test]
    fn where_things_come_from() {
        for (source, address, result) in [
            ("'self'", "https://a.com/x.png", true),
            ("'self'", "https://b.a.com/x.png", false),
            ("'self'", "http://a.com/x.png", false),
            ("'self'", "https://a.com:444/x.png", false),
            ("'none'", "https://a.com/x.png", false),
            ("", "https://a.com/x.png", false),
            ("*", "http://c.org/x.png", true),
            ("*", "data:image/png,x", false),
            ("data:", "data:image/png,x", true),
            ("data:", "data:image/svg+xml,<svg xmlns='http://www.w3.org/2000/svg'/>", true),
            ("'self'", "data:image/svg+xml,<svg xmlns='http://www.w3.org/2000/svg'/>", false),
            ("*", "data:image/svg+xml,<svg xmlns='http://www.w3.org/2000/svg'/>", false),
            ("http:", "data:image/svg+xml,<svg xmlns='http://www.w3.org/2000/svg'/>", false),
            ("https:", "https://c.org/", true),
            ("http:", "https://c.org/", true),
            ("https:", "http://c.org/", false),
            ("c.org", "https://c.org/any", true),
            ("c.org", "http://c.org/any", false),
            ("c.org", "https://c.org:8443/any", false),
            ("c.org:*", "https://c.org:8443/any", true),
            ("c.org:8443", "https://c.org:8443/any", true),
            ("http://c.org", "https://c.org/", true),
            ("*.c.org", "https://x.y.c.org/", true),
            ("*.c.org", "https://c.org/", false),
            ("*.c.org", "https://evilc.org/", false),
            ("https://C.org/js/", "https://c.org/js/a.js?b", true),
            ("https://c.org/js/", "https://c.org/other/a.js", false),
            ("https://c.org/a.js", "https://c.org/a.js?v=2", true),
            ("https://c.org/a.js", "https://c.org/a.jsx", false),
            ("https://c.org", "wss://c.org/live", true),
            ("[::1]:80", "https://[::1]/", true),
        ] {
            assert_eq!(allows(&alloc::format!("img-src {source}"), Kind::Picture, address), result, "{source} {address}");
        }
        let policy = Policy::new("img-src https://c.org/a.png", PAGE);
        assert!(policy.allows(Kind::Picture, "https://c.org/b.png", "", true));
    }

    #[test]
    fn which_rule_counts() {
        let said = "default-src 'none'; IMG-SRC b.com; script-src c.com; img-src *";
        assert!(allows(said, Kind::Picture, "https://b.com/") && !allows(said, Kind::Picture, "https://c.com/"));
        assert!(allows(said, Kind::Script, "https://c.com/") && !allows(said, Kind::Connect, "https://c.com/"));
        // These do not follow `default-src`.
        assert!(allows(said, Kind::Form, "https://x.com/") && allows(said, Kind::Base, "https://x.com/"));
        // Two policies: both must agree.
        assert!(!allows("img-src b.com c.com, img-src c.com", Kind::Picture, "https://b.com/"));
        assert!(allows("img-src b.com c.com, img-src c.com", Kind::Picture, "https://c.com/"));
        assert!(allows("", Kind::Script, "https://b.com/") && Policy::new(" ; ,", PAGE).is_empty());
        let page = Document::parse("<head><meta http-equiv=Content-Security-Policy content=\"img-src 'self'; frame-ancestors 'none'\"></head><body><meta http-equiv=content-security-policy content=\"default-src 'none'\">");
        let policy = Policy::new("", PAGE).with_page(&page);
        assert!(!policy.allows(Kind::Picture, "https://b.com/", "", false) && policy.allows(Kind::Script, "https://b.com/", "", false));
        assert!(policy.allows(Kind::Around, "https://b.com/", "", false));
        for page in ["", "<title>x</title>", "<!doctype html><html>", "<link rel=x>"] {
            let page = Document::parse(&alloc::format!("{page}<meta http-equiv=content-security-policy content=\"img-src 'self'\"><p>x"));
            assert!(!Policy::new("", PAGE).with_page(&page).allows(Kind::Picture, "https://b.com/", "", false));
        }
    }

    #[test]
    fn scripts_in_the_page() {
        let text = |said: &str, what, text: &str, nonce: &str| Policy::new(said, PAGE).allows_text(what, text, nonce);
        assert!(text("img-src *", Inline::Script, "x", "") && text("img-src *", Inline::Eval, "x", ""));
        assert!(!text("script-src *", Inline::Script, "x", "") && !text("default-src *", Inline::Handler, "x", ""));
        assert!(text("script-src 'unsafe-inline'", Inline::Script, "x", "") && !text("script-src 'unsafe-inline'", Inline::Eval, "x", ""));
        assert!(text("script-src 'unsafe-eval'", Inline::Eval, "x", ""));
        let nonce = "script-src 'nonce-aB1' 'unsafe-inline'";
        assert!(text(nonce, Inline::Script, "x", "aB1") && !text(nonce, Inline::Script, "x", "") && !text(nonce, Inline::Script, "x", "ab1"));
        assert!(!text(nonce, Inline::Handler, "x", "aB1"));
        // From the standard, and one from `openssl dgst -sha384 -binary | base64`.
        let sums = "script-src 'sha256-qznLcsROx4GACP2dm0UCKCzCG+HiZ1guq6ZZDob/Tng=' 'sha384-H8BRh8j48O9oYatfu5AZzq6A9RINhZO5H16dQZngK7T62em8MUt1FLm52t+eX6xO'";
        assert!(text(sums, Inline::Script, "alert('Hello, world.');", "") && !text(sums, Inline::Script, "alert('Hello, world!');", ""));
        assert!(!text(sums, Inline::Handler, "alert('Hello, world.');", ""));
        assert!(text(&sums.replace("src", "src 'unsafe-hashes'"), Inline::Handler, "alert('Hello, world.');", ""));
        let strict = Policy::new("script-src 'strict-dynamic' 'nonce-n' https: 'self'", PAGE);
        assert!(strict.trusts_added() && !strict.allows(Kind::Script, "https://a.com/x.js", "", false));
        assert!(strict.allows(Kind::Script, "https://b.com/x.js", "n", false));
        let own = Policy::new("script-src 'self'", PAGE);
        assert!(!own.trusts_added() && own.allows_import("https://a.com/m.js", false) && !own.allows_import("https://b.com/m.js", true));
        assert!(strict.allows_import("https://b.com/m.js", false));
        // Allowed for another reason, a made-up nonce means nothing.
        assert!(strict.knows_nonce("n") && !strict.knows_nonce("m") && !strict.knows_nonce("") && !own.knows_nonce("n"));
        assert!(!Policy::new("script-src 'nonce-n', script-src 'nonce-m'", PAGE).knows_nonce("n"));
        let nonce = Policy::new("script-src 'nonce-n' 'sha256-x'", PAGE);
        assert!(nonce.allows_import("https://b.com/m.js", true) && !nonce.allows_import("https://b.com/m.js", false));
    }

    #[test]
    fn strange_policies() {
        for said in ["'", "''", "'sha256-'", "'sha256-é'", "'nonce-'", ":", "://", "*:", "a:b:c", "é", "'é'", "/", "*.", "https://", "[", "]:"] {
            let policy = Policy::new(&alloc::format!("default-src {said}; script-src-elem {said}"), PAGE);
            for address in ["", ":", "https://", "https://a.com:/", "x", "https://é/é"] {
                policy.allows(Kind::Script, address, "é", false);
                policy.allows(Kind::Picture, address, "", true);
            }
            policy.allows_text(Inline::Script, "é", "");
        }
    }
}
