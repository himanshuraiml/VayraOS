//! The program that runs the scripts of the page that is shown, seen from the Browser. A
//! page may have taken it over, so it gets nothing but what the page may have, and whatever
//! it says is checked like something from a stranger.

use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::vec::Vec;

use vayra_script::codes::tell;
use vayra_user::http::{is_token, may_add, Extras, Form, Url};
use vayra_user::*;

/// Messages that wait because the program is busy. A page that lets more come together
/// does not get the rest.
const MAX_WAITING: usize = 200;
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

pub struct Live {
    pub pid: u64,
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

    pub fn tell(&mut self, what: i32, text: String) {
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

    pub fn end(self) {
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
}

/// Reads what a script of the page at `page` asks for. `Err` with its number if it may not:
/// to other sites only what every page could send with a form.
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
    for _ in 0..next()?.parse::<usize>().ok().filter(|n| *n <= 200)? / 2 {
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
    let own = url.origin() == page.origin();
    let harmless = |name: &str| ["accept", "accept-language", "content-language"].iter().any(|h| name.eq_ignore_ascii_case(h));
    let plain = kind.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    let usual = matches!(method.as_str(), "GET" | "POST")
        && headers.iter().all(|h| harmless(&h.0))
        && matches!(plain.as_str(), "" | "text/plain" | "application/x-www-form-urlencoded" | "multipart/form-data");
    let known = matches!(method.as_str(), "GET" | "POST" | "PUT" | "PATCH" | "DELETE") && is_token(&method);
    if !known || !own && !usual || page.secure && !url.secure {
        return Some(Err(id));
    }
    let has_data = method != "GET" && (!rest.is_empty() || method != "DELETE");
    let form = has_data.then(|| Form { kind: if kind.is_empty() { "text/plain".into() } else { kind }, data: rest.as_bytes().to_vec() });
    let extras = Extras { origin: page.origin(), form, method, headers, raw: true, ..Extras::default() };
    Some(Ok(Request { id, url, extras, no_cookies: credentials == "omit" }))
}
