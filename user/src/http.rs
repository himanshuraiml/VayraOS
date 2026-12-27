//! Downloads over HTTP and HTTPS.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;

pub use new_os_hal::http::Url;
use new_os_hal::http::{parse_head, Head, HttpError};

use crate::net::Stream;
use crate::tls::{self, Secure};

const TIMEOUT_MS: u64 = 30_000;
const MAX_REDIRECTS: usize = 8;

enum Connection {
    Plain(Stream),
    Secure(Secure),
}

impl Connection {
    fn send(&mut self, data: &[u8]) -> Result<(), String> {
        match self {
            Self::Plain(s) => s.send(data).map_err(|e| e.to_string()),
            Self::Secure(s) => s.send(data),
        }
    }

    /// `false` at the end. `Err` if it was cut off, as far as one can tell.
    fn receive(&mut self, out: &mut Vec<u8>) -> Result<bool, String> {
        match self {
            Self::Plain(s) => s.receive(out, TIMEOUT_MS).map_err(|e| e.to_string()),
            Self::Secure(s) => s.receive(out),
        }
    }
}

pub struct Download {
    /// Where it was found in the end.
    pub url: Url,
    pub length: Option<u64>,
    pub head: Head,
    connection: Connection,
    /// Received but not used yet.
    rest: Vec<u8>,
}

fn say(e: HttpError) -> String {
    match e {
        HttpError::Invalid => "the answer makes no sense".into(),
        HttpError::Incomplete => "the connection ended too early".into(),
    }
}

/// Asks for `url` and follows redirections, but never from a secure address to one that
/// is not. `authority` replaces the usual certificate authorities.
///
/// With `compressed` the body may come compressed, as [`Head::gzip`] then says.
pub fn get(url: &Url, authority: Option<&[u8]>, compressed: bool) -> Result<Download, String> {
    let mut url = url.clone();
    let mut config = None;
    for _ in 0..=MAX_REDIRECTS {
        let at = |e: String| format!("{}: {e}", url.host);
        let stream = Stream::connect(&url.host, url.port, TIMEOUT_MS).map_err(|e| at(e.to_string()))?;
        let mut connection = if url.secure {
            let config = match &config {
                Some(c) => Arc::clone(c),
                None => Arc::clone(config.insert(tls::config(authority)?)),
            };
            Connection::Secure(Secure::connect(stream, &url.host, config).map_err(at)?)
        } else {
            Connection::Plain(stream)
        };
        connection.send(url.request(compressed).as_bytes()).map_err(at)?;
        let mut data = Vec::new();
        let (head, used) = loop {
            match parse_head(&data).map_err(|e| at(say(e)))? {
                // Something like "please go on"; the real answer follows.
                Some((head, used)) if head.status < 200 => drop(data.drain(..used)),
                Some(found) => break found,
                None if connection.receive(&mut data).map_err(at)? => {}
                None => return Err(at(say(HttpError::Incomplete))),
            }
        };
        if head.gzip && !compressed {
            return Err(at(say(HttpError::Invalid)));
        }
        match (head.status, &head.location) {
            (200, _) => {
                data.drain(..used);
                return Ok(Download {
                    length: head.length,
                    url,
                    head,
                    connection,
                    rest: data,
                });
            }
            (301 | 302 | 303 | 307 | 308, Some(location)) => {
                let next = url.join(location).ok_or_else(|| at("it leads to an invalid address".into()))?;
                if url.secure && !next.secure {
                    return Err(at("it leads to an address that is not secure".into()));
                }
                url = next;
            }
            (404, _) => return Err(at("there is no such page (404)".into())),
            (status, _) => return Err(at(format!("the server answered {status}"))),
        }
    }
    Err(format!("{}: too many redirections", url.host))
}

impl Download {
    /// The next part of the content, `None` after the last. An error means that what was
    /// received so far is not complete.
    pub fn next(&mut self) -> Result<Option<Vec<u8>>, String> {
        let mut out = Vec::new();
        loop {
            self.head.body.feed(&self.rest, &mut out).map_err(say)?;
            self.rest.clear();
            if !out.is_empty() {
                return Ok(Some(out));
            }
            if self.head.body.is_done() {
                return Ok(None);
            }
            if !self.connection.receive(&mut self.rest)? {
                return self.head.body.end(true).map(|_| None).map_err(say);
            }
        }
    }
}
