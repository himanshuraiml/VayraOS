//! What the Browser keeps for the user: bookmarks, visited pages and passwords. Each is a
//! text file with an entry on every line. Titles and names come from strangers, so what
//! would end a line or a part of it is taken out or written differently.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

const MAX_BOOKMARKS: usize = 500;
const MAX_PASSWORDS: usize = 500;
/// Visits that are kept when the list is shortened.
pub const KEPT_VISITS: usize = 1000;
const MAX_TITLE: usize = 120;

/// Without what would end a line or a part of it.
fn plain(text: &str, most: usize) -> String {
    text.chars().map(|c| if c.is_control() { ' ' } else { c }).take(most).collect::<String>().trim().to_string()
}

/// For texts that must stay as they are, such as passwords.
fn escape(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            c => out.push(c),
        }
    }
    out
}

fn unescape(text: &str) -> String {
    let mut out = String::new();
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        out.push(match c {
            '\\' => match chars.next() {
                Some('t') => '\t',
                Some('n') => '\n',
                Some('r') => '\r',
                Some(c) => c,
                None => break,
            },
            c => c,
        });
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bookmark {
    pub address: String,
    pub title: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Bookmarks(pub Vec<Bookmark>);

impl Bookmarks {
    pub fn read(text: &str) -> Self {
        let entry = |l: &str| l.split_once('\t').map(|(a, t)| Bookmark { address: a.into(), title: t.into() });
        Self(text.lines().filter_map(entry).take(MAX_BOOKMARKS).collect())
    }

    pub fn write(&self) -> String {
        self.0.iter().map(|b| format!("{}\t{}\n", b.address, b.title)).collect()
    }

    pub fn has(&self, address: &str) -> bool {
        self.0.iter().any(|b| b.address == address)
    }

    pub fn remove(&mut self, address: &str) {
        self.0.retain(|b| b.address != address);
    }

    /// `false` if there are too many.
    pub fn add(&mut self, address: &str, title: &str) -> bool {
        let address = plain(address, usize::MAX);
        if self.has(&address) {
            return true;
        }
        if self.0.len() >= MAX_BOOKMARKS {
            return false;
        }
        self.0.push(Bookmark { address, title: plain(title, MAX_TITLE) });
        true
    }
}

/// A page that was looked at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Visited {
    /// Seconds since 1970.
    pub at: u64,
    pub address: String,
    pub title: String,
}

impl Visited {
    pub fn write(&self) -> String {
        format!("{}\t{}\t{}\n", self.at, plain(&self.address, usize::MAX), plain(&self.title, MAX_TITLE))
    }

    fn read(line: &str) -> Option<Self> {
        let mut parts = line.splitn(3, '\t');
        Some(Self { at: parts.next()?.parse().ok()?, address: parts.next()?.into(), title: parts.next()?.into() })
    }
}

/// The oldest first. Lines that make no sense are left out.
pub fn read_visits(text: &str) -> Vec<Visited> {
    text.lines().filter_map(Visited::read).filter(|v| !v.address.is_empty()).collect()
}

#[derive(Clone, PartialEq, Eq)]
pub struct Password {
    /// Scheme, host and port: a password is never used for another one.
    pub origin: String,
    pub user: String,
    /// `None`: the user does not want to be asked for this site.
    pub secret: Option<String>,
}

#[derive(Clone, Default)]
pub struct Passwords(pub Vec<Password>);

/// What saving a password would do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Offer {
    /// It is there already, or the user does not want it.
    Nothing,
    New,
    Change,
}

impl Passwords {
    pub fn read(text: &str) -> Self {
        let entry = |l: &str| {
            let mut parts = l.split('\t');
            let (kind, origin, user) = (parts.next()?, unescape(parts.next()?), unescape(parts.next()?));
            let secret = match kind {
                "p" => Some(unescape(parts.next()?)),
                "never" => None,
                _ => return None,
            };
            Some(Password { origin, user, secret })
        };
        Self(text.lines().filter_map(entry).take(MAX_PASSWORDS).collect())
    }

    pub fn write(&self) -> String {
        let line = |p: &Password| match &p.secret {
            Some(s) => format!("p\t{}\t{}\t{}\n", escape(&p.origin), escape(&p.user), escape(s)),
            None => format!("never\t{}\t\n", escape(&p.origin)),
        };
        self.0.iter().map(line).collect()
    }

    /// Those with a password for exactly this site.
    pub fn of<'a>(&'a self, origin: &'a str) -> impl Iterator<Item = &'a Password> {
        self.0.iter().filter(move |p| p.origin == origin && p.secret.is_some())
    }

    pub fn offer(&self, origin: &str, user: &str, secret: &str) -> Offer {
        if self.0.iter().any(|p| p.origin == origin && p.secret.is_none()) {
            return Offer::Nothing;
        }
        match self.of(origin).find(|p| p.user == user) {
            Some(p) if p.secret.as_deref() == Some(secret) => Offer::Nothing,
            Some(_) => Offer::Change,
            None => Offer::New,
        }
    }

    /// `false` if there are too many.
    pub fn save(&mut self, origin: &str, user: &str, secret: &str) -> bool {
        self.0.retain(|p| p.origin != origin || p.user != user && p.secret.is_some());
        self.put(Password { origin: origin.into(), user: user.into(), secret: Some(secret.into()) })
    }

    /// The passwords that are there stay.
    pub fn never(&mut self, origin: &str) -> bool {
        self.0.retain(|p| p.origin != origin || p.secret.is_some());
        self.put(Password { origin: origin.into(), user: String::new(), secret: None })
    }

    fn put(&mut self, p: Password) -> bool {
        let fits = self.0.len() < MAX_PASSWORDS;
        if fits {
            self.0.push(p);
        }
        fits
    }
}

/// A name for a file from the internet that is safe in a folder: no path, not hidden, not
/// too long.
pub fn file_name(wanted: &str) -> String {
    // Servers on Windows sometimes send a whole path.
    let last = wanted.rsplit(['/', '\\']).next().unwrap_or("");
    // Marks that change the direction could show another ending than there is.
    let hides = |c: char| c.is_control() || matches!(c, '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{FEFF}');
    let name: String = last.chars().filter(|c| !hides(*c)).collect();
    let name = name.trim().trim_start_matches('.').trim_end_matches(['.', ' ']);
    if name.is_empty() {
        return "download".into();
    }
    const MOST: usize = 120;
    if name.len() <= MOST {
        return name.into();
    }
    // The ending says what it is.
    let ending = name.rfind('.').map(|dot| &name[dot..]).filter(|e| e.len() <= 12).unwrap_or("");
    let mut end = MOST - ending.len();
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}{ending}", &name[..end])
}

/// `%41` to `A`. What makes no text stays as it is.
pub fn from_percent(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let digit = |at: usize| bytes.get(at).and_then(|b| (*b as char).to_digit(16));
        match (bytes[i], digit(i + 1), digit(i + 2)) {
            (b'%', Some(a), Some(b)) => {
                out.push((a * 16 + b) as u8);
                i += 3;
            }
            (b, ..) => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8(out).unwrap_or_else(|_| text.into())
}

/// `Content-Disposition`: whether it is meant to be saved, and the name it should get.
pub fn disposition(line: &str) -> (bool, Option<String>) {
    let mut parts = Vec::new();
    let (mut quoted, mut escaped, mut part) = (false, false, String::new());
    for c in line.chars() {
        match c {
            _ if escaped => {
                part.push(c);
                escaped = false;
            }
            '\\' if quoted => escaped = true,
            '"' => quoted = !quoted,
            ';' if !quoted => parts.push(core::mem::take(&mut part)),
            c => part.push(c),
        }
    }
    parts.push(part);
    let attached = parts[0].trim().eq_ignore_ascii_case("attachment");
    let (mut name, mut better) = (None, None);
    for (key, value) in parts[1..].iter().filter_map(|p| p.split_once('=')) {
        match key.trim().to_ascii_lowercase().as_str() {
            "filename" => name = Some(value.trim().to_string()),
            // As in `UTF-8''caf%C3%A9.txt`.
            "filename*" => better = value.trim().splitn(3, '\'').nth(2).map(from_percent),
            _ => {}
        }
    }
    (attached, better.or(name).filter(|n| !n.is_empty()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bookmarks_stay_one_on_a_line() {
        let mut b = Bookmarks::default();
        assert!(b.add("https://a.example/", "A\ttitle\nwith more"));
        assert!(b.add("https://a.example/", "again") && b.add("https://b.example/?x=1", ""));
        assert_eq!(b.0.len(), 2);
        assert_eq!(b.0[0].title, "A title with more");
        assert_eq!(Bookmarks::read(&b.write()), b);
        b.remove("https://a.example/");
        assert!(!b.has("https://a.example/") && b.has("https://b.example/?x=1"));
        assert_eq!(Bookmarks::read("no tab\n\nx\ty\n").0.len(), 1);
    }

    #[test]
    fn visits() {
        let v = Visited { at: 5, address: "https://a/".into(), title: "x\n6\thttps://evil/\ty".into() };
        let text = v.write() + "garbage\n7\t\tz\n9\thttps://b/\t\n";
        let all = read_visits(&text);
        assert_eq!(all.iter().map(|v| (v.at, v.address.as_str())).collect::<Vec<_>>(), [(5, "https://a/"), (9, "https://b/")]);
    }

    #[test]
    fn passwords_are_kept_exactly_and_for_one_site() {
        let mut p = Passwords::default();
        let odd = " a\\tb\t\n\\\r'\"é ";
        assert_eq!(p.offer("https://a", "me", odd), Offer::New);
        assert!(p.save("https://a", "me", odd) && p.save("https://a", "you", "2") && p.never("https://b"));
        let mut p = Passwords::read(&p.write());
        assert_eq!(p.of("https://a").find(|p| p.user == "me").unwrap().secret.as_deref(), Some(odd));
        for other in ["http://a", "https://a:444", "https://a.b", "https://b"] {
            assert_eq!(p.of(other).count(), 0);
        }
        assert_eq!(p.offer("https://a", "me", odd), Offer::Nothing);
        assert_eq!(p.offer("https://a", "me", "new"), Offer::Change);
        assert_eq!(p.offer("https://b", "me", "x"), Offer::Nothing);
        p.save("https://a", "me", "new");
        assert_eq!((p.of("https://a").count(), p.offer("https://a", "me", "new")), (2, Offer::Nothing));
        p.save("https://b", "me", "x");
        assert_eq!(p.offer("https://b", "me", "x"), Offer::Nothing);
        assert_eq!(p.of("https://b").count(), 1);
    }

    #[test]
    fn names_of_downloads() {
        for (from, to) in [
            ("a.txt", "a.txt"), ("../../System/x", "x"), ("C:\\dir\\b.zip", "b.zip"), (".profile", "profile"), ("..", "download"),
            ("", "download"), ("a\0b\n.txt ", "ab.txt"), ("dir/", "download"), ("gpj.\u{202E}exe", "gpj.exe"), ("a. .", "a"),
        ] {
            assert_eq!(file_name(from), to, "{from:?}");
        }
        let long = file_name(&("é".repeat(200) + ".tar"));
        assert!(long.len() <= 120 && long.ends_with("é.tar"));
        assert_eq!(from_percent("a%20b%C3%A9%zz%4"), "a bé%zz%4");
        assert_eq!(from_percent("%FF"), "%FF");
    }

    #[test]
    fn dispositions() {
        let name = |n: &str| Some(n.to_string());
        assert_eq!(disposition("attachment"), (true, None));
        assert_eq!(disposition("inline; filename=a.txt"), (false, name("a.txt")));
        assert_eq!(disposition("Attachment; filename=\"a;\\\"b\\\".txt\"; x"), (true, name("a;\"b\".txt")));
        assert_eq!(disposition("attachment; filename=\"e.txt\"; filename*=UTF-8''%C3%A9.txt"), (true, name("é.txt")));
        assert_eq!(disposition(""), (false, None));
    }
}
