//! Downloads over HTTP and HTTPS.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

pub use new_os_hal::http::Url;
pub use new_os_hal::http::{is_token, may_add, Extras, Form, Save, Says};
use new_os_hal::http::{parse_head, Head, HttpError};

use crate::net::Stream;
use crate::tls::{self, Secure};
use crate::{Cap, Received, SysError, Wait, MAX_MESSAGE};

const TIMEOUT_MS: u64 = 30_000;
pub const MAX_REDIRECTS: usize = 8;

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

/// A connection that stays open after the first answer, in both directions.
pub struct Open {
    connection: Connection,
    /// Received after the head of the answer.
    rest: Vec<u8>,
}

impl Open {
    /// Sends `request` and returns the head of the answer too.
    pub fn new(url: &Url, request: &str) -> Result<(Self, String), String> {
        let mut connection = connect(url, None)?;
        connection.send(request.as_bytes())?;
        let mut data = Vec::new();
        loop {
            if let Some(end) = data.windows(4).position(|w| w == b"\r\n\r\n") {
                let rest = data.split_off(end + 4);
                return Ok((Self { connection, rest }, String::from_utf8(data).map_err(|_| "the answer makes no sense")?));
            }
            if data.len() > 64 * 1024 || !connection.receive(&mut data)? {
                return Err("the answer makes no sense".into());
            }
        }
    }

    pub fn send(&mut self, data: &[u8]) -> Result<(), String> {
        self.connection.send(data)
    }

    /// See [`Stream::receive_or`]; `true` with it if the connection has ended.
    pub fn receive_or(&mut self, out: &mut Vec<u8>, other: Cap, buf: &mut [u8; MAX_MESSAGE], wait: Wait) -> Result<(Option<Received>, bool), String> {
        if !self.rest.is_empty() {
            out.append(&mut self.rest);
            return Ok((None, false));
        }
        match &mut self.connection {
            Connection::Secure(s) => s.receive_or(out, other, buf, wait),
            Connection::Plain(s) => match s.receive_or(out, other, buf, wait) {
                Err(SysError::TimedOut) => Ok((None, false)),
                r => Ok((r.map_err(|e| format!("{e:?}"))?, s.has_ended())),
            },
        }
    }
}

fn connect(url: &Url, authority: Option<&[u8]>) -> Result<Connection, String> {
    let stream = Stream::connect(url.place(), url.port, TIMEOUT_MS).map_err(|e| e.to_string())?;
    Ok(if url.secure {
        Connection::Secure(Secure::connect(stream, url.place(), tls::config(authority)?)?)
    } else {
        Connection::Plain(stream)
    })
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
    for _ in 0..=MAX_REDIRECTS {
        let answer = ask(&url, authority, compressed, &Extras::default())?;
        let at = |e: &str| format!("{}: {e}", url.host);
        url = match (answer.head.status, answer.moved()) {
            (_, Some(to)) => follow(&url, to).map_err(at)?,
            (200, _) => return Ok(answer),
            (404, _) => return Err(at("there is no such page (404)")),
            (status, _) => return Err(at(&format!("the server answered {status}"))),
        }
    }
    Err(format!("{}: {TOO_MANY}", url.host))
}

pub const TOO_MANY: &str = "too many redirections";

/// Where a redirection from `url` leads, if it may be followed.
pub fn follow(url: &Url, to: &str) -> Result<Url, &'static str> {
    let next = url.join(to).ok_or("it leads to an invalid address")?;
    if url.secure && !next.secure {
        return Err("it leads to an address that is not secure");
    }
    Ok(next)
}

/// Asks for `url` once: the answer may be a redirection (see [`Download::moved`]) or an error.
pub fn ask(url: &Url, authority: Option<&[u8]>, compressed: bool, extras: &Extras) -> Result<Download, String> {
    ask_with(url, authority, compressed, extras, &mut |_, _| None)
}

/// Like [`ask`]. `part` gives the next part of a file of the form: its number, and from where on.
pub fn ask_with(url: &Url, authority: Option<&[u8]>, compressed: bool, extras: &Extras, part: Part) -> Result<Download, String> {
    let at = |e: String| format!("{}: {e}", url.host);
    let mut connection = connect(url, authority).map_err(at)?;
    connection.send(url.request(compressed, extras).as_bytes()).map_err(at)?;
    if let Some(form) = &extras.form {
        send_form(form, &mut connection, part).map_err(at)?;
    }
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
    data.drain(..used);
    Ok(Download {
        length: head.length,
        url: url.clone(),
        head,
        connection,
        rest: data,
    })
}

/// See [`ask_with`].
pub type Part<'a> = &'a mut dyn FnMut(usize, u64) -> Option<Vec<u8>>;

/// Exactly as long as [`Form::len`] says, or an error.
fn send_form(form: &Form, connection: &mut Connection, part: Part) -> Result<(), String> {
    let mut sent = 0;
    let mut send = |data: &[u8]| if data.is_empty() { Ok(()) } else { connection.send(data) };
    for (i, (at, len)) in form.files.iter().enumerate() {
        send(form.data.get(sent..*at).unwrap_or(&[]))?;
        sent = *at;
        let mut done = 0;
        while done < *len {
            let data = part(i, done).filter(|d| !d.is_empty()).ok_or("a file to be sent could not be read")?;
            let fits = data.len().min((*len - done).min(usize::MAX as u64) as usize);
            send(&data[..fits])?;
            done += fits as u64;
        }
    }
    send(form.data.get(sent..).unwrap_or(&[]))
}

impl Download {
    /// Where the server says it is instead, for [`follow`].
    pub fn moved(&self) -> Option<&str> {
        self.head.location.as_deref().filter(|_| matches!(self.head.status, 301 | 302 | 303 | 307 | 308))
    }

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
