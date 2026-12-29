//! Cookies: small texts that websites leave in the Browser, for example to know who has
//! logged in. The rules follow RFC 6265 and its successor. Stricter than usual: what a page
//! loads from other sites neither sends nor sets any.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::http::Url;

/// Endings under which anybody can have a name, such as `co.uk`; sorted. From
/// publicsuffix.org (Mozilla Public License 2.0), see `scripts/public_suffixes.py`.
static SUFFIXES: &str = include_str!("suffixes.txt");

/// Name and value of one cookie.
const MAX_SIZE: usize = 4096;
const MAX_PER_SITE: usize = 60;
const MAX_ALL: usize = 1500;
/// What is sent at once.
const MAX_HEADER: usize = 12 * 1024;
/// No longer than this, whatever the site says.
const MAX_AGE: u64 = 400 * 24 * 3600;

fn is_rule(rule: &str) -> bool {
    let (mut from, mut to) = (0, SUFFIXES.len());
    while from < to {
        let middle = (from + to) / 2;
        let start = SUFFIXES[..middle].rfind('\n').map_or(0, |i| i + 1);
        let end = SUFFIXES[middle..].find('\n').map_or(SUFFIXES.len(), |i| middle + i);
        match SUFFIXES[start..end].cmp(rule) {
            core::cmp::Ordering::Equal => return true,
            core::cmp::Ordering::Less => from = end + 1,
            core::cmp::Ordering::Greater => to = start,
        }
    }
    false
}

fn is_address(host: &str) -> bool {
    host.starts_with('[') || host.rsplit('.').next().is_some_and(|l| l.bytes().all(|b| b.is_ascii_digit()))
}

/// The part of a host name that belongs to one owner: `example.co.uk` for
/// `www.example.co.uk`. The name itself if it has no such part.
pub fn site(host: &str) -> &str {
    if is_address(host) {
        return host;
    }
    // From the longest ending on.
    let starts = core::iter::once(0).chain(host.match_indices('.').map(|(i, _)| i + 1));
    let mut before = None;
    for start in starts {
        let ending = &host[start..];
        if is_rule(&format!("!{ending}")) {
            return ending;
        }
        let above = ending.split_once('.').map(|(_, a)| a);
        if is_rule(ending) || above.is_none_or(|a| is_rule(&format!("*.{a}"))) {
            break;
        }
        before = Some(start);
    }
    before.map_or(host, |start| &host[start..])
}

fn is_public(domain: &str) -> bool {
    // Nobody owns it alone if one more name in front makes another site.
    !is_address(domain) && site(&format!("x.{domain}")) != domain && site(&format!("x.{domain}")).len() > domain.len()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SameSite {
    /// Also when another site leads here with a form.
    None,
    /// Also when a link on another site leads here.
    Lax,
    Strict,
}

/// Who wants something from the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum From {
    /// The site itself, or the user.
    Same,
    /// A link on another site.
    Link,
    /// A form on another site that sends data.
    Form,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Cookie {
    name: String,
    value: String,
    domain: String,
    /// Not for names below the domain.
    host_only: bool,
    path: String,
    secure: bool,
    /// Not for scripts.
    hidden: bool,
    same_site: SameSite,
    /// Seconds since 1970. `None`: until the computer is started again.
    expires: Option<u64>,
}

impl Cookie {
    fn same_place(&self, other: &Self) -> bool {
        (&self.name, &self.domain, &self.path, self.host_only) == (&other.name, &other.domain, &other.path, other.host_only)
    }

    fn ended(&self, now: u64) -> bool {
        self.expires.is_some_and(|e| e <= now)
    }

    fn is_for(&self, url: &Url) -> bool {
        let path = url.path.split('?').next().unwrap_or("/");
        let below = |rest: &str| self.path.ends_with('/') || rest.is_empty() || rest.starts_with('/');
        (if self.host_only { url.host == self.domain } else { is_below(&url.host, &self.domain) })
            && path.strip_prefix(self.path.as_str()).is_some_and(below)
            && (url.secure || !self.secure)
    }
}

/// Whether `host` is `domain` or a name below it.
fn is_below(host: &str, domain: &str) -> bool {
    host == domain || !is_address(host) && host.strip_suffix(domain).is_some_and(|h| h.ends_with('.'))
}

#[derive(Debug, Default)]
pub struct Jar {
    /// The oldest first.
    all: Vec<Cookie>,
    /// Changes since [`Jar::changes`] was last called. Ended ones are to be removed.
    changed: Vec<Cookie>,
}

impl Jar {
    /// Takes over a `Set-Cookie` line from the server at `url`.
    pub fn set(&mut self, url: &Url, line: &str, now: u64) {
        if let Some(cookie) = read(url, line, now) {
            // Whoever changes what is not encrypted must not replace what was.
            let protected = |c: &Cookie| c.secure && c.name == cookie.name && !c.ended(now)
                && (is_below(&c.domain, &cookie.domain) || is_below(&cookie.domain, &c.domain));
            if !url.secure && self.all.iter().any(protected) {
                return;
            }
            self.changed.retain(|c| !c.same_place(&cookie));
            self.changed.push(cookie.clone());
            self.put(cookie, now);
        }
    }

    fn put(&mut self, cookie: Cookie, now: u64) {
        let old = self.all.iter().position(|c| c.same_place(&cookie));
        self.all.retain(|c| !c.ended(now));
        if cookie.ended(now) {
            self.all.retain(|c| !c.same_place(&cookie));
            return;
        }
        if let Some(c) = old.and_then(|_| self.all.iter_mut().find(|c| c.same_place(&cookie))) {
            *c = cookie;
            return;
        }
        let owner = site(&cookie.domain).to_string();
        let mut own = self.all.iter().enumerate().filter(|(_, c)| site(&c.domain) == owner);
        let oldest = own.next().map(|(i, _)| i);
        let too_many = own.count() + 1 >= MAX_PER_SITE;
        if let Some(i) = oldest.filter(|_| too_many) {
            self.all.remove(i);
        } else if self.all.len() >= MAX_ALL {
            self.all.remove(0);
        }
        self.all.push(cookie);
    }

    /// The content of the `Cookie` line in a request; empty if there is nothing to say.
    pub fn header(&self, url: &Url, from: From, now: u64) -> String {
        self.text(url, now, |c| match from {
            From::Same => true,
            From::Link => c.same_site != SameSite::Strict,
            From::Form => c.same_site == SameSite::None,
        })
    }

    /// What the scripts of a page may see.
    pub fn for_scripts(&self, url: &Url, now: u64) -> String {
        self.text(url, now, |c| !c.hidden)
    }

    /// Like [`Self::set`], for a script of the page: it can neither make nor change what is
    /// not for scripts.
    pub fn set_by_script(&mut self, url: &Url, line: &str, now: u64) {
        let is_hidden = |c: &Cookie, other: &Cookie| c.hidden && c.name == other.name && !c.ended(now)
            && (is_below(&c.domain, &other.domain) || is_below(&other.domain, &c.domain));
        if read(url, line, now).is_some_and(|new| !new.hidden && !self.all.iter().any(|c| is_hidden(c, &new))) {
            self.set(url, line, now);
        }
    }

    fn text(&self, url: &Url, now: u64, wanted: impl Fn(&Cookie) -> bool) -> String {
        let mut found: Vec<&Cookie> = self.all.iter().filter(|c| c.is_for(url) && !c.ended(now) && wanted(c)).collect();
        found.sort_by_key(|c| core::cmp::Reverse(c.path.len()));
        let mut out = String::new();
        for c in found {
            if out.len() + c.name.len() + c.value.len() + 3 > MAX_HEADER {
                break;
            }
            if !out.is_empty() {
                out += "; ";
            }
            out += &c.name;
            out.push('=');
            out += &c.value;
        }
        out
    }

    /// The sites that have left something, sorted.
    pub fn sites(&self, now: u64) -> Vec<&str> {
        let mut sites: Vec<&str> = self.all.iter().filter(|c| !c.ended(now)).map(|c| site(&c.domain)).collect();
        sites.sort_unstable();
        sites.dedup();
        sites
    }

    /// `true` once after something was set.
    pub fn has_changes(&self) -> bool {
        !self.changed.is_empty()
    }

    /// Reads what [`Self::encode`] has written. `start`: when the computer was started; what
    /// was only meant to last until then is dropped. Keeps changes that were not saved yet.
    pub fn load(&mut self, text: &str, start: u64, now: u64) {
        self.all.clear();
        let mut lines = text.lines();
        // Clocks are not exact.
        let same_start = lines.next().and_then(|l| l.parse().ok()).is_some_and(|s: u64| s.abs_diff(start) < 10);
        for cookie in lines.filter_map(decode) {
            if (cookie.expires.is_some() || same_start) && !cookie.ended(now) && self.all.len() < MAX_ALL {
                self.all.push(cookie);
            }
        }
        for cookie in self.changed.clone() {
            self.put(cookie, now);
        }
    }

    /// Everything as text, which counts as saved from now on.
    pub fn encode(&mut self, start: u64) -> String {
        self.changed.clear();
        let mut out = format!("{start}\n");
        for c in &self.all {
            let same_site = match c.same_site {
                SameSite::None => 'n',
                SameSite::Lax => 'l',
                SameSite::Strict => 's',
            };
            let flags: String = [(c.host_only, 'o'), (c.secure, 'e'), (c.hidden, 'h'), (true, same_site)]
                .iter()
                .filter(|f| f.0)
                .map(|f| f.1)
                .collect();
            let expires = c.expires.map_or("-".into(), |e| e.to_string());
            out += &format!("{}\t{}\t{flags}\t{expires}\t{}\t{}\n", c.domain, c.path, c.name, c.value);
        }
        out
    }
}

fn decode(line: &str) -> Option<Cookie> {
    let mut parts = line.splitn(6, '\t');
    let (domain, path, flags) = (parts.next()?, parts.next()?, parts.next()?);
    let expires = match parts.next()? {
        "-" => None,
        e => Some(e.parse().ok()?),
    };
    Some(Cookie {
        name: parts.next()?.into(),
        value: parts.next()?.into(),
        domain: domain.into(),
        host_only: flags.contains('o'),
        path: path.into(),
        secure: flags.contains('e'),
        hidden: flags.contains('h'),
        same_site: match flags.chars().last()? {
            'n' => SameSite::None,
            's' => SameSite::Strict,
            _ => SameSite::Lax,
        },
        expires,
    })
}

fn read(url: &Url, line: &str, now: u64) -> Option<Cookie> {
    let mut parts = line.split(';');
    let (name, value) = parts.next()?.split_once('=')?;
    let (name, value) = (name.trim(), value.trim());
    if name.is_empty() || name.len() + value.len() > MAX_SIZE || line.contains(|c: char| c.is_control()) {
        return None;
    }
    let path = url.path.split('?').next().unwrap_or("/");
    let folder = path.rfind('/').filter(|i| *i > 0).map_or("/", |i| &path[..i]);
    let mut cookie = Cookie {
        name: name.into(),
        value: value.into(),
        domain: url.host.clone(),
        host_only: true,
        path: folder.into(),
        secure: false,
        hidden: false,
        same_site: SameSite::Lax,
        expires: None,
    };
    let mut age = None;
    for part in parts {
        let (key, value) = part.split_once('=').unwrap_or((part, ""));
        let value = value.trim();
        match key.trim().to_ascii_lowercase().as_str() {
            "domain" if !value.is_empty() => {
                let domain = value.strip_prefix('.').unwrap_or(value).to_ascii_lowercase();
                if domain == url.host && (is_address(&domain) || is_public(&domain)) {
                    cookie.host_only = true;
                } else if is_below(&url.host, &domain) && !is_public(&domain) {
                    (cookie.domain, cookie.host_only) = (domain, false);
                } else {
                    return None; // For somebody else, or for too many.
                }
            }
            "path" if value.starts_with('/') => cookie.path = value.into(),
            "secure" => cookie.secure = true,
            "httponly" => cookie.hidden = true,
            "samesite" => {
                cookie.same_site = match value.to_ascii_lowercase().as_str() {
                    "none" => SameSite::None,
                    "strict" => SameSite::Strict,
                    _ => SameSite::Lax,
                }
            }
            "max-age" => {
                if let Ok(seconds) = value.parse::<i64>() {
                    age = Some(seconds);
                }
            }
            "expires" => cookie.expires = date(value).or(cookie.expires),
            _ => {}
        }
    }
    if let Some(seconds) = age {
        cookie.expires = Some(if seconds <= 0 { 0 } else { now.saturating_add(seconds as u64) });
    }
    cookie.expires = cookie.expires.map(|e| e.min(now + MAX_AGE));
    let starts = |prefix: &str| cookie.name.get(..prefix.len()).is_some_and(|n| n.eq_ignore_ascii_case(prefix));
    let wrong = cookie.secure && !url.secure
        || cookie.same_site == SameSite::None && !cookie.secure
        || starts("__Secure-") && !cookie.secure
        || starts("__Host-") && !(cookie.secure && cookie.host_only && cookie.path == "/");
    (!wrong).then_some(cookie)
}

/// Reads a date however it is written, such as `Wed, 21 Oct 2026 07:28:00 GMT`.
fn date(text: &str) -> Option<u64> {
    const MONTHS: &str = "janfebmaraprmayjunjulaugsepoctnovdec";
    let (mut time, mut day, mut month, mut year) = (None, None, None, None);
    for word in text.split(|c: char| !(c.is_ascii_alphanumeric() || c == ':')).filter(|w| !w.is_empty()) {
        let number = word.parse::<u64>().ok();
        let mut clock = word.split(':').map(|p| p.parse::<u64>().ok());
        if let (None, Some(Some(h)), Some(Some(m)), Some(Some(s))) = (time, clock.next(), clock.next(), clock.next()) {
            time = Some((h, m, s));
        } else if let (None, Some(n @ 1..=31), true) = (day, number, word.len() <= 2) {
            day = Some(n);
        } else if let (None, None, Some(name)) = (month, number, word.get(..3)) {
            let at = MONTHS.find(&name.to_ascii_lowercase()).filter(|i| i % 3 == 0);
            month = at.map(|i| i as u64 / 3 + 1);
        } else if let (None, Some(n)) = (year, number) {
            year = Some(match n {
                70..=99 => n + 1900,
                0..=69 => n + 2000,
                n => n,
            });
        }
    }
    let ((h, m, s), day, month, year) = (time?, day?, month?, year?);
    if h > 23 || m > 59 || s > 59 || !(1601..=9999).contains(&year) {
        return None;
    }
    if year < 1970 {
        return Some(0);
    }
    let days = days_from_date(year, month, day);
    Some(days * 86_400 + h * 3600 + m * 60 + s)
}

/// Days since 1970 of a date from then on (month and day count from 1).
pub fn days_from_date(year: u64, month: u64, day: u64) -> u64 {
    // Years count from March on, so that the day more comes last.
    let (y, m) = if month > 2 { (year, month - 3) } else { (year - 1, month + 9) };
    (y * 365 + y / 4 - y / 100 + y / 400 + (m * 153 + 2) / 5 + day).saturating_sub(719_469)
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_800_000_000;

    fn url(text: &str) -> Url {
        Url::parse(text).unwrap()
    }

    fn jar(from: &str, lines: &[&str]) -> Jar {
        let mut jar = Jar::default();
        lines.iter().for_each(|l| jar.set(&url(from), l, NOW));
        jar
    }

    fn sent(jar: &Jar, to: &str) -> String {
        jar.header(&url(to), From::Same, NOW)
    }

    #[test]
    fn sites_have_one_owner() {
        for (host, owner) in [
            ("www.example.com", "example.com"), ("example.com", "example.com"), ("com", "com"),
            ("a.b.example.co.uk", "example.co.uk"), ("co.uk", "co.uk"), ("me.github.io", "me.github.io"),
            ("x.me.github.io", "me.github.io"), ("github.io", "github.io"), ("10.0.2.2", "10.0.2.2"), ("[fd00::1.2.3.4]", "[fd00::1.2.3.4]"), ("[::1]", "[::1]"),
            ("a.b.ck", "a.b.ck"), ("x.a.b.ck", "a.b.ck"), ("www.ck", "www.ck"), ("x.www.ck", "www.ck"),
            ("x.unknownending", "x.unknownending"), ("localhost", "localhost"),
        ] {
            assert_eq!(site(host), owner, "{host}");
        }
        for (domain, public) in [("com", true), ("co.uk", true), ("github.io", true), ("b.ck", true),
            ("www.ck", false), ("example.com", false), ("me.github.io", false), ("nonsense", true)] {
            assert_eq!(is_public(domain), public, "{domain}");
        }
    }

    #[test]
    fn only_to_whom_they_belong() {
        let j = jar("https://www.shop.com/a/b", &["own=1", "all=2; Domain=.shop.com; Path=/", "deep=3; path=/a/b"]);
        assert_eq!(sent(&j, "https://www.shop.com/a/b?x"), "deep=3; own=1; all=2");
        assert_eq!(sent(&j, "https://www.shop.com/a/c"), "own=1; all=2");
        assert_eq!(sent(&j, "https://www.shop.com/ab"), "all=2");
        assert_eq!(sent(&j, "https://shop.com/a/b"), "all=2");
        assert_eq!(sent(&j, "https://x.shop.com/a/b"), "all=2");
        for other in ["https://evilshop.com/", "https://shop.com.evil.net/a", "https://com/"] {
            assert_eq!(sent(&j, other), "");
        }
        for domain in ["com", "other.com", "x.www.shop.com", "hop.com"] {
            assert!(jar("https://www.shop.com/", &[&format!("a=1; domain={domain}")]).all.is_empty(), "{domain}");
        }
        assert!(jar("https://me.github.io/", &["a=1; domain=github.io"]).all.is_empty());
        let ip = jar("http://10.0.2.2/", &["a=1; domain=10.0.2.2"]);
        assert_eq!((sent(&ip, "http://10.0.2.2/").as_str(), sent(&ip, "http://1.10.0.2.2/").as_str()), ("a=1", ""));
        assert!(jar("http://10.0.2.2/", &["a=1; domain=2.2"]).all.is_empty());
    }

    #[test]
    fn secure_ones_stay_encrypted() {
        let mut j = jar("https://a.com/", &["s=1; Secure; Path=/", "p=2"]);
        assert_eq!(sent(&j, "http://a.com/"), "p=2");
        j.set(&url("http://a.com/"), "s=evil; path=/", NOW);
        j.set(&url("http://x.a.com/"), "s=evil; path=/; domain=a.com", NOW);
        j.set(&url("http://a.com/"), "t=1; secure", NOW);
        assert_eq!(sent(&j, "https://a.com/"), "s=1; p=2");
        let bad = ["__Secure-a=1", "__Host-a=1; secure", "__host-a=1; secure; path=/; domain=a.com", "a=1; samesite=none"];
        assert!(jar("https://a.com/b/c", &bad).all.is_empty());
        assert_eq!(jar("https://a.com/b/c", &["__Host-a=1; secure; path=/"]).all.len(), 1);
    }

    #[test]
    fn other_sites_cannot_use_them() {
        let j = jar("https://a.com/", &["s=1; SameSite=Strict", "l=2; SameSite=Lax", "d=3", "n=4; SameSite=None; Secure"]);
        let header = |from| j.header(&url("https://a.com/"), from, NOW);
        assert_eq!(header(From::Same), "s=1; l=2; d=3; n=4");
        assert_eq!(header(From::Link), "l=2; d=3; n=4");
        assert_eq!(header(From::Form), "n=4");
    }

    #[test]
    fn they_end() {
        let mut j = jar("https://a.com/", &["a=1; Max-Age=100", "b=2", "c=3; Expires=Wed, 21 Oct 2099 07:28:00 GMT",
            "d=4; max-age=5; expires=Wed, 21 Oct 1999 07:28:00 GMT", "e=5; expires=nonsense"]);
        assert_eq!(sent(&j, "https://a.com/"), "a=1; b=2; c=3; d=4; e=5");
        assert_eq!(j.header(&url("https://a.com/"), From::Same, NOW + 100), "b=2; c=3; e=5");
        assert_eq!(j.header(&url("https://a.com/"), From::Same, NOW + MAX_AGE), "b=2; e=5");
        j.set(&url("https://a.com/"), "b=; max-age=0", NOW);
        j.set(&url("https://a.com/"), "a=new", NOW);
        assert_eq!(sent(&j, "https://a.com/"), "a=new; c=3; d=4; e=5");
    }

    #[test]
    fn dates() {
        for text in ["Wed, 21 Oct 2026 07:28:00 GMT", "Wed, 21-Oct-26 07:28:00 GMT", "Wed Oct 21 07:28:00 2026"] {
            assert_eq!(date(text), Some(1_792_567_680), "{text}");
        }
        assert_eq!(date("Thu, 01 Jan 1970 00:00:01 GMT"), Some(1));
        assert_eq!(date("Mon, 01 Jan 1601 00:00:00 GMT"), Some(0));
        assert_eq!(date("Tue, 29 Feb 2028 00:00:00 GMT"), Some(1_835_395_200));
        for bad in ["", "0", "x 99:00:00 1 Jan 2020", "1 Jan 2020", "é 1 2 3"] {
            assert_eq!(date(bad), None, "{bad}");
        }
    }

    #[test]
    fn saved_and_loaded() {
        let mut j = jar("https://a.com/", &["a=1; max-age=100; secure; httponly; samesite=strict", "b=x=\"y\" z; domain=a.com"]);
        assert!(j.has_changes());
        let text = j.encode(1000);
        assert!(!j.has_changes());
        let mut same = Jar::default();
        same.load(&text, 1003, NOW);
        assert_eq!(same.all, j.all);
        same.load(&text, 2000, NOW);
        assert_eq!(sent(&same, "https://a.com/"), "a=1");
        // Another window has removed one and added another.
        let mut other = Jar::default();
        other.load(&text, 1000, NOW);
        other.set(&url("https://a.com/"), "a=; max-age=0", NOW);
        other.set(&url("https://a.com/"), "c=3", NOW);
        j.set(&url("https://a.com/"), "d=4", NOW);
        other.load(&j.encode(1000), 1000, NOW);
        assert_eq!(sent(&other, "https://a.com/"), "b=x=\"y\" z; d=4; c=3");
        for bad in ["", "x", "1000\na\tb", "1000\n\t\t\t\t\t", "\u{0}\n\n\n"] {
            Jar::default().load(bad, 1000, NOW);
        }
    }

    #[test]
    fn nobody_can_fill_it() {
        let mut j = jar("https://good.com/", &["keep=1"]);
        for i in 0..200 {
            j.set(&url("https://bad.com/"), &format!("n{i}=1"), NOW);
        }
        assert_eq!(j.all.len(), MAX_PER_SITE + 1);
        assert!(sent(&j, "https://bad.com/").ends_with("n199=1"));
        assert_eq!(sent(&j, "https://good.com/"), "keep=1");
        let long = "x".repeat(MAX_SIZE);
        for bad in [&format!("a={long}"), "=1", "novalue", "a=1\tb", "a=1\r\nX: y", ""] {
            j.set(&url("https://new.com/"), bad, NOW);
        }
        assert_eq!(sent(&j, "https://new.com/"), "");
        for i in 0..20 {
            j.set(&url("https://big.com/"), &format!("n{i}={}", &long[..4000]), NOW);
        }
        assert!(sent(&j, "https://big.com/").len() <= MAX_HEADER);
        assert_eq!(j.sites(NOW), ["bad.com", "big.com", "good.com"]);
    }

    #[test]
    fn scripts() {
        let mut j = Jar::default();
        let page = url("https://a.com/");
        j.set(&page, "id=secret; HttpOnly", NOW);
        j.set(&page, "theme=dark", NOW);
        assert_eq!(j.for_scripts(&page, NOW), "theme=dark");
        for line in ["id=mine", "id=mine; path=/x", "id=; max-age=0", "new=1; HttpOnly"] {
            j.set_by_script(&page, line, NOW);
        }
        j.set_by_script(&page, "theme=light", NOW);
        j.set_by_script(&page, "x=1; domain=b.com", NOW);
        assert_eq!((sent(&j, "https://a.com/x"), j.for_scripts(&page, NOW)), ("id=secret; theme=light".into(), "theme=light".into()));
        j.set_by_script(&page, "theme=; max-age=0", NOW);
        assert_eq!(j.for_scripts(&page, NOW), "");
    }
}
