//! The program that runs the scripts of the page that is shown, seen from the Browser. A
//! page may have taken it over, so it gets nothing but what the page may have, and whatever
//! it says is checked like something from a stranger.

use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use vayra_script::codes::tell;
use vayra_user::http::{is_token, may_add, Extras, Form, Url};
use vayra_user::*;
use vayra_web::policy::Kind;
use vayra_web::socket::{BROKEN, NO_CODE};

/// Messages that wait because the program is busy. A page that lets more come together
/// does not get the rest.
const MAX_WAITING: usize = 200;
/// The same for what arrives on connections that stay open. If there is more, they end.
const MAX_ARRIVED: usize = 2000;
/// Bytes of it together, for each program.
const MAX_HELD: usize = 32 << 20;
const MAX_SOCKETS: usize = 6;
/// So long the program has to say whether a click is dealt with.
const ANSWER_MS: u64 = 4000;

/// What usually follows a click or Enter.
#[derive(Clone, Copy, PartialEq)]
pub enum After {
    Nothing,
    /// Follow or press the element with this number.
    Follow(u32),
    /// Send the form of this field.
    Submit(u32),
}

/// A connection that stays open, held by a program of its own (`websock`).
struct Socket {
    pid: u64,
    /// Its number for the script.
    id: u32,
    to: Option<Cap>,
    /// What waits until the program is there or ready.
    waiting: VecDeque<(u8, Vec<u8>)>,
}

impl Socket {
    /// `true` if there is something left.
    fn pump(&mut self) -> bool {
        let Some(to) = self.to else { return false };
        while let Some((what, content)) = self.waiting.front() {
            match scripts::send_bytes(to, *what, content, false) {
                Err(SysError::WouldBlock | SysError::NoMemory) => return true,
                _ => drop(self.waiting.pop_front()),
            }
        }
        false
    }
}

pub struct Live {
    pub pid: u64,
    sockets: Vec<Socket>,
    /// Pages of the history with the same number are this one.
    pub serial: u64,
    pub url: Url,
    to: Option<Cap>,
    waiting: VecDeque<(u8, String)>,
    after: VecDeque<(u64, After)>,
    /// Events that change fields, so far.
    pub events: u32,
    /// The user has done something on the page, so it may lead to others.
    pub touched: bool,
    /// It has sent a page.
    pub has_shown: bool,
    /// What the page keeps, if it is not saved yet.
    pub store: Option<String>,
    pub saved_at: u64,
}

impl Live {
    pub fn new(pid: u64, serial: u64, url: Url) -> Self {
        Self {
            pid,
            sockets: Vec::new(),
            serial,
            url,
            to: None,
            waiting: VecDeque::new(),
            after: VecDeque::new(),
            events: 0,
            touched: false,
            has_shown: false,
            store: None,
            saved_at: 0,
        }
    }

    pub fn connect(&mut self, cap: Cap) {
        if let Some(old) = self.to.replace(cap) {
            let _ = old.close();
        }
        self.pump();
    }

    /// Never waits for the program: it may be waiting for the Browser.
    pub fn send(&mut self, what: u8, text: String) {
        if self.waiting.len() < MAX_WAITING {
            self.waiting.push_back((what, text));
        }
        self.pump();
    }

    /// What another page says. If the program does not read it, it is lost.
    pub fn post(&mut self, text: String) {
        if self.waiting.iter().map(|w| w.1.len()).sum::<usize>() + text.len() <= MAX_HELD {
            self.send(tell::POSTED as u8, text);
        }
    }

    pub fn tell(&mut self, what: i32, text: String) {
        if what == tell::MOVE && self.waiting.back().is_some_and(|w| w.0 == what as u8) {
            self.waiting.pop_back(); // Only the newest place matters.
        }
        if [tell::CLICK, tell::INPUT, tell::ENTER, tell::CHOICE].contains(&what) {
            self.events += 1;
            self.touched = true;
        }
        self.send(what as u8, text);
    }

    /// Like [`Self::tell`]; `after` is done if the program does not object.
    pub fn ask(&mut self, what: i32, text: String, after: After) {
        self.after.push_back((time_ms() + ANSWER_MS, after));
        self.tell(what, text);
    }

    /// Sends what waits. `true` if there is something left.
    pub fn pump(&mut self) -> bool {
        let sockets = self.sockets.iter_mut().fold(false, |left, s| s.pump() | left);
        self.pump_own() || sockets
    }

    fn pump_own(&mut self) -> bool {
        let Some(to) = self.to else { return false };
        while let Some((what, text)) = self.waiting.front() {
            match scripts::send(to, *what, text, false) {
                Err(SysError::WouldBlock | SysError::NoMemory) => return true,
                _ => drop(self.waiting.pop_front()),
            }
        }
        false
    }

    /// The program has answered.
    pub fn done(&mut self, go: bool) -> After {
        let after = self.after.pop_front().map_or(After::Nothing, |a| a.1);
        if go { after } else { After::Nothing }
    }

    /// The user does not wait for a script that is stuck. When to look again, too.
    pub fn overdue(&mut self) -> Result<After, Option<u64>> {
        match self.after.front_mut() {
            Some((until, after)) if *until <= time_ms() && *after != After::Nothing => {
                // Its answer still comes, but then nothing is left to do.
                Ok(core::mem::replace(after, After::Nothing))
            }
            Some((until, after)) if *after != After::Nothing => Err(Some(until.saturating_sub(time_ms()))),
            _ => Err(None),
        }
    }

    /// The script is told that a connection is closed.
    fn closed(&mut self, id: u32, code: u16, fine: bool, reason: &str) {
        self.send(tell::SOCKET as u8, format!("{id}\0close\0{code}\0{}\0{}", fine as u8, reason.replace('\0', "")));
    }

    /// What a script wants with a connection. `open` starts the program for an address and the
    /// protocols, if that is allowed.
    pub fn socket_wants(&mut self, text: &str, open: impl FnOnce(&str, &str) -> Option<u64>) {
        let mut parts = text.splitn(3, '\0');
        let (Some(Ok(id)), Some(what), Some(content)) = (parts.next().map(str::parse::<u32>), parts.next(), parts.next()) else { return };
        if what == "open" {
            let (address, protocols) = content.split_once('\0').unwrap_or((content, ""));
            let known = self.sockets.len() >= MAX_SOCKETS || self.sockets.iter().any(|s| s.id == id);
            match if known { None } else { open(address, protocols) } {
                Some(pid) => self.sockets.push(Socket { pid, id, to: None, waiting: VecDeque::new() }),
                None => self.closed(id, BROKEN, false, ""),
            }
            return;
        }
        let Some(i) = self.sockets.iter().position(|s| s.id == id) else { return };
        let socket = &mut self.sockets[i];
        let message = match what {
            "text" => (sockets::TEXT, content.as_bytes().to_vec()),
            "data" => (sockets::DATA, content.chars().map(|c| c as u8).collect()),
            "close" if socket.to.is_none() => return self.drop_socket(i),
            "close" => {
                let (code, reason) = content.split_once('\0').unwrap_or((content, ""));
                (sockets::CLOSE, [&code.parse().unwrap_or(NO_CODE).to_le_bytes()[..], &reason.as_bytes()[..reason.len().min(123)]].concat())
            }
            _ => return,
        };
        socket.waiting.push_back(message);
        if socket.waiting.len() > MAX_ARRIVED || socket.waiting.iter().map(|w| w.1.len()).sum::<usize>() > MAX_HELD {
            return self.drop_socket(i);
        }
        socket.pump();
    }

    fn drop_socket(&mut self, i: usize) {
        let socket = self.sockets.remove(i);
        let _ = kill(socket.pid);
        if let Some(cap) = socket.to {
            let _ = cap.close();
        }
        self.closed(socket.id, BROKEN, false, "");
    }

    pub fn has_socket(&self, pid: u64) -> bool {
        self.sockets.iter().any(|s| s.pid == pid)
    }

    /// Something from the program of a connection; `None` if it has ended. Nothing in it is
    /// trusted. Returns whether `cap` is still needed.
    pub fn socket_says(&mut self, pid: u64, message: Option<&[u8]>, cap: Option<Cap>) -> bool {
        let Some(i) = self.sockets.iter().position(|s| s.pid == pid) else { return false };
        let Some(message) = message else {
            self.drop_socket(i);
            return false;
        };
        let socket = &mut self.sockets[i];
        let id = socket.id;
        if message.first() == Some(&sockets::HELLO) && socket.to.is_none() {
            socket.to = cap;
            socket.pump();
            return true;
        }
        let Some((what, content)) = scripts::read_bytes(message, cap) else { return false };
        let news = match what {
            sockets::OPENED => format!("{id}\0open\0{}", String::from_utf8_lossy(&content)),
            sockets::TEXT => format!("{id}\0text\0{}", String::from_utf8_lossy(&content)),
            sockets::DATA => format!("{id}\0data\0{}", content.iter().map(|b| *b as char).collect::<String>()),
            sockets::CLOSE => {
                let Some(([a, b, fine], reason)) = content.split_first_chunk::<3>() else { return false };
                let (code, fine, reason) = (u16::from_le_bytes([*a, *b]), *fine == 1, String::from_utf8_lossy(reason).into_owned());
                if let Some(cap) = self.sockets.remove(i).to {
                    let _ = cap.close();
                }
                self.closed(id, code, fine, &reason);
                return false;
            }
            _ => return false,
        };
        let held: usize = self.waiting.iter().map(|w| w.1.len()).sum();
        if self.waiting.len() > MAX_ARRIVED || held + news.len() > MAX_HELD {
            self.drop_socket(i);
        } else {
            self.waiting.push_back((tell::SOCKET as u8, news));
            self.pump_own();
        }
        false
    }

    pub fn end(self) {
        for socket in self.sockets {
            let _ = kill(socket.pid);
            if let Some(cap) = socket.to {
                let _ = cap.close();
            }
        }
        let _ = kill(self.pid);
        if let Some(cap) = self.to {
            let _ = cap.close();
        }
    }
}

/// What a script wants to load.
pub struct Request {
    pub id: u32,
    pub url: Url,
    pub extras: Extras,
    pub no_cookies: bool,
    pub kind: Kind,
}

/// Reads what a script of the page at `page` asks for. `Err` with its number if it may not.
pub fn read_request(text: &str, page: &Url) -> Option<Result<Request, u32>> {
    let mut rest = text;
    let mut next = || {
        let (part, after) = rest.split_once('\0')?;
        rest = after;
        Some(part)
    };
    let id = next()?.parse().ok()?;
    let (method, address, credentials) = (next()?.to_ascii_uppercase(), next()?, next()?);
    let mut headers = Vec::new();
    let mut kind = String::new();
    for _ in 0..next()?.parse::<usize>().ok().filter(|n| *n <= 100)? {
        let (name, value) = (next()?, next()?);
        if name.eq_ignore_ascii_case("content-type") {
            kind = value.into();
        } else if may_add(name) && value.len() <= 8000 {
            headers.push((String::from(name), String::from(value)));
        }
    }
    let Some(mut url) = Url::parse(&vayra_web::encode_address(address.split('#').next().unwrap_or(""))) else { return Some(Err(id)) };
    if page.secure && !url.secure && url.port == 80 {
        (url.secure, url.port) = (true, 443);
    }
    let known = matches!(method.as_str(), "GET" | "POST" | "PUT" | "PATCH" | "DELETE") && is_token(&method);
    if !known || page.secure && !url.secure {
        return Some(Err(id));
    }
    let (is_text, data) = rest.split_once('\0').map(|(how, data)| (how != "b", data))?;
    let data = if is_text { data.as_bytes().to_vec() } else { data.chars().map(|c| c as u8).collect() };
    // What is loaded to be drawn is a picture for the policy. Nothing else is handed over then.
    let kind_of = if credentials == "picture" && method == "GET" && headers.is_empty() { Kind::Picture } else { Kind::Connect };
    let has_data = method != "GET" && (!data.is_empty() || method != "DELETE");
    let form = has_data.then(|| Form::new(if kind.is_empty() { "text/plain" } else { &kind }, data));
    let extras = Extras { origin: page.origin(), form, method, headers, raw: true, ..Extras::default() };
    Some(Ok(Request { id, url, extras, no_cookies: credentials == "omit", kind: kind_of }))
}
