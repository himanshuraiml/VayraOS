//! The parts of HTTP/1.1 that need no network: addresses, response heads and bodies.
//! Everything here comes from strangers, so sizes are limited and doubt is an error.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

const MAX_URL: usize = 2000;
/// Largest status line and headers together.
pub const MAX_HEAD: usize = 32 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Url {
    pub secure: bool,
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
        let (host, port) = match place.split_once(':') {
            Some((host, port)) => (host, port.parse().ok().filter(|p| *p != 0)?),
            None => (place, if secure { 443 } else { 80 }),
        };
        // This also refuses `user@host`, which is mostly used to deceive.
        let fine = |b: u8| b.is_ascii_alphanumeric() || b == b'-' || b == b'.';
        if host.is_empty() || host.len() > 253 || !host.bytes().all(fine) {
            return None;
        }
        Some(Self {
            secure,
            host: host.to_ascii_lowercase(),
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

    /// The last part of the path, usable as a file name.
    pub fn file_name(&self) -> String {
        let path = self.path.split('?').next().unwrap_or("");
        let name = path.rsplit('/').next().unwrap_or("");
        match name {
            "" | "." | ".." => "index.html".into(),
            n => n.chars().take(100).collect(),
        }
    }

    pub fn request(&self, compressed: bool) -> String {
        let usual = if self.secure { 443 } else { 80 };
        let port = if self.port == usual { String::new() } else { format!(":{}", self.port) };
        format!(
            "GET {} HTTP/1.1\r\nHost: {}{port}\r\nUser-Agent: VayraOS\r\nAccept: */*\r\n\
             Accept-Encoding: {}\r\nConnection: close\r\n\r\n",
            self.path,
            self.host,
            if compressed { "gzip" } else { "identity" }
        )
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
    /// As the server wrote it; empty if it did not say.
    pub content_type: String,
    /// The body is compressed.
    pub gzip: bool,
    pub body: Body,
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
    let (mut content_type, mut gzip) = (String::new(), false);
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
        content_type,
        gzip,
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
    fn urls() {
        let u = Url::parse("Example.com/a/b?q=1#part").unwrap();
        assert_eq!((u.secure, u.host.as_str(), u.port, u.path.as_str()), (true, "example.com", 443, "/a/b?q=1"));
        assert_eq!(u.to_string(), "https://example.com/a/b?q=1");
        assert_eq!(u.file_name(), "b");
        assert_eq!(Url::parse("http://h:8080").unwrap().to_string(), "http://h:8080/");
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
}
