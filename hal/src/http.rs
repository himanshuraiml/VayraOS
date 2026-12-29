//! The parts of HTTP/1.1 that need no network: addresses, response heads and bodies.
//! Everything here comes from strangers, so sizes are limited and doubt is an error.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::net::Ipv6Addr;

const MAX_URL: usize = 2000;
/// Largest status line and headers together.
pub const MAX_HEAD: usize = 32 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Url {
    pub secure: bool,
    /// An address of IPv6 is in brackets.
    pub host: String,
    pub port: u16,
    /// Path and query, starting with `/`.
    pub path: String,
}

impl Url {
    /// `https://` is assumed if nothing is said.
    pub fn parse(text: &str) -> Option<Self> {
        if text.len() > MAX_URL || !text.bytes().all(|b| b.is_ascii_graphic()) {
            return None;
        }
        let (secure, rest) = match text.split_once("://") {
            Some((s, rest)) if s.eq_ignore_ascii_case("https") => (true, rest),
            Some((s, rest)) if s.eq_ignore_ascii_case("http") => (false, rest),
            Some(_) => return None,
            None => (true, text),
        };
        let rest = rest.split('#').next()?;
        let end = rest.find(['/', '?']).unwrap_or(rest.len());
        let (place, path) = rest.split_at(end);
        // Addresses of IPv6 are in brackets, as they have colons of their own.
        let (address, place) = match place.strip_prefix('[') {
            Some(rest) => {
                let (address, port) = rest.split_once(']')?;
                (Some(address.parse::<Ipv6Addr>().ok()?), port)
            }
            None => (None, place),
        };
        let (host, port) = match place.split_once(':') {
            Some((host, port)) => (host, port.parse().ok().filter(|p| *p != 0)?),
            None => (place, if secure { 443 } else { 80 }),
        };
        // This also refuses `user@host`, which is mostly used to deceive.
        let fine = |b: u8| b.is_ascii_alphanumeric() || b == b'-' || b == b'.';
        let host = match address {
            Some(a) if host.is_empty() => format!("[{a}]"),
            None if !host.is_empty() && host.len() <= 253 && host.bytes().all(fine) => host.to_ascii_lowercase(),
            _ => return None,
        };
        Some(Self {
            secure,
            host,
            port,
            path: if path.starts_with('/') { path.into() } else { format!("/{path}") },
        })
    }

    /// Where a `Location` header leads.
    pub fn join(&self, location: &str) -> Option<Self> {
        let scheme = if self.secure { "https" } else { "http" };
        if location.contains("://") {
            return Self::parse(location);
        }
        if location.starts_with("//") {
            return Self::parse(&format!("{scheme}:{location}"));
        }
        let path = self.path.split('?').next()?;
        let path = match location.as_bytes().first() {
            Some(b'/') => location.into(),
            Some(b'?') => format!("{path}{location}"),
            _ => format!("{}/{location}", &path[..path.rfind('/')?]),
        };
        let path = without_dots(&path);
        Self::parse(&format!("{scheme}://{}:{}{path}", self.host, self.port))
    }

    /// The host as it is looked up: without brackets.
    pub fn place(&self) -> &str {
        self.host.trim_matches(['[', ']'])
    }

    /// The last part of the path, usable as a file name.
    pub fn file_name(&self) -> String {
        let path = self.path.split('?').next().unwrap_or("");
        let name = path.rsplit('/').next().unwrap_or("");
        match name {
            "" | "." | ".." => "index.html".into(),
            n => n.chars().take(100).collect(),
        }
    }

    /// The request without the data of a form, which must follow.
    pub fn request(&self, compressed: bool, extras: &Extras) -> String {
        let usual = if extras.form.is_some() { "POST" } else { "GET" };
        let method = if extras.method.is_empty() { usual } else { &extras.method };
        let origin = self.origin();
        let host = origin.split_once("://").map_or("", |o| o.1);
        let mut text = format!(
            "{method} {} HTTP/1.1\r\nHost: {host}\r\nUser-Agent: VayraOS\r\nAccept: */*\r\n\
             Accept-Encoding: {}\r\nConnection: close\r\n",
            self.path,
            if compressed { "gzip" } else { "identity" }
        );
        let mut line = |name: &str, value: &str| {
            // A line end would let others add lines of their own.
            if !value.is_empty() && !value.contains(['\r', '\n', '\0']) {
                text += &format!("{name}: {value}\r\n");
            }
        };
        line("Cookie", &extras.cookies);
        if let Some(form) = &extras.form {
            line("Origin", &extras.origin);
            line("Referer", &if matches!(extras.origin.as_str(), "" | "null") { String::new() } else { format!("{}/", extras.origin) });
            line("Content-Type", &form.kind);
            line("Content-Length", &form.len().to_string());
        } else if extras.raw {
            line("Origin", &extras.origin);
        }
        for (name, value) in &extras.headers {
            if is_token(name) {
                line(name, value);
            }
        }
        text + "\r\n"
    }

    /// Scheme, host and port: `https://example.com`.
    pub fn origin(&self) -> String {
        let scheme = if self.secure { "https" } else { "http" };
        let usual = if self.secure { 443 } else { 80 };
        let port = if self.port == usual { String::new() } else { format!(":{}", self.port) };
        format!("{scheme}://{}{port}", self.host)
    }
}

/// The data of a form that is sent, and how it is written.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Form {
    pub kind: String,
    pub data: Vec<u8>,
    /// Files that belong into the data: where, and how long they are. The one who sends it
    /// has their content.
    pub files: Vec<(usize, u64)>,
}

impl Form {
    pub fn new(kind: &str, data: Vec<u8>) -> Self {
        Self { kind: kind.into(), data, files: Vec::new() }
    }

    /// With the files.
    pub fn len(&self) -> u64 {
        self.files.iter().fold(self.data.len() as u64, |sum, f| sum.saturating_add(f.1))
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// What a request says besides the address.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Extras {
    pub cookies: String,
    /// Of the page with the form.
    pub origin: String,
    pub form: Option<Form>,
    /// If it is not the usual one.
    pub method: String,
    /// What a script adds (see [`may_add`]).
    pub headers: Vec<(String, String)>,
    /// For a script, which gets every answer, errors too.
    pub raw: bool,
    /// What is to become of the answer.
    pub save: Save,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Save {
    /// It is a part of a page.
    #[default]
    Never,
    /// It is a page, unless it can only be saved.
    Perhaps,
    /// The user wants a file.
    Always,
}

/// Whether this can be the name of a header or a method.
pub fn is_token(name: &str) -> bool {
    !name.is_empty() && name.len() < 200 && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
}

/// Whether a script may add this header: not those on which servers rely to know who asks,
/// and where one request ends.
pub fn may_add(name: &str) -> bool {
    const OURS: [&str; 22] = [
        "accept-charset", "accept-encoding", "access-control-request-headers", "access-control-request-method", "connection",
        "content-length", "content-type", "cookie", "cookie2", "date", "dnt", "expect", "host", "keep-alive", "origin", "referer",
        "set-cookie", "te", "trailer", "transfer-encoding", "upgrade", "via",
    ];
    let name = name.to_ascii_lowercase();
    is_token(&name) && !OURS.contains(&name.as_str()) && !name.starts_with("sec-") && !name.starts_with("proxy-") && name != "user-agent"
}

impl Extras {
    /// Whether a script needs permission to ask another site in this way: what no form could
    /// send. Then the names of such headers, in small letters.
    pub fn unusual(method: &str, headers: &[(String, String)], form: Option<&Form>) -> Option<Vec<String>> {
        const HARMLESS: [&str; 3] = ["accept", "accept-language", "content-language"];
        let mut names: Vec<String> = headers.iter().map(|h| h.0.to_ascii_lowercase()).filter(|n| !HARMLESS.contains(&n.as_str())).collect();
        let kind = form.map_or(String::new(), |f| f.kind.split(';').next().unwrap_or("").trim().to_ascii_lowercase());
        if !matches!(kind.as_str(), "" | "text/plain" | "application/x-www-form-urlencoded" | "multipart/form-data") {
            names.push("content-type".into());
        }
        names.sort();
        names.dedup();
        (!names.is_empty() || !matches!(method, "" | "GET" | "POST")).then_some(names)
    }

    /// For another program; see [`Self::decode`].
    pub fn encode(&self) -> Vec<u8> {
        let kind = self.form.as_ref().map_or("", |f| &f.kind);
        let headers: Vec<String> = self.headers.iter().filter(|(k, v)| !k.contains(['\0', '\n']) && !v.contains(['\0', '\n'])).map(|(k, v)| format!("{k}\0{v}")).collect();
        let files = self.form.as_ref().map_or(&[][..], |f| &f.files);
        let files: Vec<String> = files.iter().map(|(at, len)| format!("{at} {len}")).collect();
        let (raw, save, files) = (self.raw as u8, self.save as u8, files.join(" "));
        let mut out = format!("{}\n{}\n{}\n{raw}{save}\n{}\n{kind}\n{files}\n", self.cookies, self.origin, self.method, headers.join("\0")).into_bytes();
        out.extend_from_slice(self.form.as_ref().map_or(&[], |f| &f.data));
        out
    }

    pub fn decode(data: &[u8]) -> Option<Self> {
        let mut parts = data.splitn(8, |b| *b == b'\n');
        let mut text = || parts.next().and_then(|p| String::from_utf8(p.into()).ok());
        let (cookies, origin, method, how, headers, kind, files) = (text()?, text()?, text()?, text()?, text()?, text()?, text()?);
        let raw = how.starts_with('1');
        let save = [Save::Never, Save::Perhaps, Save::Always].into_iter().find(|s| how.ends_with((b'0' + *s as u8) as char))?;
        let mut parts_of = headers.split('\0');
        let mut headers = Vec::new();
        while let (Some(k), Some(v)) = (parts_of.next(), parts_of.next()) {
            headers.push((k.into(), v.into()));
        }
        let data = parts.next()?.to_vec();
        let numbers: Vec<u64> = files.split_ascii_whitespace().map(|n| n.parse().ok()).collect::<Option<_>>()?;
        let files = numbers.chunks_exact(2).map(|n| (n[0] as usize, n[1])).collect::<Vec<_>>();
        if files.iter().any(|f| f.0 > data.len()) || files.windows(2).any(|f| f[0].0 > f[1].0) {
            return None;
        }
        let form = (!kind.is_empty()).then_some(Form { kind, data, files });
        Some(Self { cookies, origin, form, method, headers, raw, save })
    }
}

/// Follows `.` and `..` in a path. What is after `?` stays as it is.
fn without_dots(path: &str) -> String {
    let (path, query) = path.split_at(path.find('?').unwrap_or(path.len()));
    let mut parts: Vec<&str> = Vec::new();
    let mut left = path.split('/').skip(1).peekable();
    while let Some(part) = left.next() {
        let last = left.peek().is_none();
        match part {
            ".." => drop(parts.pop()),
            "." => {}
            _ => {
                parts.push(part);
                continue;
            }
        }
        if last {
            parts.push(""); // It was a folder.
        }
    }
    format!("/{}{query}", parts.join("/"))
}

impl core::fmt::Display for Url {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        let scheme = if self.secure { "https" } else { "http" };
        write!(f, "{scheme}://{}", self.host)?;
        if self.port != if self.secure { 443 } else { 80 } {
            write!(f, ":{}", self.port)?;
        }
        f.write_str(&self.path)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HttpError {
    /// Not HTTP, or against its rules.
    Invalid,
    /// The connection ended too early.
    Incomplete,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Head {
    pub status: u16,
    pub location: Option<String>,
    pub length: Option<u64>,
    /// If it is only a part: its first byte, and the size of the whole if that is known.
    pub first: Option<u64>,
    pub whole: Option<u64>,
    /// As the server wrote it; empty if it did not say.
    pub content_type: String,
    /// The body is compressed.
    pub gzip: bool,
    /// The `Set-Cookie` lines.
    pub cookies: Vec<String>,
    pub says: Says,
    /// `Content-Disposition` (see [`crate::saved::disposition`]).
    pub disposition: String,
    pub body: Body,
}

/// What a server says about who may do what with an answer.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Says {
    /// Which other sites may read this: an origin, `*` or nothing.
    pub allowed: String,
    /// What scripts of others may ask with, if a request asked for that.
    pub methods: String,
    pub headers: String,
    /// `Content-Security-Policy`
    pub policy: String,
    /// `X-Frame-Options`
    pub frames: String,
}

/// Limits what is passed on of it.
const MAX_SAYS: usize = 32_000;

impl Says {
    /// Whether a script of a page from `origin` may read it.
    pub fn may_read(&self, origin: &str) -> bool {
        self.allowed == "*" || self.allowed == origin
    }

    /// Whether a script from `origin` may ask in this way (see [`Extras::unusual`]).
    pub fn permits(&self, origin: &str, method: &str, headers: &[String]) -> bool {
        let has = |list: &str, name: &str| list.split(',').any(|l| l.trim().eq_ignore_ascii_case(name));
        // This one has to be named.
        let header = |h: &String| has(&self.headers, h) || h != "authorization" && has(&self.headers, "*");
        let method_fits = matches!(method, "" | "GET" | "POST") || has(&self.methods, method) || has(&self.methods, "*");
        self.may_read(origin) && method_fits && headers.iter().all(header)
    }

    /// For another program; see [`Self::decode`].
    pub fn encode(&self) -> Vec<u8> {
        let all = [&self.allowed, &self.methods, &self.headers, &self.frames, &self.policy];
        all.map(|t| t.replace('\0', "")).join("\0").into_bytes()
    }

    pub fn decode(data: &[u8]) -> Self {
        let text = String::from_utf8_lossy(data);
        let mut parts = text.splitn(5, '\0').map(String::from);
        let mut next = || parts.next().unwrap_or_default();
        Self { allowed: next(), methods: next(), headers: next(), frames: next(), policy: next() }
    }
}

/// Reads the head at the start of `data`. Also returns its length, or `None` if more data
/// is needed.
pub fn parse_head(data: &[u8]) -> Result<Option<(Head, usize)>, HttpError> {
    let searched = &data[..data.len().min(MAX_HEAD)];
    let Some(end) = searched.windows(4).position(|w| w == b"\r\n\r\n") else {
        return if data.len() >= MAX_HEAD { Err(HttpError::Invalid) } else { Ok(None) };
    };
    let text = core::str::from_utf8(&data[..end]).map_err(|_| HttpError::Invalid)?;
    let mut lines = text.split("\r\n");
    let mut first = lines.next().unwrap_or("").splitn(3, ' ');
    let version = first.next().unwrap_or("");
    let status = first.next().filter(|s| s.len() == 3).and_then(|s| s.parse().ok());
    let status = status.filter(|_| version.starts_with("HTTP/1.")).ok_or(HttpError::Invalid)?;
    let (mut location, mut length, mut chunked) = (None, None, false);
    let (mut begins, mut whole) = (None, None);
    let (mut content_type, mut gzip) = (String::new(), false);
    let (mut cookies, mut says, mut disposition) = (Vec::new(), Says::default(), String::new());
    let more = |list: &mut String| if !list.is_empty() { list.push_str(", ") };
    for line in lines {
        let (name, value) = line.split_once(':').ok_or(HttpError::Invalid)?;
        let value = value.trim();
        if name.eq_ignore_ascii_case("location") {
            location = Some(value.to_string());
        } else if name.eq_ignore_ascii_case("content-length") {
            let digits = !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit());
            let n = value.parse::<u64>().ok().filter(|_| digits).ok_or(HttpError::Invalid)?;
            // Two different lengths would mean that somebody is cheating.
            if length.replace(n).is_some_and(|old| old != n) {
                return Err(HttpError::Invalid);
            }
        } else if name.eq_ignore_ascii_case("transfer-encoding") {
            if !value.eq_ignore_ascii_case("chunked") {
                return Err(HttpError::Invalid);
            }
            chunked = true;
        } else if name.eq_ignore_ascii_case("set-cookie") {
            cookies.push(value.to_string());
        } else if name.eq_ignore_ascii_case("access-control-allow-origin") {
            // Said twice counts as not said.
            says.allowed = if says.allowed.is_empty() { value.to_string() } else { "null".into() };
        } else if let Some(list) = match name.to_ascii_lowercase().as_str() {
            "access-control-allow-methods" => Some(&mut says.methods),
            "access-control-allow-headers" => Some(&mut says.headers),
            "content-security-policy" => Some(&mut says.policy),
            "x-frame-options" => Some(&mut says.frames),
            _ => None,
        } {
            if list.len() + value.len() < MAX_SAYS {
                more(list);
                list.push_str(value);
            }
        } else if name.eq_ignore_ascii_case("content-disposition") {
            disposition = value.to_string();
        } else if name.eq_ignore_ascii_case("content-range") {
            // `bytes 0-99/1234`
            let part = value.strip_prefix("bytes ").and_then(|v| v.split_once('/'));
            begins = part.and_then(|(p, _)| p.split_once('-')?.0.trim().parse().ok());
            whole = part.and_then(|(_, all)| all.trim().parse().ok());
        } else if name.eq_ignore_ascii_case("content-type") {
            content_type = value.to_string();
        } else if name.eq_ignore_ascii_case("content-encoding") && !value.eq_ignore_ascii_case("identity") {
            if !value.eq_ignore_ascii_case("gzip") {
                return Err(HttpError::Invalid);
            }
            gzip = true;
        }
    }
    let body = match (status, chunked, length) {
        (100..=199 | 204 | 304, ..) => Body::Length(0),
        (_, true, _) => Body::Chunked(Chunk::Size(0, false)),
        (_, _, Some(n)) => Body::Length(n),
        _ => Body::UntilClosed,
    };
    let head = Head {
        status,
        location,
        length: length.filter(|_| !chunked),
        first: begins,
        whole,
        content_type,
        gzip,
        cookies,
        says,
        disposition,
        body,
    };
    Ok(Some((head, end + 4)))
}

/// How the content is delimited, and how far it has been read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Body {
    /// Bytes still to come.
    Length(u64),
    Chunked(Chunk),
    UntilClosed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Chunk {
    /// Size so far, and whether there was a digit.
    Size(u64, bool),
    /// After the size: options, up to the end of the line.
    Options(u64),
    Data(u64),
    /// The empty line after a chunk.
    LineEnd,
    /// After the last chunk: length of the current line.
    Trailer(usize),
    Done,
}

impl Body {
    pub fn is_done(&self) -> bool {
        matches!(self, Body::Length(0) | Body::Chunked(Chunk::Done))
    }

    /// Adds the content found in `data` to `out`. Anything after the end is ignored.
    pub fn feed(&mut self, mut data: &[u8], out: &mut Vec<u8>) -> Result<(), HttpError> {
        while !data.is_empty() && !self.is_done() {
            let take = |left: u64| left.min(data.len() as u64) as usize;
            let used = match self {
                Body::UntilClosed => {
                    out.extend_from_slice(data);
                    data.len()
                }
                Body::Length(left) => {
                    let n = take(*left);
                    out.extend_from_slice(&data[..n]);
                    *left -= n as u64;
                    n
                }
                Body::Chunked(state) => {
                    if let Chunk::Data(left) = state {
                        let n = take(*left);
                        out.extend_from_slice(&data[..n]);
                        *left -= n as u64;
                        if *left == 0 {
                            *state = Chunk::LineEnd;
                        }
                        n
                    } else {
                        *state = state.next(data[0])?;
                        1
                    }
                }
            };
            data = &data[used..];
        }
        Ok(())
    }

    /// To be called when the connection has ended. `orderly`: the other side said so,
    /// rather than somebody having cut the connection.
    pub fn end(&self, orderly: bool) -> Result<(), HttpError> {
        let complete = self.is_done() || *self == Body::UntilClosed && orderly;
        complete.then_some(()).ok_or(HttpError::Incomplete)
    }
}

impl Chunk {
    fn next(self, b: u8) -> Result<Self, HttpError> {
        let after_size = |size| if size == 0 { Chunk::Trailer(0) } else { Chunk::Data(size) };
        Ok(match (self, b) {
            (Chunk::Size(size, any), b) => match ((b as char).to_digit(16), b) {
                (Some(digit), _) if size < 1 << 40 => Chunk::Size(size * 16 + digit as u64, true),
                (None, b'\n') if any => after_size(size),
                (None, b'\r' | b';' | b' ') if any => Chunk::Options(size),
                _ => return Err(HttpError::Invalid),
            },
            (Chunk::Options(size), b'\n') => after_size(size),
            (Chunk::Options(size), _) => Chunk::Options(size),
            (Chunk::LineEnd, b'\r') => Chunk::LineEnd,
            (Chunk::LineEnd, b'\n') => Chunk::Size(0, false),
            (Chunk::Trailer(0), b'\n') => Chunk::Done,
            (Chunk::Trailer(_), b'\n') => Chunk::Trailer(0),
            (Chunk::Trailer(n), b'\r') => Chunk::Trailer(n),
            (Chunk::Trailer(n), _) if n < MAX_HEAD => Chunk::Trailer(n + 1),
            _ => return Err(HttpError::Invalid),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_with_cookies_and_forms() {
        let url = Url::parse("http://a.com:8080/x?y").unwrap();
        let plain = url.request(true, &Extras::default());
        assert!(plain.starts_with("GET /x?y HTTP/1.1\r\nHost: a.com:8080\r\n") && plain.ends_with("close\r\n\r\n"));
        let form = Form { files: Vec::from([(3, 5), (3, 1 << 40)]), ..Form::new("text/x", b"a=1\n\n&b\xFF".to_vec()) };
        let all = Extras { cookies: "s=1; t=2".into(), origin: "https://a.com".into(), form: Some(form), ..Extras::default() };
        assert_eq!(Extras::decode(&all.encode()), Some(all.clone()));
        assert_eq!(Extras::decode(&Extras::default().encode()), Some(Extras::default()));
        assert_eq!(Extras::decode(b"a\nb\nc"), None);
        let text = url.request(false, &all);
        assert!(text.starts_with("POST ") && text.ends_with("\r\n\r\n"));
        for line in ["Cookie: s=1; t=2", "Origin: https://a.com", "Referer: https://a.com/", "Content-Type: text/x", "Content-Length: 1099511627789"] {
            assert!(text.contains(&format!("\r\n{line}\r\n")), "{line}");
        }
        let bad = Extras { cookies: "a=1\r\nEvil: 1".into(), ..Extras::default() };
        assert!(!url.request(false, &bad).contains("Evil"));
        let (head, _) = parse_head(b"HTTP/1.1 200 OK\r\nSet-Cookie: a=1; Path=/\r\nset-cookie: b=2\r\n\r\n").unwrap().unwrap();
        assert_eq!(head.cookies, ["a=1; Path=/", "b=2"]);
        for (range, first, whole) in [("bytes 5-9/20", Some(5), Some(20)), ("bytes 5-9/*", Some(5), None), ("bytes */20", None, Some(20)), ("5", None, None)] {
            let (head, _) = parse_head(format!("HTTP/1.1 206 x\r\nContent-Range: {range}\r\n\r\n").as_bytes()).unwrap().unwrap();
            assert_eq!((head.first, head.whole), (first, whole), "{range}");
        }
    }

    #[test]
    fn urls() {
        let u = Url::parse("Example.com/a/b?q=1#part").unwrap();
        assert_eq!((u.secure, u.host.as_str(), u.port, u.path.as_str()), (true, "example.com", 443, "/a/b?q=1"));
        assert_eq!(u.to_string(), "https://example.com/a/b?q=1");
        assert_eq!(u.file_name(), "b");
        assert_eq!(Url::parse("http://h:8080").unwrap().to_string(), "http://h:8080/");
        let six = Url::parse("http://[FEC0:0::2]:8080/a").unwrap();
        assert_eq!((six.host.as_str(), six.place(), six.port), ("[fec0::2]", "fec0::2", 8080));
        assert!(six.request(false, &Extras::default()).contains("Host: [fec0::2]:8080\r\n"));
        assert_eq!(six.join("b").unwrap().to_string(), "http://[fec0::2]:8080/b");
        assert_eq!(Url::parse("https://[::1]").unwrap().origin(), "https://[::1]");
        for bad in ["[::1", "[]", "[::g]", "[::1]x", "[::1]:0", "[::1]a:80", "[fe80::1%eth0]", "a[::1]", "::1", "[1.2.3.4]", "u@[::1]", "[[::1]]"] {
            assert_eq!(Url::parse(bad), None, "{bad}");
        }
        assert_eq!(Url::parse("https://h?x").unwrap().path, "/?x");
        for bad in ["ftp://h/", "https://", "https://user@h/", "https://h:0/", "https://h:99999/", "h/a b", "h/\r\nX: y", "https://h_é/"] {
            assert_eq!(Url::parse(bad), None, "{bad}");
        }
        for (to, result) in [
            ("/x", "https://example.com/x"),
            ("x/y", "https://example.com/a/x/y"),
            ("?z", "https://example.com/a/b?z"),
            ("//other/p", "https://other/p"),
            ("http://plain/", "http://plain/"),
        ] {
            assert_eq!(u.join(to).unwrap().to_string(), result);
        }
    }

    fn read(all: &[u8], step: usize) -> Result<(Head, Vec<u8>), HttpError> {
        let (mut head, used) = parse_head(all)?.ok_or(HttpError::Incomplete)?;
        let mut out = Vec::new();
        for part in all[used..].chunks(step) {
            head.body.feed(part, &mut out)?;
        }
        head.body.end(true)?;
        Ok((head, out))
    }

    #[test]
    fn bodies_in_pieces_of_any_size() {
        let chunked = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4;x=y\r\nWiki\r\nA\r\n0123456789\r\n0\r\nT: v\r\n\r\nrest";
        let sized = b"HTTP/1.1 200 OK\r\ncontent-LENGTH: 5\r\n\r\nhelloXX";
        let open = b"HTTP/1.0 200 OK\r\nA: b\r\n\r\nall of it";
        for step in 1..40 {
            assert_eq!(read(chunked, step).unwrap().1, b"Wiki0123456789");
            assert_eq!(read(sized, step).unwrap().1, b"hello");
            assert_eq!(read(open, step).unwrap().1, b"all of it");
            for cut in [chunked.len() - 5, chunked.len() - 25, 60] {
                assert_eq!(read(&chunked[..cut], step).err(), Some(HttpError::Incomplete));
            }
            assert_eq!(read(&sized[..sized.len() - 3], step).err(), Some(HttpError::Incomplete));
        }
        assert_eq!(Body::UntilClosed.end(false), Err(HttpError::Incomplete));
    }

    #[test]
    fn follows_dots() {
        let u = Url::parse("https://a.b/x/y/z?q=/../1").unwrap();
        let cases = [
            ("../c", "https://a.b/x/c"),
            ("../../../../c?d=../e", "https://a.b/c?d=../e"),
            ("./", "https://a.b/x/y/"),
            ("..", "https://a.b/x/"),
            ("/a/./b/../c/", "https://a.b/a/c/"),
            ("a//b", "https://a.b/x/y/a//b"),
            ("?new", "https://a.b/x/y/z?new"),
        ];
        for (to, result) in cases {
            assert_eq!(u.join(to).unwrap().to_string(), result);
        }
    }

    #[test]
    fn says_what_the_body_is() {
        let (head, _) = parse_head(b"HTTP/1.1 200 OK\r\ncontent-type: text/html; charset=x\r\nContent-Encoding: GZIP\r\n\r\n").unwrap().unwrap();
        assert_eq!((head.content_type.as_str(), head.gzip), ("text/html; charset=x", true));
    }

    #[test]
    fn refuses_what_is_wrong() {
        for bad in [
            "SSH-2.0-x\r\n\r\n",
            "HTTP/1.1 abc OK\r\n\r\n",
            "HTTP/1.1 200 OK\r\nContent-Length: 1\r\nContent-Length: 2\r\n\r\n",
            "HTTP/1.1 200 OK\r\nContent-Length: +1\r\n\r\n",
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: gzip, chunked\r\n\r\n",
            "HTTP/1.1 200 OK\r\nContent-Encoding: br\r\n\r\n",
            "HTTP/1.1 200 OK\r\nno colon\r\n\r\n",
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nxyz\r\n",
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nFFFFFFFFFFFFFFFFF\r\n",
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n1\r\nab\r\n0\r\n\r\n",
        ] {
            assert_eq!(read(bad.as_bytes(), 7).err(), Some(HttpError::Invalid), "{bad}");
        }
        assert_eq!(parse_head(&[b'a'; MAX_HEAD]).err(), Some(HttpError::Invalid));
        assert_eq!(parse_head(b"HTTP/1.1 200 OK\r\n"), Ok(None));
    }

    #[test]
    fn requests_of_scripts() {
        let headers = [("X-A", "b c"), ("bad name", "x"), ("X-B", "1\r\nEvil: 1")].map(|(k, v)| (k.to_string(), v.to_string()));
        let form = Some(Form::new("application/json", b"{\n\0}".to_vec()));
        let extras = Extras { origin: "https://a.com".into(), method: "PUT".into(), headers: headers[..2].to_vec(), raw: true, form, ..Extras::default() };
        assert_eq!(Extras::decode(&extras.encode()), Some(extras.clone()));
        let extras = Extras { headers: headers.to_vec(), ..extras };
        let text = Url::parse("https://b.com/x").unwrap().request(true, &extras);
        assert!(text.starts_with("PUT /x HTTP/1.1\r\n") && text.contains("X-A: b c\r\n") && text.contains("Origin: https://a.com\r\n"));
        assert!(!text.contains("Evil") && !text.contains("bad name"), "{text}");
        assert!(may_add("X-CSRF-Token") && may_add("authorization"));
        assert!(!["Cookie", "HOST", "Sec-Fetch-Site", "proxy-x", "a b", "", "Origin"].iter().any(|n| may_add(n)));
        let head = |lines: &str| parse_head(format!("HTTP/1.1 200 OK\r\n{lines}\r\n").as_bytes()).unwrap().unwrap().0.says;
        assert_eq!(head("Access-Control-Allow-Origin: *\r\n").allowed, "*");
        assert_eq!(head("access-control-allow-origin: https://a.com\r\nAccess-Control-Allow-Origin: *\r\n").allowed, "null");
        let says = head("Content-Security-Policy: a b\r\ncontent-security-policy: c\r\nX-Frame-Options: DENY\r\n");
        assert_eq!((says.policy.as_str(), says.frames.as_str()), ("a b, c", "DENY"));
        assert_eq!(Says::decode(&says.encode()), says);
        assert_eq!(Says::decode(b"\xFF"), Says { allowed: "\u{FFFD}".into(), ..Says::default() });
    }

    #[test]
    fn asking_for_permission() {
        let pairs = |all: &[(&str, &str)]| all.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect::<Vec<_>>();
        let json = Form::new("Application/JSON; charset=x", Vec::new());
        let plain = Form::new("text/plain;charset=UTF-8", Vec::new());
        assert_eq!(Extras::unusual("GET", &pairs(&[("Accept", "x")]), None), None);
        assert_eq!(Extras::unusual("POST", &[], Some(&plain)), None);
        assert_eq!(Extras::unusual("DELETE", &[], None), Some(Vec::new()));
        let names = Extras::unusual("POST", &pairs(&[("X-B", "1"), ("authorization", "2")]), Some(&json)).unwrap();
        assert_eq!(names, ["authorization", "content-type", "x-b"]);
        let says = |methods: &str, headers: &str| Says { allowed: "https://a.com".into(), methods: methods.into(), headers: headers.into(), ..Says::default() };
        let all = "X-B, Content-Type,Authorization";
        assert!(says("", all).permits("https://a.com", "POST", &names) && !says("", all).permits("https://b.com", "POST", &names));
        assert!(!says("", all).permits("https://a.com", "PUT", &names) && says("put, delete", all).permits("https://a.com", "PUT", &names));
        assert!(!says("*", "*").permits("https://a.com", "PUT", &names) && says("*", "*, authorization").permits("https://a.com", "PUT", &names));
        assert!(!says("*", "x-b").permits("https://a.com", "PUT", &names));
    }
}
