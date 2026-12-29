//! `webscript`: runs the scripts of one page for the Browser. It has no files, no network and
//! no windows; all it can do is ask the Browser, which decides what a page may do.
#![no_std]
#![no_main]

extern crate alloc;

mod letters;

use alloc::boxed::Box;
use alloc::collections::{BTreeMap, BTreeSet, VecDeque};
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;

use new_os_hal::http::Url;
use vayra_picture::canvas::{to_bytes, to_text, Boards};
use vayra_script::codes::{ask, tell};
use vayra_script::{Engine, Host, Names, DOM};
use vayra_user::*;
use vayra_web::policy::{Inline, Kind, Policy};
use vayra_web::Document;

entry!(main);

const MEMORY: usize = 448 << 20;
/// Of 2 MiB; the rest is for our own functions, which scripts call. Large sites need so much.
const STACK: usize = 1536 << 10;
/// A script that runs longer is stopped.
const MOST_MS: u64 = 10_000;
/// A script file that takes longer is left out.
const LOAD_MS: u64 = 30_000;
/// In one answer to `dom.js`.
const MAX_RANDOM: usize = 1024;

/// What the main loop and the engine share.
struct World {
    /// Of the page that is being sent.
    part: String,
    /// Of modules.
    names: Names,
    browser: Cap,
    inbox: Cap,
    /// Arrived while a script was waiting for something else.
    held: VecDeque<(u8, String)>,
    asked_for: BTreeSet<String>,
    /// Text of scripts; `None` if it could not be loaded.
    scripts: BTreeMap<String, Option<String>>,
    cookies: String,
    /// When the script that runs has had enough time.
    late: u64,
    /// Events from the user that have been dealt with.
    events: u32,
    /// The Browser has not shown the last page yet.
    busy: bool,
    /// Minutes to add to get UTC.
    zone: i32,
    /// Its address.
    page: String,
    policy: Policy,
    /// Addresses of scripts that were allowed for their nonce, and which script asked for
    /// which module.
    trusted: BTreeSet<String>,
    asked_by: BTreeMap<String, String>,
    /// What scripts have drawn.
    boards: Boards,
    letters: letters::Shared,
}

struct Page(Rc<RefCell<World>>);

/// Pixels of a picture that is read from a file.
const MAX_PICTURE: usize = 16_000_000;

/// See [`ask::ALLOWED`].
fn is_allowed(policy: &Policy, text: &str) -> bool {
    let mut parts = text.split('\0');
    let mut next = || parts.next().unwrap_or("");
    let (what, of, nonce, added) = (next(), next(), next(), next() == "1");
    match what {
        "any" => policy.is_empty(),
        "picture" => policy.allows(Kind::Picture, of, "", false),
        "script" => added && policy.trusts_added() || policy.allows(Kind::Script, of, nonce, false),
        "text" => policy.allows_text(Inline::Script, of, nonce),
        "handler" => policy.allows_text(Inline::Handler, of, ""),
        "eval" => policy.allows_text(Inline::Eval, "", ""),
        "base" => policy.allows(Kind::Base, of, "", false),
        "connect" => policy.allows(Kind::Connect, of, "", false),
        _ => false,
    }
}

impl World {
    fn send(&self, what: u8, text: &str) {
        // Without the Browser there is nothing left to do.
        if scripts::send(self.browser, what, text, true) == Err(SysError::Closed) {
            exit(0);
        }
    }

    /// Waits for a message, at most `ms` (0 for ever).
    fn receive(&mut self, ms: u64) -> Option<(u8, String)> {
        let mut buf = [0; MAX_MESSAGE];
        match self.inbox.receive_within(&mut buf, ms) {
            Ok(r) => {
                let message = scripts::read(&buf[..r.len], r.cap);
                if let Some(cap) = r.cap {
                    let _ = cap.close();
                }
                let (what, text) = message?;
                match what {
                    scripts::COOKIES => self.cookies = text,
                    scripts::SCRIPT => {
                        let mut parts = text.splitn(3, '\0');
                        let (address, ok, text) = (parts.next()?, parts.next()?, parts.next()?);
                        self.scripts.insert(address.into(), (ok == "1").then(|| text.into()));
                    }
                    _ => return Some((what, text)),
                }
                None
            }
            Err(SysError::TimedOut) => None,
            Err(_) => exit(0),
        }
    }

    fn want(&mut self, address: &str) {
        if !self.scripts.contains_key(address) && self.asked_for.insert(address.into()) {
            self.send(ask::WANT as u8, address);
        }
    }

    fn script(&mut self, address: &str) -> Option<String> {
        self.want(address);
        let start = time_ms();
        while !self.scripts.contains_key(address) && time_ms() < start + LOAD_MS {
            let message = self.receive(1000);
            self.held.extend(message);
        }
        // Each script has its own time, and nobody needs its text twice.
        self.late = time_ms() + MOST_MS;
        self.asked_for.remove(address);
        self.scripts.remove(address)?
    }

    /// The answer to a [`ask::FETCH`] with this number.
    fn wait_for(&mut self, id: &str) -> Option<String> {
        let is_it = |m: &(u8, String)| m.0 as i32 == tell::ANSWER && m.1.split('\0').next() == Some(id);
        let end = time_ms() + LOAD_MS;
        while time_ms() < end {
            if let Some(i) = self.held.iter().position(is_it) {
                self.late = time_ms() + MOST_MS;
                return self.held.remove(i).map(|m| m.1);
            }
            let message = self.receive(1000);
            self.held.extend(message);
        }
        None
    }

    /// See [`ask::BOARD`].
    fn board(&mut self, text: &str) -> Option<String> {
        let mut parts = text.splitn(4, '\0');
        let (what, id) = (parts.next()?, parts.next()?);
        match what {
            "png" => {
                let p = self.boards.picture(id.parse().ok()?)?;
                Some(to_text(&pictures::Picture { pixels: p.pixels.clone(), w: p.w, h: p.h }.to_png()))
            }
            "decode" => {
                let data = to_bytes(text.splitn(3, '\0').nth(2)?);
                let p = pictures::decode_for(&data, (0, 0), MAX_PICTURE)??.0;
                let size = format!("{} {}", p.w, p.h);
                self.boards.set(id.parse().ok()?, vayra_picture::Picture { pixels: p.pixels, w: p.w, h: p.h }).then_some(size)
            }
            "show" => {
                let id = id.parse().ok()?;
                if text.ends_with("\x001") {
                    self.boards.touch(id);
                }
                let (from, to) = self.boards.changed(id)?;
                let picture = self.boards.picture(id)?;
                let head = [parts.next()?.parse().ok()?, picture.w as u32, picture.h as u32, from as u32].map(u32::to_le_bytes).concat();
                let rows = &picture.pixels[from * picture.w..to * picture.w];
                let content = [&head[..], &rows.iter().flat_map(|p| p.to_le_bytes()).collect::<Vec<u8>>()].concat();
                if scripts::send_bytes(self.browser, scripts::DRAWN, &content, true).is_ok() {
                    self.busy = true;
                }
                None
            }
            _ => self.boards.answer(text, &mut self.letters),
        }
    }

    /// Notes a script that has the nonce of the page.
    fn trust(&mut self, text: &str, fine: bool) {
        let mut parts = text.split('\0');
        let mut next = || parts.next().unwrap_or("");
        let (what, of, nonce) = (next(), next(), next());
        if fine && self.policy.knows_nonce(nonce) {
            let address = if what == "text" { self.page.clone() } else { of.into() };
            self.trusted.insert(address);
        }
    }

    fn may_import(&mut self, address: &str) -> bool {
        let trusted = self.asked_by.contains_key(address);
        let fine = self.policy.allows_import(address, trusted);
        if fine && trusted {
            self.trusted.insert(address.into());
        }
        fine
    }

    /// What the page sees until the Browser says what it made of it.
    fn set_cookie(&mut self, line: &str) {
        let mut parts = line.split(';').map(str::trim);
        let first = parts.next().unwrap_or("");
        let (name, value) = first.split_once('=').unwrap_or(("", first));
        let ends = parts.any(|p| {
            let (k, v) = p.split_once('=').unwrap_or((p, ""));
            k.eq_ignore_ascii_case("max-age") && v.trim().parse::<i64>().is_ok_and(|n| n <= 0) || k.eq_ignore_ascii_case("expires") && v.contains("1970")
        });
        let same = |c: &&str| c.split_once('=').map_or("", |c| c.0) != name.trim();
        let mut all: Vec<String> = self.cookies.split("; ").filter(|c| !c.is_empty()).filter(same).map(String::from).collect();
        if !ends {
            all.push(format!("{}={}", name.trim(), value.trim()));
        }
        self.cookies = all.join("; ");
    }
}

impl Host for Page {
    fn ask(&mut self, what: i32, text: &str) -> Option<String> {
        let mut w = self.0.borrow_mut();
        match what {
            ask::PARSE => return Some(Document::parse_with_comments(text).to_records()),
            ask::PART => w.part.push_str(text),
            ask::SHOW => {
                w.busy = true;
                let part = core::mem::take(&mut w.part);
                let text = format!("{}\0{part}{text}", w.events);
                w.send(what as u8, &text);
            }
            ask::COOKIES => return Some(w.cookies.clone()),
            ask::SET_COOKIE => {
                w.set_cookie(text);
                w.send(what as u8, text);
            }
            ask::WANT => w.want(text),
            ask::ALLOWED => {
                let fine = is_allowed(&w.policy, text);
                w.trust(text, fine);
                return Some(String::from(if fine { "1" } else { "0" }));
            }
            ask::MODULE if !w.may_import(text) => {
                w.send(ask::LOG as u8, &format!("refused by the policy of the page: {text}"));
                return None;
            }
            ask::SCRIPT | ask::MODULE => return w.script(text),
            ask::NAMES => w.names = Names::new(text),
            ask::RESOLVE => {
                let (base, name) = text.split_once('\0')?;
                let is_address = name.starts_with(['/', '.']) || name.contains("://");
                let find = || Url::parse(base)?.join(name).filter(|_| is_address).map(|u| format!("{u}"));
                let address = w.names.find(name).or_else(find)?;
                let base = String::from(base.split('#').next().unwrap_or(""));
                if !w.policy.is_empty() && w.trusted.contains(&base) {
                    w.asked_by.insert(address.clone(), base);
                }
                return Some(address);
            }
            ask::DRAW => {
                let w = &mut *w;
                w.boards.draw(text, &mut w.letters, &mut || time_ms() > w.late);
            }
            ask::BOARD => return w.board(text),
            ask::WAIT => return w.wait_for(text),
            ask::RANDOM => {
                let mut bytes = [0; MAX_RANDOM];
                let bytes = bytes.get_mut(..text.parse().ok()?)?;
                if vayra_user::random(bytes).is_err() {
                    exit(1);
                }
                return Some(bytes.iter().map(|b| format!("{b:02x}")).collect());
            }
            0..=99 => w.send(what as u8, text),
            _ => {}
        }
        None
    }

    fn error(&mut self, text: &str) {
        self.0.borrow().send(ask::LOG as u8, text);
        if text.starts_with("InternalError: out of memory") {
            // Half a page is worse than one without scripts.
            exit(scripts::NO_MEMORY);
        }
    }

    fn random(&mut self, to: &mut [u8]) {
        if vayra_user::random(to).is_err() {
            exit(1);
        }
    }

    fn nanoseconds(&mut self, real: bool) -> i64 {
        // The clock gives seconds; the rest is from the time since the start.
        let ms = time_ms();
        let since = if real { (unix_time().saturating_sub(ms / 1000)) * 1000 + ms } else { ms };
        since as i64 * 1_000_000
    }

    fn zone(&mut self, _: i64) -> i32 {
        self.0.borrow().zone
    }

    fn is_late(&mut self) -> bool {
        time_ms() > self.0.borrow().late
    }
}

fn main(_: u64) -> u32 {
    let (Some(browser), Some(begin)) = (env::console(), env::take_state()) else { return 1 };
    match run(browser, &String::from_utf8_lossy(&begin)) {
        Some(never) => never,
        None => 1,
    }
}

fn run(browser: Cap, begin: &str) -> Option<u32> {
    let both = endpoint().ok()?;
    let inbox = both.restrict(Rights::READ).ok()?;
    let theirs = both.restrict(Rights::WRITE).ok()?;
    both.close().ok()?;
    browser.send_with(&[scripts::HELLO, 0], theirs).ok()?;
    // Without the one of the Browser, waiting ends.
    theirs.close().ok()?;

    let mut parts = begin.splitn(8, '\0');
    let mut next = || parts.next();
    let (url, width, height, policy, cookies, depth, count, rest) = (next()?, next()?, next()?, next()?, next()?, next()?, next()?, next()?);
    let values = count.parse::<usize>().ok()? * 2;
    let html = rest.splitn(values + 1, '\0').last()?;
    let stored = &rest[..rest.len() - html.len()];
    let doc = Document::parse_with_comments(html);
    let policy = Policy::new(policy, url).with_page(&doc);
    let start = format!("{url}\0{width}\0{height}\0{depth}\0{count}\0{stored}{}", doc.to_records());
    drop(doc);

    let world = Rc::new(RefCell::new(World {
        names: Names::default(),
        part: String::new(),
        browser,
        inbox,
        held: VecDeque::new(),
        asked_for: BTreeSet::new(),
        scripts: BTreeMap::new(),
        cookies: cookies.into(),
        late: time_ms() + MOST_MS,
        events: 0,
        busy: false,
        policy,
        trusted: BTreeSet::new(),
        asked_by: BTreeMap::new(),
        boards: Boards::default(),
        letters: letters::Shared::default(),
        page: url.split('#').next().unwrap_or("").into(),
        zone: -env::args().get(1).and_then(|z| z.parse().ok()).unwrap_or(0),
    }));
    // The Browser needs some of what is left, too.
    let memory = MEMORY.min(free_memory() as usize / 2);
    let mut engine = Engine::new(Box::new(Page(world.clone())), memory, STACK, DOM)?;
    let mut run = |what: i32, text: &str| {
        world.borrow_mut().late = time_ms() + MOST_MS;
        engine.tell(what, text).unwrap_or_default()
    };
    run(tell::START, &start);
    drop(start);
    run(tell::RUN, "");
    let mut complete = false;
    loop {
        if !world.borrow().busy {
            run(tell::FLUSH, "");
        }
        let wait = run(tell::NEXT, "").parse::<u64>().ok();
        let message = {
            let mut w = world.borrow_mut();
            match (w.held.pop_front(), wait) {
                (Some(m), _) => Some(m),
                (_, Some(ms)) => w.receive(ms.clamp(1, 60_000)),
                (_, None) => w.receive(0),
            }
        };
        if let Some((what, text)) = message {
            let what = what as i32;
            let answer = run(what, &text);
            let mut w = world.borrow_mut();
            match what {
                tell::BOXES | tell::SEEN => w.busy = false,
                tell::CLICK | tell::INPUT | tell::ENTER | tell::CHOICE => w.events += 1,
                _ => {}
            }
            drop(w);
            if matches!(what, tell::CLICK | tell::ENTER) {
                // The Browser goes on with the page as it is now.
                run(tell::FLUSH, "");
                world.borrow().send(scripts::DONE, if answer == "1" { "1" } else { "0" });
            }
            if what == tell::BOXES && !complete {
                complete = true;
                run(tell::LOADED, "");
            }
        }
        if wait.is_some_and(|ms| ms <= 1) || world.borrow().held.is_empty() {
            run(tell::TIMERS, "");
        }
    }
}
