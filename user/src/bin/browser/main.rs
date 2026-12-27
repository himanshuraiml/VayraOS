//! Browser: shows pages from the web. Their scripts run in a program of their own
//! (`webscript`, see `live.rs`), and every download in another (`webload`).
#![no_std]
#![no_main]

extern crate alloc;

mod letters;
mod live;
mod page;

use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use letters::Letters;
use live::{After, Live};
use page::{escape, Need, Picture, View};
use vayra_user::gfx::theme::THEMES;
use vayra_user::gfx::{Canvas, Font, Rect, WHITE};
use new_os_hal::cookies::{self, From, Jar};
use vayra_user::http::{Extras, Form, Url};
use vayra_user::load::{self, Loaded};
use vayra_user::ui::{self, key, App, Event, Field, Key, Ui};
use vayra_user::windows::{ALT, SHIFT};
use vayra_user::*;
use vayra_script::codes::{ask, tell};
use vayra_web::{Document, Item};

entry!(main);

const BAR: i32 = 46;
/// Programs that load at the same time.
const MAX_LOADING: usize = 4;
const MAX_HISTORY: usize = 100;
/// A page is shown without style sheets that take longer.
const SHEETS_MS: u64 = 5000;
/// Movement of the mouse that is not a click any more.
const SLOP: i32 = 6;

/// The page on which the user can begin.
const START: &str = "<title>Browser</title><style>body{max-width:560px;margin:60px auto;padding:0 20px;text-align:center;color:#334155}
h1{color:#0d9488;margin-bottom:4px}p{line-height:1.5}</style><h1>Browser</h1>
<p>Type an address or words to search for at the top.</p>
<p><a href='https://en.wikipedia.org/'>Wikipedia</a> &middot; <a href='https://html.duckduckgo.com/html/'>Search</a>
&middot; <a href='https://news.ycombinator.com/'>Hacker News</a> &middot; <a href='https://www.gutenberg.org/'>Free books</a></p>
";
/// A link that only works on that page.
const FORGET: &str = "vayra:forget";
const COOKIES: &str = "cookies";
/// Changes whether pages may run scripts.
const SCRIPTS: &str = "vayra:scripts";
/// A file with this name says that they may not.
const NO_SCRIPTS: &str = "no-scripts";
/// A folder with what scripts keep, a file for each site.
const STORE: &str = "storage";
const MAX_STORE: usize = 2_000_000;
/// It is written at most this often.
const STORE_MS: u64 = 3000;
/// With less free memory than this, a page does without scripts and more pictures and styles.
const LEAST_FREE: u64 = 14 << 20;
/// Of so many sites.
const MAX_STORES: usize = 300;
/// Downloads that may wait.
const MAX_WISHES: usize = 300;

const SEARCH: &str = "https://html.duckduckgo.com/html/?q=";

#[derive(Clone, Copy, PartialEq)]
enum Focus {
    Page,
    Address,
    Field(usize),
}

/// A download.
struct Fetch {
    url: Url,
    job: Job,
    /// How often servers sent it to another address.
    moved: usize,
    form: Option<Form>,
    /// The page that wants it; `None` if the user does.
    from: Option<Url>,
    /// For a script: what else the request says.
    extras: Extras,
    /// It came by another site, so that must allow the page to read it.
    crossed: bool,
}

impl Fetch {
    fn new(url: Url, job: Job, from: Option<Url>) -> Self {
        let mut fetch = Self { url, job, moved: 0, form: None, from, extras: Extras::default(), crossed: false };
        fetch.crossed = fetch.is_from_other_origin();
        fetch
    }

    fn is_from_other_origin(&self) -> bool {
        self.from.as_ref().is_some_and(|f| f.origin() != self.url.origin())
    }

    fn is_from_other_site(&self) -> bool {
        self.from.as_ref().is_some_and(|f| cookies::site(&f.host) != cookies::site(&self.url.host))
    }

    /// Whether the server may get and set cookies. What a page contains from other sites
    /// may not: it could follow the user from site to site.
    fn has_cookies(&self) -> bool {
        match self.job {
            Job::Page(_) => true,
            Job::Answer(_, none) => !none && !self.crossed,
            _ => !self.is_from_other_site(),
        }
    }
}

enum Job {
    /// With the part of the address after `#`.
    Page(String),
    Part(Need),
    /// A script file of the page.
    Script,
    /// For a script: the number of its request, and whether it wants no cookies.
    Answer(u32, bool),
}

/// How the history changes when a page arrives.
#[derive(Clone, Copy, PartialEq)]
enum How {
    New,
    /// Goes to this entry.
    To(usize),
}

#[derive(Default)]
struct Visit {
    address: String,
    scroll: i32,
    /// If scripts made it: of which page ([`Live::serial`]), and their number for it.
    step: Option<(u64, u32)>,
}

struct Browser {
    letters: Letters,
    jar: Jar,
    view: View,
    /// The scripts of the page.
    live: Option<Live>,
    pages: u64,
    /// Whether pages may run scripts.
    scripts: bool,
    /// Of the page that is shown, unless the user is typing.
    address: Field,
    /// What is being opened. Not in the address bar yet: until it is there, the page of
    /// another site is still shown.
    pending: String,
    focus: Focus,
    history: Vec<Visit>,
    at: usize,
    how: How,
    scroll: (i32, i32),
    waiting: VecDeque<Fetch>,
    /// With the pid of the program that does it.
    loading: Vec<(u64, Fetch)>,
    /// Until when the page waits for style sheets.
    styles_until: Option<u64>,
    /// Style sheets that are still missing.
    sheets: usize,
    /// Scroll to this part of the page once it is arranged.
    target: Option<String>,
    /// How far down the next new page is shown, if it comes from another device.
    resume: i32,
    status: String,
    /// Where the mouse went down in the page, the scroll position then, and whether it moved.
    held: Option<((i32, i32), (i32, i32), bool)>,
    /// The page would be lost if it had to be loaded again: the user wrote something in it,
    /// or it is the answer to a form.
    unique: bool,
    /// The scroll position that the scripts know.
    told_scroll: i32,
    reports: Cap,
}

fn main(_: u64) -> u32 {
    let Ok(reports) = endpoint() else { return 1 };
    let Some(letters) = Letters::new().filter(|_| watch_children(reports).is_ok()) else { return 1 };
    let mut jar = Jar::default();
    load_cookies(&mut jar);
    let scripts = files::stat(&own_file(NO_SCRIPTS)).is_err();
    let mut app = Browser {
        letters,
        view: start_page(&jar, scripts),
        jar,
        live: None,
        pages: 0,
        scripts,
        address: Field::new(""),
        pending: String::new(),
        focus: Focus::Address,
        history: Vec::from([Visit::default()]),
        at: 0,
        how: How::New,
        scroll: (0, 0),
        waiting: VecDeque::new(),
        loading: Vec::new(),
        styles_until: None,
        sheets: 0,
        target: None,
        resume: 0,
        status: String::new(),
        held: None,
        unique: false,
        told_scroll: 0,
        reports,
    };
    // From another device: how far down, then the address.
    let state = env::take_state().and_then(|s| String::from_utf8(s).ok());
    if let Some(visits) = state.as_deref().and_then(|s| s.strip_prefix(SLEPT)) {
        app.wake(visits);
    } else if let Some((scroll, address)) = state.as_deref().and_then(|s| s.split_once(' ')) {
        app.open(address, How::New);
        app.resume = scroll.parse().unwrap_or(0);
    } else if let Some(address) = env::args().get(1) {
        app.enter(address);
    }
    ui::run("browser", (900, 560), Some(reports), &mut app)
}

/// Begins what [`App::rest`] returns: the place in the history, then for each page on a line
/// how far it was scrolled and its address.
const SLEPT: &str = "slept ";

/// The page on which the user can begin.
fn start_page(jar: &Jar, scripts: bool) -> View {
    let mut text = String::from(START);
    let sites = jar.sites(unix_time());
    if !sites.is_empty() {
        let names: Vec<String> = sites.iter().take(20).map(|s| escape(s)).collect();
        let more = if sites.len() > 20 { format!(" and {} more", sites.len() - 20) } else { String::new() };
        text += &format!("<p><small>These sites can know you again: {}{more}.<br><a href='{FORGET}'>Log out everywhere</a></small></p>", names.join(", "));
    }
    let (now, other) = if scripts { ("Pages may run scripts.", "Do not run scripts") } else { ("Pages may not run scripts. Many then work only in part.", "Run scripts") };
    text += &format!("<p><small>{now}<br><a href='{SCRIPTS}'>{other}</a></small></p>");
    View::new(None, text.as_bytes(), "text/html")
}

/// In the folder that only the Browser can use.
fn own_file(name: &str) -> String {
    windows::app("browser").map_or(String::new(), |a| files::join(&a.own_folder(), name))
}

fn cookie_file() -> String {
    own_file(COOKIES)
}

/// Where the scripts of a site keep things.
fn store_file(url: &Url) -> String {
    let name: String = url.origin().chars().map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '-' { c } else { '_' }).collect();
    files::join(&own_file(STORE), &name)
}

/// When the computer was started.
fn started() -> u64 {
    unix_time().saturating_sub(time_ms() / 1000)
}

/// Other windows of the Browser may have changed them.
fn load_cookies(jar: &mut Jar) {
    if let Ok(text) = files::read_all(&cookie_file()) {
        jar.load(&String::from_utf8_lossy(&text), started(), unix_time());
    }
}

fn save_cookies(jar: &mut Jar) {
    load_cookies(jar);
    // Without a disk they last as long as the window.
    let _ = trees::save(&cookie_file(), jar.encode(started()).as_bytes());
}

/// What a text in the address field means.
fn meaning(text: &str) -> String {
    let text = text.trim();
    let is_address = !text.contains(' ') && (text.contains('.') || text.contains("://") || text.starts_with("localhost"));
    if is_address {
        text.into()
    } else {
        let query = vayra_web::encode_form(&[(String::new(), text.into())]);
        format!("{SEARCH}{}", &query[1..])
    }
}

impl Browser {
    // Loading.

    fn enter(&mut self, text: &str) {
        if !text.trim().is_empty() {
            self.open(&meaning(text), How::New);
        }
    }

    fn stop(&mut self) {
        for (pid, _) in self.loading.drain(..) {
            let _ = kill(pid);
        }
        self.waiting.clear();
        (self.sheets, self.styles_until) = (0, None);
    }

    /// Opens an address for the user.
    /// Goes on where [`App::rest`] ended.
    fn wake(&mut self, visits: &str) {
        let (at, visits) = visits.split_once('\n').unwrap_or(("0", ""));
        let read = |line: &str| {
            let (scroll, address) = line.split_once(' ')?;
            Some(Visit { address: address.into(), scroll: scroll.parse().ok()?, step: None })
        };
        let history: Vec<Visit> = visits.lines().filter_map(read).take(MAX_HISTORY).collect();
        if history.is_empty() {
            return;
        }
        self.at = at.parse().unwrap_or(0).min(history.len() - 1);
        self.history = history;
        let Visit { address, scroll, .. } = &self.history[self.at];
        let address = address.clone();
        self.resume = *scroll;
        if !address.is_empty() {
            self.view = View::new(None, b"", "text/html");
        }
        self.open(&address, How::To(self.at));
    }

    fn open(&mut self, address: &str, how: How) {
        self.open_for(None, address, None, how);
    }

    /// Opens an address, perhaps for a page. The old page stays until the new one is there.
    fn open_for(&mut self, from: Option<Url>, address: &str, form: Option<Form>, how: How) {
        self.stop();
        self.how = how;
        self.focus = Focus::Page;
        self.target = None;
        if address.is_empty() {
            load_cookies(&mut self.jar);
            return self.show(start_page(&self.jar, self.scripts), String::new());
        }
        self.address = Field::new(&self.history[self.at].address);
        self.pending = address.into();
        let (plain, part) = address.split_once('#').unwrap_or((address, ""));
        let Some(url) = Url::parse(&vayra_web::encode_address(plain)) else {
            return self.fail(None, address, "this is not an address that can be opened");
        };
        self.status = format!("Loading {} ...", url.host);
        load_cookies(&mut self.jar);
        self.waiting.push_back(Fetch { form, ..Fetch::new(url, Job::Page(part.into()), from) });
        self.load_more();
    }

    fn load_more(&mut self) {
        while self.loading.len() < MAX_LOADING {
            let Some(fetch) = self.waiting.pop_front() else { break };
            let size = match &fetch.job {
                Job::Part(Need::Picture(_, size)) => *size,
                _ => (0, 0),
            };
            let kind = match (fetch.is_from_other_site(), &fetch.form) {
                (false, _) => From::Same,
                (true, None) => From::Link,
                (true, Some(_)) => From::Form,
            };
            let extras = Extras {
                cookies: if fetch.has_cookies() { self.jar.header(&fetch.url, kind, unix_time()) } else { String::new() },
                origin: fetch.from.as_ref().map_or(String::new(), Url::origin),
                form: fetch.form.clone(),
                ..fetch.extras.clone()
            };
            match load::start(&fetch.url.to_string(), size, &extras, self.reports) {
                Ok(pid) => self.loading.push((pid, fetch)),
                Err(_) if self.loading.is_empty() => {
                    self.status = "Not enough memory to load this".into();
                    self.waiting.clear();
                }
                Err(_) => {
                    // Once one of the others has ended.
                    self.waiting.push_front(fetch);
                    break;
                }
            }
        }
        if self.loading.is_empty() && self.waiting.is_empty() && self.status.starts_with("Loading") {
            self.status.clear();
        }
    }

    fn fail(&mut self, url: Option<Url>, address: &str, why: &str) {
        let shown = escape(address);
        let mut text = format!(
            "<title>Not opened</title><style>body{{max-width:560px;margin:60px auto;padding:0 20px;color:#334155}}h1{{font-size:24px}}p{{line-height:1.5}}</style>\
             <h1>This page could not be opened</h1><p>{}</p><p><code>{shown}</code></p>",
            escape(why)
        );
        if let Some(plain) = url.as_ref().filter(|u| u.secure && u.port == 443) {
            text += &format!(
                "<p><a href='http://{}{}'>Try without encryption</a><br><small>Others could then read and change what you see and send.</small></p>",
                plain.host,
                escape(&plain.path).replace('\'', "%27")
            );
        }
        self.show(View::new(None, text.as_bytes(), "text/html"), address.into());
    }

    /// Replaces the page.
    fn show(&mut self, view: View, address: String) {
        if let Some(old) = self.history.get_mut(self.at) {
            old.scroll = self.scroll.1;
        }
        self.end_scripts();
        self.scroll = (0, core::mem::take(&mut self.resume));
        match self.how {
            How::To(at) if at < self.history.len() => {
                self.at = at;
                if self.scroll.1 == 0 {
                    self.scroll.1 = self.history[at].scroll;
                }
                self.history[at] = Visit { address: address.clone(), scroll: self.scroll.1, step: None };
            }
            _ => {
                self.history.truncate(self.at + 1);
                self.history.push(Visit { address: address.clone(), ..Visit::default() });
                if self.history.len() > MAX_HISTORY {
                    self.history.remove(0);
                }
                self.at = self.history.len() - 1;
            }
        }
        self.address = Field::new(&address);
        self.view = view;
        self.unique = false;
        self.held = None;
        self.focus = if address.is_empty() { Focus::Address } else { Focus::Page };
        if !self.status.starts_with("Loading") {
            self.status.clear();
        }
    }

    fn arrived(&mut self, fetch: Fetch, what: Option<Loaded>, ui: &mut Ui) {
        let Fetch { url, job, moved, form, from, mut extras, mut crossed } = fetch;
        let what = match what {
            Some(Loaded::Moved(to, again)) => {
                let next = http::follow(&url, &to).and_then(|n| if moved < http::MAX_REDIRECTS { Ok(n) } else { Err(http::TOO_MANY) });
                match next {
                    Ok(url) => {
                        if from.as_ref().is_some_and(|f| f.origin() != url.origin()) {
                            // What the script said was meant for its own site.
                            crossed = true;
                            extras.headers.clear();
                        }
                        if !again && extras.method != "GET" {
                            extras.method.clear();
                        }
                        return self.waiting.push_front(Fetch { url, job, moved: moved + 1, form: form.filter(|_| again), from, extras, crossed });
                    }
                    Err(why) => Some(Loaded::Failed(format!("{}: {why}", url.host))),
                }
            }
            other => other,
        };
        let address = url.to_string();
        let is_answer = form.is_some();
        match (job, what) {
            (Job::Page(part), Some(Loaded::Content(data, kind, ..))) => {
                let shown = if part.is_empty() { address } else { format!("{address}#{part}") };
                let start = &data[..data.len().min(1000)];
                if start.contains(&0) {
                    let kind = if kind.is_empty() { "unknown" } else { &kind };
                    let why = format!("The Browser cannot show this kind of file ({kind}). In the Terminal, \"get\" with this address downloads it.");
                    return self.fail(None, &shown, &why);
                }
                let mut view = View::new(Some(url), &data, &kind);
                if let Some(next) = refresh(&view, self.scripts) {
                    // The page only leads to another one.
                    return self.open_for(view.url.clone(), &next, None, self.how);
                }
                let scripts = self.scripts && view.url.is_some() && view.doc.has_scripts();
                view.live = scripts;
                view.doc.with_scripts(scripts);
                if !part.is_empty() && self.how == How::New {
                    self.target = Some(part);
                }
                let sheets = view.wanted_sheets();
                self.sheets = sheets.len();
                self.styles_until = Some(time_ms() + if sheets.is_empty() { 0 } else { SHEETS_MS });
                ui.wake_in(SHEETS_MS);
                self.waiting.extend(sheets.into_iter().map(|(url, need)| Fetch::new(url, Job::Part(need), view.url.clone())));
                self.show(view, shown);
                self.unique = is_answer;
                if scripts {
                    self.start_scripts(ui);
                }
                if self.live.is_none() {
                    self.view.html = String::new();
                }
            }
            (Job::Page(_), Some(Loaded::Picture(pixels, (w, h), natural))) => {
                self.show(View::of_picture(Some(url), Picture { pixels, w, h }, natural), address);
            }
            (Job::Page(_), other) => {
                let why = match other {
                    Some(Loaded::Failed(why)) => why,
                    _ => "loading it failed".into(),
                };
                let address = self.pending.clone();
                self.fail(Url::parse(&vayra_web::encode_address(&address)), &address, &why);
            }
            (Job::Part(Need::Sheet(i)), what) => {
                self.sheets = self.sheets.saturating_sub(1);
                if let Some(Loaded::Content(data, kind, 200..=299, _)) = what {
                    self.view.add_sheet(i, &data, &kind);
                }
            }
            (Job::Part(_), _) if free_memory() < LEAST_FREE => self.status = "Parts of this page are missing: there is not enough memory".into(),
            (Job::Part(Need::Picture(nodes, _)), Some(Loaded::Picture(pixels, (w, h), natural))) => {
                self.view.add_picture(&nodes, Picture { pixels, w, h }, natural);
            }
            (Job::Script, what) => {
                // Else a page could look at something that is no script.
                let is_script = |kind: &str| !crossed || kind.is_empty() || ["javascript", "ecmascript"].iter().any(|k| kind.to_ascii_lowercase().contains(k));
                let text = match what {
                    Some(Loaded::Content(data, kind, 200..=299, _)) if is_script(&kind) => Some(vayra_web::decode(&data, &kind)),
                    _ => None,
                };
                // Under the address by which it was asked for.
                let address = extras.origin;
                if let Some(live) = &mut self.live {
                    live.send(scripts::SCRIPT, format!("{address}\0{}\0{}", text.is_some() as u8, text.unwrap_or_default()));
                }
            }
            (Job::Answer(id, _), what) => {
                let page = from.map_or(String::new(), |f| f.origin());
                let answer = match what {
                    Some(Loaded::Content(data, kind, status, allowed)) if !crossed || allowed == "*" || allowed == page => {
                        format!("{id}\0{status}\0{kind}\0{address}\0{}", vayra_web::decode(&data, &kind))
                    }
                    _ => format!("{id}\0\0\0\0"),
                };
                if let Some(live) = &mut self.live {
                    live.tell(tell::ANSWER, answer);
                }
            }
            _ => {}
        }
    }

    // Moving around.

    fn go(&mut self, to: usize) {
        let step = self.history.get(to).and_then(|v| v.step);
        if let (Some((serial, step)), Some(live)) = (step, &mut self.live) {
            if live.serial == serial {
                self.at = to;
                self.address = Field::new(&self.history[to].address);
                return live.tell(tell::STEP, step.to_string());
            }
        }
        if let Some(address) = self.history.get(to).map(|v| v.address.clone()) {
            self.open(&address, How::To(to));
        }
    }

    fn back(&mut self) {
        if self.at > 0 {
            self.go(self.at - 1);
        }
    }

    fn follow(&mut self, node: usize) {
        let doc = &self.view.doc;
        if doc.tag(node) != "a" {
            if self.view.doc.press(node) {
                self.view.changed();
                // Scripts want to know what was chosen or opened.
                let doc = &self.view.doc;
                let (n, on) = match doc.tag(node) {
                    "select" => (doc.chosen(node), true),
                    "summary" => (Some(doc.nodes[node].parent), doc.attr(doc.nodes[node].parent, "open").is_some()),
                    _ => (None, false),
                };
                if let (Some(live), Some(n)) = (&mut self.live, n) {
                    live.tell(tell::CHOICE, format!("{}\0{}", self.view.keys[n], on as u8));
                }
                return;
            }
            return match self.view.doc.tag(node) {
                "input" | "button" => self.submit(node),
                _ => {}
            };
        }
        let address = doc.attr(node, "href").unwrap_or("").trim().to_string();
        // Only the page that the Browser made itself has neither of these addresses.
        let own = self.view.url.is_none() && self.history[self.at].address.is_empty();
        if own && (address == FORGET || address == SCRIPTS) {
            let result = if address == FORGET {
                self.jar = Jar::default();
                let folder = own_file(STORE);
                let rest = if files::stat(&folder).is_ok() { trees::remove(&folder) } else { Ok(()) };
                trees::save(&cookie_file(), b"").and(rest)
            } else {
                self.scripts = !self.scripts;
                let file = own_file(NO_SCRIPTS);
                if self.scripts { trees::remove(&file) } else { trees::save(&file, b"") }
            };
            if let Err(e) = result {
                self.status = e;
            }
            return self.show(start_page(&self.jar, self.scripts), String::new());
        }
        if let Some(part) = address.strip_prefix('#') {
            self.target = Some(part.into());
            return;
        }
        match self.view.resolve(&address) {
            Some(url) => {
                let part = address.split_once('#').map_or(String::new(), |(_, p)| format!("#{p}"));
                self.open_for(self.view.url.clone(), &format!("{url}{part}"), None, How::New);
            }
            None if address.starts_with("javascript:") => self.status = "This link needs scripts".into(),
            None => self.status = format!("This link leads out of the web: {}", address.chars().take(60).collect::<String>()),
        }
    }

    fn submit(&mut self, node: usize) {
        let fields = &self.view.fields;
        let result = self.view.doc.submit(node, &|n| fields.get(&n).map(|f| f.text.clone()));
        match result.map(|s| (self.view.resolve(&s.address), s.post)) {
            Ok((Some(url), Some(_))) if !url.secure && self.view.url.as_ref().is_some_and(|u| u.secure) => {
                self.status = "Not sent: others could read it on the way".into();
            }
            Ok((Some(url), post)) => {
                let form = post.map(|(kind, data)| Form { kind, data: data.into_bytes() });
                self.open_for(self.view.url.clone(), &url.to_string(), form, How::New);
            }
            Ok((None, _)) => self.status = "This form leads nowhere".into(),
            Err(why) => self.status = format!("Not sent: {why}"),
        }
    }

    fn scroll_by(&mut self, x: i32, y: i32) {
        self.scroll = (self.scroll.0 + x, self.scroll.1 + y);
    }

    fn page_key(&mut self, k: Key, view: Rect) {
        let page = view.h - 40;
        match k.code {
            key::LEFT if k.modifiers & ALT != 0 => self.back(),
            key::RIGHT if k.modifiers & ALT != 0 => self.go(self.at + 1),
            key::UP => self.scroll_by(0, -50),
            key::DOWN => self.scroll_by(0, 50),
            key::LEFT => self.scroll_by(-50, 0),
            key::RIGHT => self.scroll_by(50, 0),
            key::PAGE_UP => self.scroll_by(0, -page),
            key::PAGE_DOWN => self.scroll_by(0, page),
            key::HOME => self.scroll.1 = 0,
            key::END => self.scroll.1 = i32::MAX / 2,
            _ if k.char == b' ' => self.scroll_by(0, if k.modifiers & SHIFT != 0 { -page } else { page }),
            _ => {}
        }
    }

    /// Pressing, dragging and the wheel, in the page.
    fn mouse(&mut self, ui: &Ui, view: Rect) {
        match ui.event {
            Event::Wheel(steps) => self.scroll_by(0, steps * 60),
            Event::Down { x, y, .. } if view.contains(x, y) => {
                self.focus = Focus::Page;
                self.held = Some(((x, y), self.scroll, false));
            }
            Event::Drag { x, y } => {
                if let Some((from, scroll, moved)) = &mut self.held {
                    *moved |= (x - from.0).abs() > SLOP || (y - from.1).abs() > SLOP;
                    if *moved {
                        self.scroll = (scroll.0 + from.0 - x, scroll.1 + from.1 - y);
                    }
                }
            }
            Event::Up => {
                let Some(((x, y), _, false)) = self.held.take() else { return };
                let (x, y) = (x - view.x + self.scroll.0, y - view.y + self.scroll.1);
                let link = self.view.page.link_at(x, y);
                if self.live.is_some() {
                    let hit = self.view.page.node_at(x, y).or(link).or(self.view.doc.find("body")).or(self.view.doc.find("html"));
                    let typing = link.is_some_and(|n| self.is_text_field(n));
                    let after = link.filter(|_| !typing).map_or(After::Nothing, |n| After::Follow(self.view.keys[n]));
                    if let (Some(hit), Some(live)) = (hit, &mut self.live) {
                        live.ask(tell::CLICK, format!("{}\0{x}\0{y}", self.view.keys[hit]), after);
                    }
                    if !typing {
                        return;
                    }
                }
                let Some(node) = link else { return };
                if self.is_text_field(node) {
                    self.focus = Focus::Field(node);
                    self.entered(node);
                } else {
                    self.follow(node);
                }
            }
            _ => {}
        }
    }

    fn is_text_field(&self, n: usize) -> bool {
        let doc = &self.view.doc;
        match doc.tag(n) {
            "textarea" => true,
            "input" => vayra_web::style::is_field(doc, n) && !matches!(doc.field_kind(n), "checkbox" | "radio"),
            _ => false,
        }
    }

    /// What is in a field of the page.
    fn entered(&mut self, n: usize) -> &mut Field {
        let doc = &self.view.doc;
        self.view.fields.entry(n).or_insert_with(|| {
            let text = match doc.tag(n) {
                "textarea" => doc.text(n),
                _ => doc.attr(n, "value").unwrap_or("").into(),
            };
            let mut field = if doc.field_kind(n) == "password" { Field::secret() } else { Field::default() };
            field.text = text;
            field
        })
    }

    // Drawing.

    fn bar(&mut self, ui: &mut Ui, bar: Rect) {
        let t = ui.theme;
        ui.canvas.fill(bar, t.window);
        ui.canvas.fill(Rect::new(bar.x, bar.bottom() - 1, bar.w, 1), t.border);
        let narrow = bar.w < 560;
        let busy = !self.loading.is_empty();
        let labels = if narrow { ["<", ">", if busy { "x" } else { "R" }] } else { ["Back", "Forward", if busy { "Stop" } else { "Reload" }] };
        let enabled = [self.at > 0, self.at + 1 < self.history.len(), true];
        let mut x = bar.x + 8;
        let mut pressed = None;
        for (i, label) in labels.into_iter().enumerate() {
            // "Stop" takes the place of "Reload".
            let widest = if i == 2 && !narrow { "Reload" } else { label };
            let w = Font::Ui.width(widest) + if narrow { 18 } else { 20 };
            if ui.button(Rect::new(x, bar.y + 8, w, 30), label, enabled[i]) {
                pressed = Some(i);
            }
            x += w + 6;
        }
        match pressed {
            Some(0) => self.back(),
            Some(1) => self.go(self.at + 1),
            Some(_) if busy => {
                self.stop();
                self.status = "Stopped".into();
            }
            Some(_) => self.reload(),
            None => {}
        }
        let insecure = self.view.url.as_ref().is_some_and(|u| !u.secure);
        if insecure {
            let label = "Not secure";
            let w = Font::Ui.width(label) + 16;
            let r = Rect::new(x, bar.y + 8, w, 30);
            ui.canvas.round(r, 7, 0xDC_2626);
            ui.canvas.centered(r, label, Font::Ui, WHITE);
            x += w + 6;
        }
        let r = Rect::new(x, bar.y + 8, bar.right() - x - 8, 30);
        if ui.pressed(r).is_some() {
            self.focus = Focus::Address;
            self.address = Field::new(&self.address.text);
        }
        if self.focus != Focus::Address {
            // The start of the address says most: whose page it is.
            ui.canvas.round(r, 6, t.sidebar);
            ui.canvas.outline(r, 6, t.border);
            ui.canvas.label(r.inset(8), &self.address.text, Font::Ui, t.text);
        } else if ui.key().is_some_and(|k| k.code == key::ESC) {
            self.address = Field::new(&self.history[self.at].address);
            self.focus = Focus::Page;
        } else if ui.field(r, &mut self.address) {
            let text = self.address.text.clone();
            self.enter(&text);
        }
    }

    fn reload(&mut self) {
        let address = self.history[self.at].address.clone();
        self.open(&address, How::To(self.at));
    }

    fn draw_page(&mut self, ui: &mut Ui, view: Rect) {
        let page = &self.view.page;
        let ground = if page.background >> 24 == 255 { page.background & 0xFF_FFFF } else { WHITE };
        ui.canvas.fill(view, ground);
        let place = |r: &vayra_web::layout::Rect| Rect::new(r.x - self.scroll.0 + view.x, r.y - self.scroll.1 + view.y, r.w, r.h);
        let clip = ui.canvas.set_clip(view);
        let seen = ui.canvas.clip();
        let mut fields = Vec::new();
        for item in &page.items {
            match item {
                Item::Fill { rect, color, radius } => {
                    let r = place(rect);
                    if !r.intersect(seen).is_empty() {
                        fill(&mut ui.canvas, r, *radius, *color);
                    }
                }
                Item::Outline { rect, color, width, radius } => {
                    let r = place(rect);
                    if !r.intersect(seen).is_empty() {
                        for i in 0..(*width).min(r.w / 2).min(r.h / 2) {
                            ui.canvas.outline(r.inset(i), (*radius - i).max(0), color & 0xFF_FFFF);
                        }
                    }
                }
                Item::Text { x, y, w, text, font, color, underline, strike } => {
                    let (x, y) = (x - self.scroll.0 + view.x, y - self.scroll.1 + view.y);
                    let size = font.size as i32;
                    if y + size < seen.y || y - size * 2 > seen.bottom() {
                        continue;
                    }
                    let color = if color >> 24 == 0 { continue } else { color & 0xFF_FFFF };
                    self.letters.text(&mut ui.canvas, x, y, text, *font, color);
                    let thick = (size / 16).max(1);
                    if *underline {
                        ui.canvas.fill(Rect::new(x, y + size / 8, *w, thick), color);
                    }
                    if *strike {
                        ui.canvas.fill(Rect::new(x, y - size * 3 / 10, *w, thick), color);
                    }
                }
                Item::Image { node, rect } => {
                    let r = place(rect);
                    if r.intersect(seen).is_empty() {
                        continue;
                    }
                    match self.view.picture(*node) {
                        Some(p) => ui.canvas.picture(r, &p.pixels, p.w, p.h),
                        None if r.w > 12 && r.h > 12 => {
                            ui.canvas.outline(r, 0, 0xD0_D4DA);
                            if let (Some(alt), true) = (self.view.doc.attr(*node, "alt"), r.w > 60 && r.h > 20) {
                                ui.canvas.label(r.inset(6), alt, Font::Ui, 0x80_8890);
                            }
                        }
                        None => {}
                    }
                }
                Item::Field { node, rect, .. } => fields.push((*node, place(rect))),
                Item::Link { .. } | Item::Anchor { .. } | Item::Box { .. } => {}
            }
        }
        // Fields look the same on every page: light, as most pages are.
        let theme = core::mem::replace(&mut ui.theme, &THEMES[1]);
        let (mut enter, mut typed) = (None, None);
        for (node, r) in fields {
            let active = self.focus == Focus::Field(node);
            if r.intersect(seen).is_empty() && !active {
                continue;
            }
            if self.is_text_field(node) {
                let hint = self.view.doc.attr(node, "placeholder").map(String::from);
                let field = self.entered(node);
                if active {
                    let before = field.text.clone();
                    if ui.field(r, field) {
                        enter = Some(node);
                    }
                    if field.text != before {
                        typed = Some((node, field.text.clone()));
                        self.unique = true;
                    }
                } else {
                    ui.draw_field(r, field, false);
                    if let (Some(hint), true) = (hint, field.text.is_empty()) {
                        ui.canvas.label(r.inset(8), &hint, Font::Ui, THEMES[1].muted);
                    }
                }
                continue;
            }
            let doc = &self.view.doc;
            ui.canvas.round(r, 4, WHITE);
            ui.canvas.outline(r, 4, 0x80_8890);
            if doc.tag(node) == "select" {
                let chosen = doc.chosen(node).map_or(String::new(), |o| doc.text(o));
                ui.canvas.label(Rect::new(r.x + 8, r.y, r.w - 26, r.h), chosen.trim(), Font::Ui, 0x1A_1A1A);
                for i in 0..5 {
                    ui.canvas.fill(Rect::new(r.right() - 18 + i, r.y + r.h / 2 - 2 + i, 10 - 2 * i, 1), 0x1A_1A1A);
                }
            } else if doc.attr(node, "checked").is_some() {
                ui.canvas.round(r.inset(4), 2, THEMES[1].accent);
            }
        }
        ui.theme = theme;
        ui.canvas.set_clip(clip);
        if let (Some(live), Some((node, text))) = (&mut self.live, typed) {
            live.tell(tell::INPUT, format!("{}\0{}", self.view.keys[node], text.replace('\0', "")));
        }
        match (enter, &mut self.live) {
            (Some(node), Some(live)) => {
                let key = self.view.keys[node];
                live.ask(tell::ENTER, key.to_string(), After::Submit(key));
            }
            (Some(node), None) => self.submit(node),
            _ => {}
        }
    }

    fn frame_page(&mut self, ui: &mut Ui, view: Rect) {
        if let Some(until) = self.styles_until {
            if self.sheets > 0 && time_ms() < until {
                ui.wake_in(until.saturating_sub(time_ms()));
                ui.canvas.fill(view, WHITE);
                return;
            }
            // Now it is known which pictures have a place, and how large they are.
            self.styles_until = None;
            self.view.arrange(&self.letters, (view.w, view.h));
            self.load_parts();
        }
        self.view.arrange(&self.letters, (view.w, view.h));
        self.mouse(ui, view);
        match (self.focus, ui.key()) {
            (Focus::Page, Some(k)) => {
                self.page_key(k, view);
                self.tell_key(k);
            }
            (Focus::Field(_), Some(k)) if k.code == key::ESC => self.focus = Focus::Page,
            _ => {}
        }
        self.view.arrange(&self.letters, (view.w, view.h));
        if let Some(target) = self.target.take() {
            self.scroll.1 = match target.as_str() {
                "" | "top" => 0,
                _ => self.view.page.anchor(&self.view.doc, &target).unwrap_or(self.scroll.1),
            };
        }
        let page = &self.view.page;
        self.scroll.0 = self.scroll.0.clamp(0, (page.width - view.w).max(0));
        self.scroll.1 = self.scroll.1.clamp(0, (page.height - view.h).max(0));
        self.draw_page(ui, view);
        self.tell_boxes((view.w, view.h));
        let (first, total) = (self.scroll.1 as usize, self.view.page.height as usize);
        let bar = core::mem::replace(&mut ui.theme, &THEMES[1]);
        ui.scrollbar(view, first, view.h as usize, total);
        ui.theme = bar;
    }
}

fn fill(canvas: &mut Canvas, r: Rect, radius: i32, color: u32) {
    let (alpha, color) = (color >> 24, color & 0xFF_FFFF);
    match (alpha, radius) {
        (0, _) => {}
        (255, 0) => canvas.fill(r, color),
        (255, _) => canvas.round(r, radius, color),
        _ => canvas.round_alpha(r, radius, color, alpha),
    }
}

/// Where `<meta http-equiv="refresh">` leads, if at once and not to the page itself. Some
/// are only for browsers without scripts.
fn refresh(view: &View, scripts: bool) -> Option<String> {
    let doc = &view.doc;
    let hidden = |n: usize| scripts && core::iter::successors(Some(n), |n| (*n != 0).then(|| doc.nodes[*n].parent)).any(|n| doc.tag(n) == "noscript");
    let is_refresh = |n: &usize| doc.tag(*n) == "meta" && !hidden(*n) && doc.attr(*n, "http-equiv").is_some_and(|h| h.eq_ignore_ascii_case("refresh"));
    let content = doc.attr((0..doc.nodes.len()).find(is_refresh)?, "content")?;
    let (wait, rest) = content.split_once([';', ','])?;
    let rest = rest.trim();
    let address = if rest.get(..4)?.eq_ignore_ascii_case("url=") { &rest[4..] } else { rest };
    let url = view.resolve(address.trim_matches(['"', '\'', ' ']))?;
    (wait.trim().parse::<f32>().ok()? < 5.0 && Some(&url) != view.url.as_ref()).then(|| url.to_string())
}

impl Browser {
    // Scripts.

    fn start_scripts(&mut self, ui: &mut Ui) {
        let Some(url) = self.view.url.clone() else { return };
        let stored = files::read_all(&store_file(&url)).ok().and_then(|s| String::from_utf8(s).ok());
        let stored = stored.filter(|s| !s.is_empty() && s.split('\0').count() % 2 == 0);
        let count = stored.as_ref().map_or(0, |s| s.split('\0').count() / 2);
        let stored = stored.map_or(String::new(), |s| s + "\0");
        let part = self.history[self.at].address.split_once('#').map_or(String::new(), |(_, p)| format!("#{}", p.replace('\0', "")));
        let cookies = self.jar.for_scripts(&url, unix_time());
        let begin = format!("{url}{part}\0{}\0{}\0{cookies}\0{count}\0{stored}{}", ui.area.w, ui.area.h - BAR, self.view.html);
        match scripts::start(&begin, settings::load_zone(), self.reports) {
            Ok(pid) => {
                self.pages += 1;
                self.history[self.at].step = Some((self.pages, 0));
                self.live = Some(Live::new(pid, self.pages, url));
            }
            Err(_) => {
                self.status = "Not enough memory for the scripts of this page".into();
                self.view.live = false;
                self.view.doc.with_scripts(false);
                self.view.changed();
            }
        }
    }

    fn end_scripts(&mut self) {
        if let Some(live) = self.live.take() {
            save_store(&live);
            live.end();
        }
    }

    /// Messages that wait, answers that do not come, and what is to be saved.
    fn look_after_scripts(&mut self, ui: &mut Ui) {
        let Some(live) = &mut self.live else { return };
        if live.pump() {
            ui.wake_in(20);
        }
        if live.store.is_some() {
            let since = time_ms().saturating_sub(live.saved_at);
            if since >= STORE_MS {
                save_store(live);
                (live.store, live.saved_at) = (None, time_ms());
            } else {
                ui.wake_in(STORE_MS - since);
            }
        }
        match live.overdue() {
            Ok(after) => self.do_after(after),
            Err(Some(ms)) => ui.wake_in(ms + 1),
            Err(None) => {}
        }
    }

    fn do_after(&mut self, after: After) {
        match after {
            After::Follow(key) => {
                if let Some(n) = self.view.node(key) {
                    self.follow(n);
                }
            }
            After::Submit(key) => {
                if let Some(n) = self.view.node(key) {
                    self.submit(n);
                }
            }
            After::Nothing => {}
        }
    }

    /// Loads what the page needs and has not asked for yet.
    fn load_parts(&mut self) {
        let mut parts = self.view.wanted_sheets();
        parts.extend(self.view.wanted_pictures());
        self.waiting.extend(parts.into_iter().map(|(url, need)| Fetch::new(url, Job::Part(need), self.view.url.clone())));
        self.load_more();
    }

    fn tell_cookies(&mut self) {
        if let Some(live) = &mut self.live {
            let text = self.jar.for_scripts(&live.url, unix_time());
            live.send(scripts::COOKIES, text);
        }
    }

    fn tell_boxes(&mut self, size: (i32, i32)) {
        let Some(live) = &mut self.live else { return };
        let (x, y) = self.scroll;
        if core::mem::take(&mut self.view.moved) {
            let boxes = self.view.boxes();
            live.tell(tell::BOXES, format!("{x}\0{y}\0{}\0{}\0{}\0{boxes}", size.0, size.1, self.view.page.height));
            self.told_scroll = y;
        } else if self.told_scroll != y {
            self.told_scroll = y;
            live.tell(tell::SCROLLED, y.to_string());
        }
    }

    fn tell_key(&mut self, k: Key) {
        let name = match k.code {
            key::ESC => "Escape".into(),
            key::LEFT => "ArrowLeft".into(),
            key::RIGHT => "ArrowRight".into(),
            key::UP => "ArrowUp".into(),
            key::DOWN => "ArrowDown".into(),
            _ if k.char == b'\n' => "Enter".into(),
            _ => match k.typed() {
                Some(c) => String::from(c),
                None => return,
            },
        };
        let code = match name.as_str() {
            "Escape" => 27,
            "Enter" => 13,
            "ArrowLeft" => 37,
            "ArrowUp" => 38,
            "ArrowRight" => 39,
            "ArrowDown" => 40,
            c => c.chars().next().map_or(0, |c| c.to_ascii_uppercase() as u32),
        };
        if let Some(live) = &mut self.live {
            live.tell(tell::KEY, format!("{name}\0{code}"));
        }
    }

    /// What a script asks for. It decides nothing here: each wish is checked.
    fn script_wants(&mut self, what: u8, text: &str, ui: &mut Ui) {
        let Some(live) = &mut self.live else { return };
        let (first, rest) = text.split_once('\0').unwrap_or((text, ""));
        let what = match what {
            scripts::DONE => {
                let after = live.done(text == "1");
                return self.do_after(after);
            }
            w => w as i32,
        };
        match what {
            ask::SHOW => {
                let Some((doc, keys)) = Document::from_records(rest) else { return };
                let is_newest = first.parse() == Ok(live.events);
                live.has_shown = true;
                let active = if let Focus::Field(n) = self.focus { self.view.keys.get(n).copied() } else { None };
                self.view.replace(doc, keys, is_newest, active);
                if let Some(key) = active {
                    self.focus = self.view.node(key).map_or(Focus::Page, Focus::Field);
                }
                // Its places are wanted even if nothing moves.
                self.view.changed();
                if self.styles_until.is_none() {
                    self.styles_until = Some(0);
                }
            }
            ask::OPEN => {
                let (page, touched) = (live.url.clone(), live.touched);
                // Without the user a page must not fill the history.
                let how = if rest == "1" || !touched { How::To(self.at) } else { How::New };
                match Url::parse(&vayra_web::encode_address(first.split('#').next().unwrap_or(""))) {
                    Some(url) if url.secure || !page.secure => self.open_for(Some(page), first, None, how),
                    _ => self.status = "The page leads to an address that cannot be opened".into(),
                }
            }
            ask::SET_COOKIE => {
                self.jar.set_by_script(&live.url, text, unix_time());
                if self.jar.has_changes() {
                    save_cookies(&mut self.jar);
                }
                self.tell_cookies();
            }
            ask::FETCH => match live::read_request(text, &live.url) {
                Some(Ok(mut r)) if self.waiting.len() < MAX_WISHES => {
                    let fetch = Fetch::new(r.url, Job::Answer(r.id, r.no_cookies), Some(live.url.clone()));
                    let form = r.extras.form.take();
                    self.waiting.push_back(Fetch { form, extras: r.extras, ..fetch });
                    self.load_more();
                }
                Some(Ok(live::Request { id, .. }) | Err(id)) => live.tell(tell::ANSWER, format!("{id}\0\0\0\0")),
                None => {}
            },
            ask::WANT => {
                let wish = self.view.resolve_part(text).filter(|_| self.waiting.len() < MAX_WISHES);
                let Some(url) = wish else {
                    return live.send(scripts::SCRIPT, format!("{text}\00\0"));
                };
                let mut fetch = Fetch::new(url, Job::Script, Some(live.url.clone()));
                fetch.extras.origin = text.into();
                // Scripts come before pictures.
                let at = self.waiting.iter().position(|f| matches!(f.job, Job::Part(Need::Picture(..)))).unwrap_or(self.waiting.len());
                self.waiting.insert(at, fetch);
                self.load_more();
            }
            ask::SUBMIT => {
                let key = if rest.is_empty() { first } else { rest };
                if let Some(n) = key.parse().ok().and_then(|k| self.view.node(k)) {
                    self.submit(n);
                }
            }
            ask::STEP => {
                let (number, replace) = rest.split_once('\0').unwrap_or((rest, ""));
                let url = Url::parse(&vayra_web::encode_address(first.split('#').next().unwrap_or("")));
                let (Ok(number), Some(url)) = (number.parse(), url) else { return };
                // The address says whose page this is.
                if url.origin() != live.url.origin() {
                    return;
                }
                let step = Some((live.serial, number));
                if replace == "1" || !live.touched {
                    (self.history[self.at].address, self.history[self.at].step) = (first.into(), step);
                } else {
                    self.history[self.at].scroll = self.scroll.1;
                    self.history.truncate(self.at + 1);
                    self.history.push(Visit { address: first.into(), scroll: 0, step });
                    if self.history.len() > MAX_HISTORY {
                        self.history.remove(0);
                    }
                    self.at = self.history.len() - 1;
                }
                live.url = url;
                self.view.url = Some(live.url.clone());
                if self.focus != Focus::Address {
                    self.address = Field::new(first);
                }
            }
            ask::GO => {
                let to = first.parse::<i32>().ok().and_then(|n| self.at.checked_add_signed(n as isize));
                match to {
                    Some(to) if to == self.at => self.reload(),
                    Some(to) => self.go(to),
                    None => {}
                }
            }
            ask::SCROLL => {
                let page = &self.view.page;
                let place = first.parse().ok().and_then(|k| self.view.node(k)).and_then(|n| page.boxes(&self.view.doc).get(&n).map(|r| r.y));
                self.scroll.1 = place.or(rest.parse().ok()).unwrap_or(self.scroll.1);
            }
            ask::SAY => self.status = format!("The page says: {}", text.chars().map(|c| if c.is_control() { ' ' } else { c }).take(200).collect::<String>()),
            ask::LOG => println!("[page] {}", text.chars().map(|c| if c.is_control() { ' ' } else { c }).take(1000).collect::<String>()),
            ask::STORE => live.store = (text.len() <= MAX_STORE).then(|| text.into()),
            _ => {}
        }
        self.look_after_scripts(ui);
    }
}

/// Keeps what scripts have stored.
fn save_store(live: &Live) {
    let Some(text) = &live.store else { return };
    let folder = own_file(STORE);
    let known = files::stat(&store_file(&live.url)).is_ok();
    let _ = files::make_folder(&folder); // Mostly there already.
    if known || files::list(&folder).is_ok_and(|l| l.len() < MAX_STORES) {
        let _ = trees::save(&store_file(&live.url), text.as_bytes());
    }
}

impl App for Browser {
    fn message(&mut self, ui: &mut Ui, data: &[u8], cap: Option<Cap>, sender: u64) {
        let how = ended_child(sender, data);
        let ended = how.map(|(pid, _)| pid);
        if let Some(live) = self.live.as_ref().filter(|l| l.pid == ended.unwrap_or(sender)) {
            if data.first() == Some(&scripts::HELLO) && ended.is_none() {
                if let (Some(cap), Some(live)) = (cap, &mut self.live) {
                    live.connect(cap);
                }
                return;
            }
            if ended.is_some() {
                // Then the page goes on without them.
                if how.is_some_and(|h| h.1 == scripts::NO_MEMORY as u64) {
                    self.status = "Shown without its scripts: there is not enough memory for them".into();
                    self.view.restore();
                } else if !live.has_shown {
                    self.view.doc.with_scripts(false);
                    self.view.changed();
                }
                self.end_scripts();
            } else if free_memory() < LEAST_FREE {
                // Better than to end the whole Browser.
                self.status = "The scripts of this page were stopped: there is not enough memory".into();
                let _ = kill(live.pid);
            } else if let Some((what, text)) = scripts::read(data, cap) {
                self.script_wants(what, &text, ui);
            }
            if let Some(cap) = cap {
                let _ = cap.close();
            }
            return;
        }
        // Others, such as those that were stopped, do not count any more.
        let from = self.loading.iter().position(|l| l.0 == ended.unwrap_or(sender));
        if let Some(i) = from {
            let what = if ended.is_some() { None } else { load::read(data, cap) };
            if let Some(Loaded::Cookie(line)) = &what {
                // More follows from this program.
                let fetch = &self.loading[i].1;
                if fetch.has_cookies() {
                    self.jar.set(&fetch.url, line, unix_time());
                }
            } else {
                if self.jar.has_changes() {
                    save_cookies(&mut self.jar);
                    self.tell_cookies();
                }
                let (_, fetch) = self.loading.remove(i);
                self.arrived(fetch, what, ui);
                self.load_more();
            }
        }
        if let Some(cap) = cap {
            let _ = cap.close();
        }
    }

    fn state(&self) -> Option<Vec<u8>> {
        let address = &self.history[self.at].address;
        (!address.is_empty()).then(|| format!("{} {address}", self.scroll.1).into_bytes())
    }

    fn rest(&mut self) -> Option<Vec<u8>> {
        let is_writing = self.address.text != self.history[self.at].address;
        if self.unique || is_writing || !self.loading.is_empty() || !self.waiting.is_empty() {
            return None;
        }
        self.history[self.at].scroll = self.scroll.1;
        let visits = self.history.iter().map(|v| format!("\n{} {}", v.scroll, v.address.replace('\n', "")));
        Some(format!("{SLEPT}{}{}", self.at, visits.collect::<String>()).into_bytes())
    }

    fn close(&mut self, _: &mut Ui) -> bool {
        self.stop();
        self.end_scripts();
        true
    }

    fn frame(&mut self, ui: &mut Ui) {
        self.look_after_scripts(ui);
        if let Some(k) = ui.key() {
            let taken = match k.shortcut() {
                Some(b'l') => {
                    self.focus = Focus::Address;
                    self.address = Field::new(&self.address.text);
                    true
                }
                Some(b'r') => {
                    self.reload();
                    true
                }
                _ => false,
            };
            if taken {
                ui.hold_event();
            }
        }
        let mut area = ui.area;
        let bar = area.cut_top(BAR);
        let status = (!self.status.is_empty()).then(|| area.cut_bottom(26));
        self.bar(ui, bar);
        self.frame_page(ui, area);
        if let Some(r) = status {
            ui.canvas.fill(r, ui.theme.sidebar);
            ui.canvas.label(r.inset(4).moved(8, 0), &self.status, Font::Ui, ui.theme.muted);
        }
        let title = self.view.doc.title();
        let title: String = title.chars().map(|c| if (' '..='~').contains(&c) { c } else { '-' }).take(60).collect();
        ui.set_title(if title.is_empty() { "Browser" } else { &title });
    }
}
