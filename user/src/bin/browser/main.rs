//! Browser: shows pages from the web. Their scripts run in a program of their own
//! (`webscript`, see `live.rs`), and every download in another (`webload`).
#![no_std]
#![no_main]

extern crate alloc;

mod downloads;
mod frames;
mod keep;
mod letters;
mod live;
mod media;
mod own;
mod page;

use alloc::collections::VecDeque;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use downloads::Download;
use frames::{Frame, Wish};
use keep::Doing;
use letters::Letters;
use live::{After, Live};
use media::Media;
use own::{Find, Offered, OwnKind, PageError, Selection, NARROW, OWN};
use page::{escape, Entries, Need, Picture, Source, View};
use vayra_user::gfx::theme::THEMES;
use vayra_user::gfx::{mix, Canvas, Font, Rect, WHITE};
use new_os_hal::cookies::{self, From, Jar};
use new_os_hal::saved::{self, Bookmarks, Passwords};
use vayra_user::files::Chosen;
use vayra_user::http::{Extras, Form, Save, Url};
use vayra_web::policy::{Kind, Policy};
use vayra_user::load::{self, Loaded};
use vayra_user::ui::{self, key, App, Event, Field, Key, MenuItem, Ui};
use vayra_user::windows::{ALT, CTRL, SHIFT};
use vayra_user::*;
use vayra_script::codes::{ask, tell};
use vayra_web::style::{Fit, Ground, Length};
use vayra_web::{Document, Item, Measure};

entry!(main);

const BAR: i32 = 46;
/// The row of tabs above it, if there is more than one.
const TABS: i32 = 34;
const MAX_TABS: usize = 20;
/// Tabs that are awake. With more, the one that was not looked at for longest sleeps.
const MAX_AWAKE: usize = 6;
/// Without memory to spare, tabs sleep after this.
const SHORT_SLEEP_MS: u64 = 10_000;
const MAX_CLOSED: usize = 10;
/// Pages can make addresses long.
const MAX_STATE: usize = 1 << 20;
/// Programs that load at the same time, for one tab and for all.
const MAX_LOADING: usize = 6;
const MAX_LOADING_ALL: usize = 10;
/// So many pictures of a page.
const MAX_PICTURES: usize = 4;
const MAX_HISTORY: usize = 100;
/// A page is shown without style sheets that take longer.
const SHEETS_MS: u64 = 5000;
/// Scripts hear at most this often that the mouse has moved on the same element.
const MOVES_MS: u64 = 50;
/// Movement of the mouse that is not a click any more.
const SLOP: i32 = 6;

/// File holding saved cookies inside the Browser's private folder.
const COOKIES: &str = "cookies";
/// A file with this name says that pages may not run scripts.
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
/// Bytes of a script or of an answer to one; YouTube has a script of 10 million.
const MAX_SCRIPT: usize = 15 << 20;
/// Bytes of a sound that a script hands over; as text it is up to twice as long.
const MAX_SOUND: usize = 96 << 20;
/// Downloads that may wait.
const MAX_WISHES: usize = 300;

const SEARCH: &str = "https://html.duckduckgo.com/html/?q=";

#[derive(Clone, Copy, PartialEq)]
enum Focus {
    Page,
    Address,
    Field(usize),
    /// The page in the element with this number.
    Frame(u32),
    /// The floating card for finding text.
    Find,
    /// The search field on the start page.
    StartSearch,
    /// The filter search field on Bookmarks, History or Passwords.
    OwnSearch,
}

/// A download.
struct Fetch {
    source: Source,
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
    /// First the other site is asked whether a script may ask like that.
    asks: bool,
    /// It is from a form.
    submits: bool,
    /// The files of the form, and the name for a file that is to be saved.
    files: Vec<Rc<Chosen>>,
    name: String,
}

impl Fetch {
    fn new(url: Url, job: Job, from: Option<Url>) -> Self {
        let save = if matches!(job, Job::Page(_)) { Save::Perhaps } else { Save::Never };
        let extras = Extras { save, ..Extras::default() };
        let mut fetch = Self { source: Source::Web(url), job, moved: 0, form: None, from, extras, crossed: false, asks: false, submits: false, files: Vec::new(), name: String::new() };
        fetch.crossed = fetch.is_from_other_origin();
        fetch
    }

    fn data(data: String, need: Need, from: Option<Url>) -> Self {
        Self { source: Source::Data(data), job: Job::Part(need), moved: 0, form: None, from, extras: Extras::default(), crossed: false, asks: false, submits: false, files: Vec::new(), name: String::new() }
    }

    fn url(&self) -> Option<&Url> {
        match &self.source {
            Source::Web(url) => Some(url),
            Source::Data(_) => None,
        }
    }

    /// Only these kinds need permission: a page and a form can go anywhere.
    fn needs_permission(&self) -> Option<Vec<String>> {
        let is_script = matches!(self.job, Job::Answer(..)) && self.is_from_other_origin();
        is_script.then(|| Extras::unusual(&self.extras.method, &self.extras.headers, self.form.as_ref()))?
    }

    /// The question for that.
    fn question(&self) -> Extras {
        let method = match self.extras.method.as_str() {
            "" if self.form.is_some() => "POST",
            "" => "GET",
            m => m,
        };
        let mut headers = Vec::from([("Access-Control-Request-Method".into(), method.into())]);
        let names = self.needs_permission().unwrap_or_default();
        if !names.is_empty() {
            headers.push(("Access-Control-Request-Headers".into(), names.join(",")));
        }
        Extras { method: "OPTIONS".into(), headers, raw: true, ..Extras::default() }
    }

    /// What it is for the policy of its page.
    fn kind(&self) -> Option<Kind> {
        match self.job {
            Job::Page(_) => self.submits.then_some(Kind::Form),
            Job::Part(Need::Sheet(_)) => Some(Kind::Style),
            Job::Part(Need::Picture(..)) => Some(Kind::Picture),
            Job::Script => Some(Kind::Script),
            Job::Answer(_, _, kind) => Some(kind),
        }
    }

    fn is_from_other_origin(&self) -> bool {
        self.url().is_some_and(|u| self.from.as_ref().is_some_and(|f| f.origin() != u.origin()))
    }

    fn is_from_other_site(&self) -> bool {
        self.url().is_some_and(|u| self.from.as_ref().is_some_and(|f| cookies::site(&f.host) != cookies::site(&u.host)))
    }

    /// Whether the server may get and set cookies. What a page contains from other sites
    /// may not: it could follow the user from site to site.
    fn has_cookies(&self) -> bool {
        if self.url().is_none() {
            return false;
        }
        match self.job {
            Job::Page(_) => true,
            Job::Answer(_, none, _) => !none && !self.crossed,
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
    /// For a script: the number of its request, whether it wants no cookies, and what it is
    /// for the policy of the page.
    Answer(u32, bool, Kind),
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
    /// The page that led to it. When it is loaded again, that still decides which cookies
    /// the server gets.
    from: Option<Url>,
}

impl Visit {
    /// How far it is scrolled, what led to it, and its address.
    fn write(&self, scroll: i32) -> String {
        let from = self.from.as_ref().map_or("-".into(), Url::origin);
        format!("{scroll} {from} {}", self.address.replace(|c: char| c.is_control(), ""))
    }

    fn read(line: &str) -> Option<Self> {
        let mut parts = line.splitn(3, ' ');
        let (scroll, from, address) = (parts.next()?, parts.next()?, parts.next()?);
        Some(Self { address: address.into(), scroll: scroll.parse().ok()?, step: None, from: Url::parse(from).filter(|_| from != "-") })
    }
}

/// A page with its history.
struct Tab {
    view: View,
    /// The scripts of the page.
    live: Option<Live>,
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
    /// How far down the next new page is shown, if it is known.
    resume: i32,
    status: String,
    /// Where the mouse went down in the page, the scroll position then, and whether it moved.
    held: Option<((i32, i32), (i32, i32), bool)>,
    /// The element on which the user draws: with the button down, its scripts get each move.
    draws: Option<u32>,
    drew: (i32, i32),
    /// What is or was heard of the page.
    media: Vec<Media>,
    /// Pages within this one, and the one under the mouse.
    frames: Vec<Frame>,
    pointed: Option<u32>,
    /// The page is new, and the one around it does not know yet.
    fresh: bool,
    /// Moving the mouse selects text; else it moves the page.
    selects: bool,
    selected: Option<Selection>,
    /// What was found is to be scrolled to.
    reveal: bool,
    /// The number of the element for which the user is choosing a file.
    choosing: Option<u32>,
    /// The page would be lost if it had to be loaded again: the user wrote something in it,
    /// or it is the answer to a form.
    unique: bool,
    /// The page that led to the one that is being opened.
    from: Option<Url>,
    /// The scroll position that the scripts know.
    told_scroll: i32,
    /// The element under the mouse that they know, and since when.
    told_over: (Option<u32>, u64),
    title: String,
    /// Only the history is left. The page is loaded when the user looks at it.
    asleep: bool,
    /// Since when another tab is shown, or when it last had a reason not to sleep.
    hidden_at: u64,
    /// The next link that is followed gets a tab of its own.
    apart: bool,
    /// Native error details when the current top-level page failed to open.
    error: Option<PageError>,
    /// Scroll offset for built-in Browser pages.
    own_scroll: i32,
    /// Largest count of simultaneous/queued requests during this load (for progress).
    load_peak: usize,
}

impl Tab {
    fn new(view: View) -> Self {
        Self {
            title: title_of(&view),
            view,
            live: None,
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
            draws: None,
            drew: (0, 0),
            media: Vec::new(),
            frames: Vec::new(),
            pointed: None,
            fresh: true,
            selects: false,
            selected: None,
            reveal: false,
            choosing: None,
            unique: false,
            from: None,
            told_scroll: 0,
            told_over: (None, 0),
            asleep: false,
            hidden_at: time_ms(),
            apart: false,
            error: None,
            own_scroll: 0,
            load_peak: 0,
        }
    }

    fn empty() -> Self {
        Self::new(View::new(None, b"", "text/html"))
    }

    fn sleeping(title: &str, history: Vec<Visit>, at: usize) -> Self {
        Self { title: title.into(), address: Field::new(&history[at].address), at, history, asleep: true, ..Self::empty() }
    }

    fn is_busy(&self) -> bool {
        !self.loading.is_empty() || !self.waiting.is_empty()
    }

    /// Ends the scripts of the page and of those in it. What they stored is not saved.
    /// Returns whether there were any.
    pub fn forget_scripts(&mut self) -> bool {
        let mut any = self.frames.iter_mut().fold(false, |any, f| f.forget_scripts() | any);
        if let Some(live) = self.live.take() {
            live.end();
            any = true;
        }
        any
    }

    /// Whether nothing is lost if the page is loaded again later.
    fn can_sleep(&self) -> bool {
        self.asleep || self.is_idle() && self.address.text == self.history[self.at].address
    }

    fn is_idle(&self) -> bool {
        !self.unique && !self.media.iter().any(|m| m.wants || m.playing) && !self.is_busy() && self.inner().all(Tab::is_idle)
    }

    /// Its title and what [`Self::read`] needs: the place in the history, then for each page
    /// on a line what [`Visit::write`] says.
    fn write(&self) -> String {
        let scroll = |i: usize, v: &Visit| if i == self.at && !self.asleep { self.scroll.1 } else { v.scroll };
        let visits = self.history.iter().enumerate().map(|(i, v)| format!("\n{}", v.write(scroll(i, v))));
        format!("{} {}{}", self.at, self.title, visits.collect::<String>())
    }

    fn read(text: &str) -> Option<Self> {
        let (first, visits) = text.split_once('\n')?;
        let (at, title) = first.split_once(' ')?;
        let history: Vec<Visit> = visits.lines().filter_map(Visit::read).take(MAX_HISTORY).collect();
        let last = history.len().checked_sub(1)?;
        Some(Self::sleeping(title, history, at.parse().unwrap_or(0).min(last)))
    }
}

fn title_of(view: &View) -> String {
    let title: String = view.doc.title().chars().map(|c| if (' '..='~').contains(&c) { c } else { '-' }).take(60).collect();
    if title.is_empty() { "Browser".into() } else { title }
}

struct Browser {
    letters: Letters,
    jar: Jar,
    pages: u64,
    /// Whether pages may run scripts.
    scripts: bool,
    reports: Cap,
    /// The tab at `now`. Its place in `tabs` holds an empty one meanwhile.
    tab: Tab,
    /// The pages around it while it is one within others, each with the number of the frame,
    /// the outermost first. `tab` is then that frame.
    around: Vec<(Tab, usize)>,
    /// What pages within others want from the whole tab.
    wishes: Vec<Wish>,
    tabs: Vec<Tab>,
    now: usize,
    /// The one that the user sees; `now` is another one while something is done for that.
    shown: usize,
    /// A tab that a page has opened and that is to be shown.
    wanted: Option<usize>,
    /// Tabs that were closed, as [`Tab::write`] describes them.
    closed: Vec<String>,
    /// The user is moving the tab that is shown.
    moves_tab: bool,
    bookmarks: Bookmarks,
    passwords: Passwords,
    can_keep_passwords: bool,
    /// The user is asked whether to save it.
    offered: Option<Offered>,
    find: Option<Find>,
    downloads: Vec<Download>,
    asks_to_close: bool,
    asks_clear_history: bool,
    start_search: Field,
    own_search: Field,
    /// The history, read when one of our pages shows it; `None` once it has changed.
    visits: Option<Vec<new_os_hal::saved::Visited>>,
    more_open: bool,
    downloads_open: bool,
    /// The tabs of this window come back the next time, and when they are to be saved.
    owns_session: bool,
    session_due: Option<u64>,
    /// Of the page that was visited last.
    visited: String,
    /// Where the page is in the window.
    page_area: Rect,
}

fn main(_: u64) -> u32 {
    let Ok(reports) = endpoint() else { return 1 };
    let Some(letters) = Letters::new().filter(|_| watch_children(reports).is_ok()) else { return 1 };
    let mut jar = Jar::default();
    load_cookies(&mut jar);
    let scripts = files::stat(&own_file(NO_SCRIPTS)).is_err();
    let mut app = Browser {
        letters,
        tab: Tab::empty(),
        around: Vec::new(),
        wishes: Vec::new(),
        tabs: Vec::from([Tab::empty()]),
        now: 0,
        shown: 0,
        wanted: None,
        closed: Vec::new(),
        moves_tab: false,
        bookmarks: keep::bookmarks(),
        passwords: keep::passwords(),
        can_keep_passwords: keep::can_keep_passwords(),
        offered: None,
        find: None,
        downloads: Vec::new(),
        asks_to_close: false,
        asks_clear_history: false,
        start_search: Field::default(),
        own_search: Field::default(),
        visits: None,
        more_open: false,
        downloads_open: false,
        owns_session: false,
        session_due: None,
        visited: String::new(),
        page_area: Rect::default(),
        jar,
        pages: 0,
        scripts,
        reports,
    };
    let state = env::take_state().and_then(|s| String::from_utf8(s).ok());
    if let Some(state) = state.as_deref().and_then(|s| s.strip_prefix(SLEPT)) {
        let tabs = state.strip_prefix(OWNER);
        app.owns_session = tabs.is_some();
        app.wake(tabs.unwrap_or(state), false);
        app.save_session(Doing::Open);
    } else if let Some(Visit { scroll, address, from, .. }) = state.as_deref().and_then(Visit::read) {
        // From another device.
        app.open_for(from, &address, None, How::New);
        app.tab.resume = scroll;
    } else if let Some(address) = env::args().get(1) {
        app.enter(address);
    } else {
        let (owns, last) = keep::take_session();
        app.owns_session = owns;
        if let Some((tabs, crashed)) = last {
            app.wake(&tabs, crashed);
        }
        app.save_session(Doing::Open);
    }
    ui::run("browser", (900, 560), Some(reports), &mut app)
}

/// Begins what [`App::rest`] returns: the number of the tab that is shown, then the tabs (see
/// [`Tab::write`]) with [`NEXT_TAB`] before each.
const NEXT_TAB: char = '\u{c}';
const SLEPT: &str = "slept ";
/// Follows if the tabs of the window are kept for the next time.
const OWNER: &str = "owner ";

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
    if text.starts_with(OWN) {
        return text.into();
    }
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

    /// Replaces the current tab view with the native start page.
    fn show_start(&mut self) {
        load_cookies(&mut self.jar);
        self.show(View::new(None, b"", "text/html"), String::new());
    }

    fn stop(&mut self) {
        for (pid, _) in self.tab.loading.drain(..) {
            let _ = kill(pid);
        }
        self.tab.waiting.clear();
        self.tab.load_peak = 0;
        (self.tab.sheets, self.tab.styles_until) = (0, None);
    }

    // Tabs.

    /// Works on another tab. Only [`Self::look_at`] shows it to the user.
    fn turn_to(&mut self, to: usize) {
        if to != self.now {
            core::mem::swap(&mut self.tab, &mut self.tabs[self.now]);
            core::mem::swap(&mut self.tab, &mut self.tabs[to]);
            self.now = to;
        }
    }

    /// Shows a tab, and loads its page again if it slept.
    fn look_at(&mut self, to: usize) {
        if to >= self.tabs.len() {
            return;
        }
        if to != self.now {
            self.tab.hidden_at = time_ms();
            self.tab.held = None;
            self.turn_to(to);
        }
        self.shown = self.now;
        if core::mem::take(&mut self.tab.asleep) {
            self.tab.resume = self.tab.history[self.tab.at].scroll;
            self.reload();
        }
        self.limit_awake();
        self.tabs_changed();
    }

    /// Opens a tab after the others. `None`: with the page on which the user can begin.
    /// Returns its number; the tab that is shown stays the same.
    fn new_tab(&mut self, address: Option<(Option<Url>, &str)>) -> Option<usize> {
        if self.tabs.len() >= MAX_TABS {
            self.tab.status = "There are too many tabs. Close one first".into();
            return None;
        }
        let here = self.now;
        self.tabs.push(Tab::empty());
        let new = self.tabs.len() - 1;
        if let Some((from, address)) = address {
            self.turn_to(new);
            self.open_for(from, address, None, How::To(0));
            self.turn_to(here);
        }
        self.limit_awake();
        Some(new)
    }

    fn close_tab(&mut self, i: usize, ui: &mut Ui) {
        if self.tabs.len() == 1 {
            if self.downloads.iter().any(Download::runs) {
                self.asks_to_close = true;
                return;
            }
            self.stop();
            self.end_scripts();
            // The user is done with it.
            self.tab = Tab::empty();
            self.save_session(Doing::Closed);
            self.owns_session = false;
            ui.quit = true;
            return;
        }
        let here = self.now;
        self.turn_to(i);
        self.stop();
        self.end_scripts();
        if !self.tab.history[self.tab.at].address.is_empty() {
            self.closed.push(self.tab.write());
            if self.closed.len() > MAX_CLOSED {
                self.closed.remove(0);
            }
        }
        // Its neighbour takes its place, unless another one is shown.
        let last = self.tabs.len() - 1;
        let next = if here != i { here } else if i < last { i + 1 } else { i - 1 };
        self.turn_to(next);
        self.tabs.remove(i);
        self.now -= (next > i) as usize;
        self.look_at(self.now);
    }

    fn reopen(&mut self) {
        if self.tabs.len() < MAX_TABS {
            if let Some(tab) = self.closed.pop().and_then(|t| Tab::read(&t)) {
                self.tabs.push(tab);
                self.look_at(self.tabs.len() - 1);
            }
        }
    }

    /// Ends what a hidden tab does. Its place in the history stays.
    fn put_to_sleep(&mut self, i: usize) {
        let here = self.now;
        self.turn_to(i);
        self.end_scripts();
        let scroll = self.tab.scroll.1;
        let mut history = core::mem::take(&mut self.tab.history);
        history[self.tab.at].scroll = scroll;
        // What scripts made of the history ends with them.
        history.iter_mut().for_each(|v| v.step = None);
        self.tab = Tab::sleeping(&self.tab.title, history, self.tab.at);
        self.turn_to(here);
    }

    fn hidden_awake(&self) -> impl Iterator<Item = (usize, &Tab)> {
        let now = self.now;
        self.tabs.iter().enumerate().filter(move |(i, t)| *i != now && !t.asleep)
    }

    /// Each tab that is awake may need programs, of which there can only be so many.
    fn limit_awake(&mut self) {
        while self.hidden_awake().count() >= MAX_AWAKE {
            let oldest = self.hidden_awake().filter(|t| t.1.can_sleep()).min_by_key(|t| t.1.hidden_at).map(|t| t.0);
            let Some(i) = oldest else { return };
            self.put_to_sleep(i);
        }
    }

    /// Lets tabs sleep that nobody looked at for long.
    fn look_after_tabs(&mut self, ui: &mut Ui) {
        if self.hidden_awake().next().is_none() {
            return;
        }
        let (free, all) = memory();
        let after = if free < all / 8 { ui.sleep_after_ms.min(SHORT_SLEEP_MS) } else { ui.sleep_after_ms };
        let now = time_ms();
        for i in 0..self.tabs.len() {
            if i == self.now || self.tabs[i].asleep {
                continue;
            }
            if self.tabs[i].hidden_at + after <= now {
                if self.tabs[i].can_sleep() {
                    self.put_to_sleep(i);
                    continue;
                }
                self.tabs[i].hidden_at = now;
            }
            ui.wake_in(self.tabs[i].hidden_at + after - now);
            if self.tabs[i].live.is_some() || !self.tabs[i].frames.is_empty() {
                let here = self.now;
                self.turn_to(i);
                self.look_after_scripts(ui);
                // What they want is for this tab, and nobody looks at it.
                let wanted = self.wanted;
                self.grant_wishes();
                self.wanted = wanted;
                self.turn_to(here);
            }
        }
    }

    /// Goes on where [`App::rest`] ended. Only the tab that is shown is loaded; not even that
    /// if the Browser `crashed` with it.
    fn wake(&mut self, tabs: &str, crashed: bool) {
        let mut parts = tabs.split(NEXT_TAB);
        let now = parts.next().and_then(|n| n.parse().ok()).unwrap_or(0);
        let tabs: Vec<Tab> = parts.filter_map(Tab::read).take(MAX_TABS).collect();
        if tabs.is_empty() {
            return;
        }
        self.tabs = tabs;
        self.now = 0;
        self.tab = core::mem::replace(&mut self.tabs[0], Tab::empty());
        if crashed {
            self.tabs.push(Tab::empty());
            self.look_at(self.tabs.len() - 1);
            self.tab.status = "The Browser stopped working. The other tabs are loaded when you look at them".into();
            return;
        }
        self.look_at(now.min(self.tabs.len() - 1));
    }

    /// Opens an address for the user.
    fn open(&mut self, address: &str, how: How) {
        self.open_for(None, address, None, how);
    }

    /// Opens an address, perhaps for a page. The old page stays until the new one is there.
    fn open_for(&mut self, from: Option<Url>, address: &str, form: Option<Form>, how: How) {
        self.open_with(from, address, form, how, None);
    }

    /// `files`: those of the form, if it is one.
    fn open_with(&mut self, from: Option<Url>, address: &str, form: Option<Form>, how: How, files: Option<Vec<Rc<Chosen>>>) {
        let (submits, files) = (files.is_some(), files.unwrap_or_default());
        self.stop();
        self.tab.how = how;
        self.tab.from = from.clone();
        self.tab.focus = Focus::Page;
        self.tab.target = None;
        if self.is_framed() && address.is_empty() {
            return self.show(View::new(None, b"", "text/html"), String::new());
        }
        if address.is_empty() {
            return self.show_start();
        }
        // Only for the user: other pages get here with their own address.
        if own::kind_of(address).is_some() && from.is_none() && !self.is_framed() {
            self.find = None;
            return self.show(View::new(None, b"", "text/html"), address.into());
        }
        self.tab.address = Field::new(&self.tab.history[self.tab.at].address);
        self.tab.pending = address.into();
        self.tab.load_peak = 1;
        let (plain, part) = address.split_once('#').unwrap_or((address, ""));
        let Some(url) = Url::parse(&vayra_web::encode_address(plain)) else {
            return self.fail(None, address, "this is not an address that can be opened");
        };
        if let Err(why) = self.may_go_to(&url, false) {
            return self.fail(None, address, why);
        }
        self.tab.status = format!("Loading {} ...", url.host);
        load_cookies(&mut self.jar);
        let mut fetch = Fetch { form, files, submits, ..Fetch::new(url, Job::Page(part.into()), from) };
        if self.is_framed() {
            fetch.extras.save = Save::Never;
        }
        self.tab.waiting.push_back(fetch);
        self.load_more();
    }

    fn load_more(&mut self) {
        let around = self.around.iter().map(|a| &a.0);
        let others: usize = self.tabs.iter().chain(around).map(Tab::loads).sum::<usize>() + self.tab.loads() - self.tab.loading.len();
        while self.tab.loading.is_empty() || self.tab.loading.len() < MAX_LOADING && self.tab.loading.len() + others < MAX_LOADING_ALL {
            // Pictures come last, and never all at once: pages work without them.
            let is_picture = |f: &Fetch| matches!(f.job, Job::Part(Need::Picture(..)));
            let at = match self.tab.waiting.iter().position(|f| !is_picture(f)) {
                Some(at) => at,
                None if self.tab.loading.iter().filter(|l| is_picture(&l.1)).count() >= MAX_PICTURES => break,
                None => 0,
            };
            let Some(fetch) = self.tab.waiting.remove(at) else { break };
            let size = match &fetch.job {
                Job::Part(Need::Picture(_, size)) => *size,
                _ => (0, 0),
            };
            let started = match &fetch.source {
                Source::Data(data) => load::start_data(data, size, self.reports),
                Source::Web(url) => {
                    let kind = match (fetch.is_from_other_site(), &fetch.form) {
                        (false, _) => From::Same,
                        (true, None) => From::Link,
                        (true, Some(_)) => From::Form,
                    };
                    let own = if fetch.asks { fetch.question() } else { Extras { form: fetch.form.clone(), ..fetch.extras.clone() } };
                    let extras = Extras {
                        cookies: if fetch.has_cookies() && self.knows(url) { self.jar.header(url, kind, unix_time()) } else { String::new() },
                        origin: match &fetch.from {
                            Some(f) if !self.rules().own || f.host == frames::NOBODY => "null".into(),
                            from => from.as_ref().map_or(String::new(), Url::origin),
                        },
                        ..own
                    };
                    load::start(&url.to_string(), size, &extras, self.reports)
                }
            };
            match started {
                Ok(pid) => self.tab.loading.push((pid, fetch)),
                Err(_) if self.tab.loading.is_empty() && others == 0 => {
                    self.tab.status = "Not enough memory to load this".into();
                    self.tab.waiting.clear();
                }
                Err(_) => {
                    // Once one of the others has ended.
                    self.tab.waiting.push_front(fetch);
                    break;
                }
            }
        }
        let active = self.tab.loading.len() + self.tab.waiting.len();
        self.tab.load_peak = self.tab.load_peak.max(active);
        if self.tab.loading.is_empty() && self.tab.waiting.is_empty() && self.tab.status.starts_with("Loading") {
            self.tab.status.clear();
            self.tab.load_peak = 0;
        }
    }

    fn fail(&mut self, url: Option<Url>, address: &str, why: &str) {
        if self.is_framed() {
            let text = format!("<body style='color:#64748b;font-size:14px'>{}", escape(why));
            return self.show(View::new(None, text.as_bytes(), "text/html"), address.into());
        }
        let plain_fallback = url
            .as_ref()
            .filter(|u| u.secure && u.port == 443)
            .map(|plain| format!("http://{}{}", plain.host, plain.path));
        self.show(View::new(None, b"", "text/html"), address.into());
        self.tab.title = own::title_of_kind(OwnKind::Error).into();
        self.tab.error = Some(PageError {
            address: address.into(),
            why: why.into(),
            plain_fallback,
        });
        self.find = None;
    }

    /// Replaces the page.
    fn show(&mut self, view: View, address: String) {
        self.visits = None; // Another window may have added to it.
        let prev_address = self.tab.history.get(self.tab.at).map(|v| v.address.clone()).unwrap_or_default();
        if let Some(old) = self.tab.history.get_mut(self.tab.at) {
            old.scroll = self.tab.scroll.1;
        }
        self.end_scripts();
        let from = self.tab.from.clone();
        self.tab.scroll = (0, core::mem::take(&mut self.tab.resume));
        match self.tab.how {
            How::To(at) if at < self.tab.history.len() => {
                self.tab.at = at;
                if self.tab.scroll.1 == 0 {
                    self.tab.scroll.1 = self.tab.history[at].scroll;
                }
                self.tab.history[at] = Visit { address: address.clone(), scroll: self.tab.scroll.1, step: None, from };
            }
            _ => {
                self.tab.history.truncate(self.tab.at + 1);
                self.tab.history.push(Visit { address: address.clone(), from, ..Visit::default() });
                if self.tab.history.len() > MAX_HISTORY {
                    self.tab.history.remove(0);
                }
                self.tab.at = self.tab.history.len() - 1;
            }
        }
        self.tab.address = Field::new(&address);
        self.tab.title = match own::kind_of(&address).filter(|_| !self.is_framed() && view.url.is_none()) {
            Some(kind) => own::title_of_kind(kind).into(),
            None => title_of(&view),
        };
        if prev_address != address && !self.is_framed() {
            self.own_search = Field::default();
        }
        self.tab.error = None;
        self.tab.own_scroll = 0;
        self.tab.pending.clear();
        self.tab.view = view;
        self.tab.unique = false;
        (self.tab.held, self.tab.selected, self.tab.choosing) = (None, None, None);
        self.tab.draws = None;
        self.tab.fresh = true;
        self.tab.focus = if address.is_empty() && !self.is_framed() { Focus::Address } else { Focus::Page };
        if !self.tab.status.starts_with("Loading") {
            self.tab.status.clear();
        }
        if self.is_framed() {
            return;
        }
        self.passwords = keep::passwords();
        self.tabs_changed();
    }

    /// Adds the page that is shown to the history of the user.
    fn note_visit(&mut self) {
        if self.is_framed() {
            return;
        }
        let address = &self.tab.history[self.tab.at].address;
        if *address != self.visited {
            self.visited = address.clone();
            keep::add_visit(address, &self.tab.view.doc.title());
            self.visits = None;
        }
    }

    fn arrived(&mut self, fetch: Fetch, what: Option<Loaded>, ui: &mut Ui) {
        if fetch.asks {
            let page = fetch.from.as_ref().map_or(String::new(), Url::origin);
            let names = fetch.needs_permission().unwrap_or_default();
            let fine = matches!(&what, Some(Loaded::Content(_, _, 200..=299, says)) if says.permits(&page, &fetch.extras.method, &names));
            if fine {
                return self.tab.waiting.push_front(Fetch { asks: false, ..fetch });
            }
            if let (Job::Answer(id, ..), Some(live)) = (&fetch.job, &mut self.tab.live) {
                live.tell(tell::ANSWER, format!("{id}\0\0\0\0t\0"));
            }
            return;
        }
        let kind = fetch.kind();
        let Fetch { source, job, moved, form, from, mut extras, mut crossed, submits, files, mut name, .. } = fetch;
        let what = match (what, &source) {
            (Some(Loaded::Moved(..)), Source::Data(_)) => Some(Loaded::Failed("not allowed".into())),
            (Some(Loaded::Moved(to, _)), Source::Web(url)) if self.leaves_policy(kind, url, &to) => Some(Loaded::Failed("the policy of the page does not allow it".into())),
            (Some(Loaded::Moved(to, again)), Source::Web(url)) => {
                let next = http::follow(url, &to).and_then(|n| if moved < http::MAX_REDIRECTS { Ok(n) } else { Err(http::TOO_MANY) });
                match next {
                    Ok(url) if matches!(job, Job::Page(_)) && self.may_go_to(&url, true).is_err() => Some(Loaded::Failed("This page may not be shown within the other one".into())),
                    Ok(url) => {
                        if from.as_ref().is_some_and(|f| f.origin() != url.origin()) {
                            // What the script said was meant for its own site.
                            crossed = true;
                            extras.headers.clear();
                            // Nor may a link save something of another site under its own name.
                            if extras.save == Save::Always {
                                extras.save = Save::Perhaps;
                                name.clear();
                            }
                        }
                        if !again && extras.method != "GET" {
                            extras.method.clear();
                        }
                        let mut next = Fetch { source: Source::Web(url), job, moved: moved + 1, form: form.filter(|_| again), from, extras, crossed, asks: false, submits, files, name };
                        next.asks = next.needs_permission().is_some();
                        return self.tab.waiting.push_front(next);
                    }
                    Err(why) => Some(Loaded::Failed(format!("{}: {why}", url.host))),
                }
            }
            (other, _) => other,
        };
        let url = match source {
            Source::Web(url) => url,
            Source::Data(_) => {
                match (job, what) {
                    (Job::Part(_), _) if free_memory() < LEAST_FREE => self.tab.status = "Parts of this page are missing: there is not enough memory".into(),
                    (Job::Part(Need::Picture(nodes, _)), Some(Loaded::Picture(pixels, (w, h), natural))) => {
                        self.tab.view.add_picture(&nodes, Picture { pixels, w, h }, natural);
                    }
                    _ => {}
                }
                return;
            }
        };
        let address = url.to_string();
        let is_answer = form.is_some();
        match (job, what) {
            (Job::Page(part), Some(Loaded::Content(data, kind, _, says))) => {
                let shown = if part.is_empty() { address } else { format!("{address}#{part}") };
                let start = &data[..data.len().min(1000)];
                if start.contains(&0) {
                    let kind = if kind.is_empty() { "unknown" } else { &kind };
                    let why = format!("The Browser cannot show this kind of file ({kind}).");
                    return self.fail(None, &shown, &why);
                }
                if let Err(why) = self.may_be_within(&url, &says) {
                    return self.fail(None, &shown, why);
                }
                self.show_page(View::new(Some(url), &data, &kind), shown, part, &says.policy, is_answer, ui);
            }
            (Job::Page(_), Some(Loaded::Picture(pixels, (w, h), natural))) => {
                self.show(View::of_picture(Some(url), Picture { pixels, w, h }, natural), address);
                self.note_visit();
            }
            (Job::Page(_), other) => {
                let why = match other {
                    Some(Loaded::Failed(why)) => why,
                    _ => "loading it failed".into(),
                };
                let address = self.tab.pending.clone();
                self.fail(Url::parse(&vayra_web::encode_address(&address)), &address, &why);
            }
            (Job::Part(Need::Sheet(i)), what) => {
                self.tab.sheets = self.tab.sheets.saturating_sub(1);
                if let Some(Loaded::Content(data, kind, 200..=299, _)) = what {
                    self.tab.view.add_sheet(i, &data, &kind);
                }
            }
            (Job::Part(_), _) if free_memory() < LEAST_FREE => self.tab.status = "Parts of this page are missing: there is not enough memory".into(),
            (Job::Part(Need::Picture(nodes, _)), Some(Loaded::Picture(pixels, (w, h), natural))) => {
                self.tab.view.add_picture(&nodes, Picture { pixels, w, h }, natural);
            }
            (Job::Script, Some(Loaded::Content(data, ..))) if data.len() >= MAX_SCRIPT => {
                println!("[page] this script is too large: {address}");
                if let Some(live) = &mut self.tab.live {
                    live.send(scripts::SCRIPT, format!("{}\00\0", extras.origin));
                }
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
                if let Some(live) = &mut self.tab.live {
                    live.send(scripts::SCRIPT, format!("{address}\0{}\0{}", text.is_some() as u8, text.unwrap_or_default()));
                }
            }
            (Job::Answer(id, _, asked), what) => {
                let page = from.map_or(String::new(), |f| f.origin());
                let answer = match what {
                    Some(Loaded::Content(data, kind, status, says)) if (!crossed || says.may_read(&page)) && (asked != Kind::Picture || pictures::is_known(&data)) => {
                        // Bytes that are no text arrive as they are, a character for each.
                        let low = kind.to_ascii_lowercase();
                        let is_text = low.contains("charset=") || low.starts_with("text/") || core::str::from_utf8(&data).is_ok();
                        let data = if is_text { vayra_web::decode(&data, &kind) } else { data.iter().map(|b| *b as char).collect() };
                        format!("{id}\0{status}\0{}\0{address}\0{}\0{data}", kind.replace('\0', ""), if is_text { 't' } else { 'b' })
                    }
                    _ => format!("{id}\0\0\0\0t\0"),
                };
                // As text, bytes can need twice the room.
                let answer = if answer.len() < new_os_abi::syscall::MAX_SHARED as usize { answer } else { format!("{id}\0\0\0\0t\0") };
                if let Some(live) = &mut self.tab.live {
                    live.tell(tell::ANSWER, answer);
                }
            }
            _ => {}
        }
    }

    /// Shows a page that has arrived. `said`: the policy that its server sends.
    fn show_page(&mut self, mut view: View, shown: String, part: String, said: &str, is_answer: bool, ui: &mut Ui) {
        view.said = Policy::text_with_page(said, &view.doc);
        let own = view.url.as_ref().map_or(String::new(), Url::to_string);
        view.policy = Policy::new(said, &own).with_page(&view.doc);
        if let Some(next) = refresh(&view, self.scripts) {
            // The page only leads to another one.
            return self.open_for(view.url.clone(), &next, None, self.tab.how);
        }
        let scripts = self.scripts && self.rules().scripts && view.url.is_some() && view.doc.has_scripts();
        view.live = scripts;
        view.doc.with_scripts(scripts);
        if !part.is_empty() && self.tab.how == How::New {
            self.tab.target = Some(part);
        }
        let sheets = view.wanted_sheets();
        self.tab.sheets = sheets.len();
        self.tab.styles_until = Some(time_ms() + if sheets.is_empty() { 0 } else { SHEETS_MS });
        ui.wake_in(SHEETS_MS);
        self.tab.waiting.extend(sheets.into_iter().map(|(url, need)| Fetch::new(url, Job::Part(need), view.url.clone())));
        self.show(view, shown);
        self.note_visit();
        self.tab.unique = is_answer;
        if scripts {
            self.start_scripts(said, ui);
        }
        if self.tab.live.is_none() {
            self.tab.view.html = String::new();
        }
    }

    /// Whether a page would get something from where its policy forbids it, because a server
    /// sent it there. Scripts with a nonce may come from anywhere.
    fn leaves_policy(&self, kind: Option<Kind>, from: &Url, to: &str) -> bool {
        let (policy, Some(kind)) = (&self.tab.view.policy, kind) else { return false };
        let Ok(to) = http::follow(from, to) else { return false };
        policy.allows(kind, &from.to_string(), "", true) && !policy.allows(kind, &to.to_string(), "", true)
    }

    // Moving around.

    fn go(&mut self, to: usize) {
        let step = self.tab.history.get(to).and_then(|v| v.step);
        if let (Some((serial, step)), Some(live)) = (step, &mut self.tab.live) {
            if live.serial == serial {
                self.tab.at = to;
                self.tab.address = Field::new(&self.tab.history[to].address);
                return live.tell(tell::STEP, step.to_string());
            }
        }
        if let Some((address, from)) = self.tab.history.get(to).map(|v| (v.address.clone(), v.from.clone())) {
            self.open_for(from, &address, None, How::To(to));
        }
    }

    fn back(&mut self) {
        if self.tab.at > 0 {
            self.go(self.tab.at - 1);
        }
    }

    fn follow(&mut self, node: usize) {
        let doc = &self.tab.view.doc;
        if is_file_field(doc, node) {
            return self.choose_file(node);
        }
        if doc.tag(node) != "a" {
            if self.tab.view.doc.press(node) {
                self.tab.view.changed();
                // Scripts want to know what was chosen or opened.
                let doc = &self.tab.view.doc;
                let (n, on) = match doc.tag(node) {
                    "select" => (doc.chosen(node), true),
                    "summary" => (Some(doc.nodes[node].parent), doc.attr(doc.nodes[node].parent, "open").is_some()),
                    _ => (None, false),
                };
                if let (Some(live), Some(n)) = (&mut self.tab.live, n) {
                    live.tell(tell::CHOICE, format!("{}\0{}", self.tab.view.keys[n], on as u8));
                }
                return;
            }
            return match self.tab.view.doc.tag(node) {
                "input" | "button" => self.submit(node),
                _ => {}
            };
        }
        let address = doc.attr(node, "href").unwrap_or("").trim().to_string();
        // Built-in pages handle their own clicks and never follow HTML links.
        if self.is_own() {
            return;
        }
        if let Some(part) = address.strip_prefix('#').filter(|_| !self.tab.apart) {
            self.tab.target = Some(part.into());
            return;
        }
        match self.tab.view.resolve(&address) {
            Some(url) => {
                let part = address.split_once('#').map_or(String::new(), |(_, p)| format!("#{p}"));
                let address = format!("{url}{part}");
                let from = self.tab.view.url.clone();
                if let Some(name) = self.tab.view.doc.attr(node, "download").filter(|_| self.around.is_empty()) {
                    // Of another site it is only a page, whatever this one says.
                    let own = from.as_ref().is_some_and(|f| f.origin() == url.origin());
                    let mut fetch = Fetch { name: name.into(), ..Fetch::new(url, Job::Page(String::new()), from) };
                    fetch.extras.save = if own { Save::Always } else { Save::Perhaps };
                    self.stop();
                    (self.tab.how, self.tab.from, self.tab.pending) = (How::New, fetch.from.clone(), address);
                    self.tab.status = format!("Loading {} ...", fetch.url().map_or("", |u| u.host.as_str()));
                    self.tab.waiting.push_back(fetch);
                    return self.load_more();
                }
                let target = self.tab.view.doc.attr(node, "target").unwrap_or("");
                if core::mem::take(&mut self.tab.apart) {
                    self.open_apart(from, &address, false);
                } else if target == "_blank" {
                    self.open_apart(from, &address, true);
                } else if self.is_framed() && ["_top", "_parent"].contains(&target) {
                    self.open_around(from, &address);
                } else {
                    self.open_for(from, &address, None, How::New);
                }
            }
            None if address.starts_with("javascript:") => self.tab.status = "This link needs scripts".into(),
            None => self.tab.status = format!("This link leads out of the web: {}", address.chars().take(60).collect::<String>()),
        }
    }

    fn submit(&mut self, node: usize) {
        if !self.rules().forms {
            return;
        }
        self.note_password(node);
        let mut line = [0; 16];
        let _ = random(&mut line);
        let line = format!("----VayraOSForm{:032x}", u128::from_le_bytes(line));
        let result = self.tab.view.doc.submit(node, &Entries(&self.tab.view), &line);
        match result.map(|s| (self.tab.view.resolve(&s.address), s.post)) {
            Ok((Some(url), Some(_))) if !url.secure && self.tab.view.url.as_ref().is_some_and(|u| u.secure) => {
                self.tab.status = "Not sent: others could read it on the way".into();
            }
            Ok((Some(url), _)) if !self.tab.view.policy.allows(Kind::Form, &url.to_string(), "", false) => {
                self.tab.status = "Not sent: the page itself does not allow it".into();
            }
            Ok((Some(url), post)) => {
                let view = &self.tab.view;
                let mut files = Vec::new();
                let form = post.map(|p| {
                    let known = p.files.iter().filter_map(|(at, node)| Some((*at, view.files.get(&view.keys[*node])?.clone())));
                    let (places, chosen) = known.map(|(at, file)| ((at, file.size), file)).unzip();
                    files = chosen;
                    Form { files: places, ..Form::new(&p.kind, p.data.into_bytes()) }
                });
                self.open_with(self.tab.view.url.clone(), &url.to_string(), form, How::New, Some(files));
            }
            Ok((None, _)) => self.tab.status = "This form leads nowhere".into(),
            Err(why) => self.tab.status = format!("Not sent: {why}"),
        }
    }

    fn scroll_by(&mut self, x: i32, y: i32) {
        self.tab.scroll = (self.tab.scroll.0 + x, self.tab.scroll.1 + y);
    }

    fn page_key(&mut self, k: Key, view: Rect) {
        let page = view.h - 40;
        match k.code {
            key::LEFT if k.modifiers & ALT != 0 => self.back(),
            key::RIGHT if k.modifiers & ALT != 0 => self.go(self.tab.at + 1),
            key::UP => self.scroll_by(0, -50),
            key::DOWN => self.scroll_by(0, 50),
            key::LEFT => self.scroll_by(-50, 0),
            key::RIGHT => self.scroll_by(50, 0),
            key::PAGE_UP => self.scroll_by(0, -page),
            key::PAGE_DOWN => self.scroll_by(0, page),
            key::HOME => self.tab.scroll.1 = 0,
            key::END => self.tab.scroll.1 = i32::MAX / 2,
            _ if k.char == ' ' => self.scroll_by(0, if k.modifiers & SHIFT != 0 { -page } else { page }),
            _ => {}
        }
    }

    /// Pressing, dragging and the wheel, in the page.
    fn mouse(&mut self, ui: &Ui, view: Rect) {
        match ui.event {
            Event::Wheel(_) if self.tab.pointed.is_some_and(|k| self.frame_scrolls(k)) => {}
            Event::Wheel(steps) => self.scroll_by(0, steps * 60),
            Event::Down { x, y, clicks } if view.contains(x, y) => {
                if !self.tab.is_busy() {
                    self.tab.status.clear(); // It was read by now.
                }
                self.tab.focus = Focus::Page;
                let place = (x - view.x + self.tab.scroll.0, y - view.y + self.tab.scroll.1);
                if let Some(n) = self.tab.view.page.node_at(place.0, place.1).filter(|n| self.tab.view.doc.tag(*n) == "iframe") {
                    // It gets that when it is drawn.
                    (self.tab.focus, self.tab.selected) = (Focus::Frame(self.tab.view.keys[n]), None);
                    return;
                }
                self.tab.held = Some(((x, y), self.tab.scroll, false));
                if let Some(n) = self.tab.view.page.node_at(place.0, place.1).filter(|n| self.tab.live.is_some() && self.tab.view.doc.tag(*n) == "canvas") {
                    (self.tab.held, self.tab.draws) = (None, Some(self.tab.view.keys[n]));
                    return self.tell_drag("down", place);
                }
                if self.press_media(place) {
                    return;
                }
                let selected = self.begin_selection(place, clicks, ui.modifiers & SHIFT != 0);
                // With a finger one moves the page, except after choosing a word.
                self.tab.selects = selected || view.w >= NARROW;
            }
            Event::Drag { x, y } => {
                self.tell_drag("move", (x - view.x + self.tab.scroll.0, y - view.y + self.tab.scroll.1));
                if let Some((from, scroll, moved)) = &mut self.tab.held {
                    *moved |= (x - from.0).abs() > SLOP || (y - from.1).abs() > SLOP;
                    let moved = *moved;
                    if moved && !self.tab.selects {
                        self.tab.scroll = (scroll.0 + from.0 - x, scroll.1 + from.1 - y);
                    } else if moved {
                        // Beyond the edge the page follows.
                        let edge = 12;
                        let by = (y - view.bottom() + edge).max(0) + (y - view.y - edge).min(0);
                        let most = (self.tab.view.page.height - view.h).max(0);
                        self.tab.scroll.1 = (self.tab.scroll.1 + by.clamp(-60, 60)).clamp(0, most);
                        self.extend_selection((x - view.x + self.tab.scroll.0, y - view.y + self.tab.scroll.1));
                    }
                }
            }
            Event::Up => {
                if self.tab.draws.is_some() {
                    let place = self.tab.drew;
                    self.tell_drag("up", place);
                    self.tab.draws = None;
                }
                let Some(((x, y), _, false)) = self.tab.held.take() else { return };
                let (x, y) = (x - view.x + self.tab.scroll.0, y - view.y + self.tab.scroll.1);
                let link = self.tab.view.page.link_at(x, y);
                self.tab.apart = ui.modifiers & CTRL != 0;
                if self.tab.live.is_some() {
                    if let Some(n) = link.filter(|n| !self.is_text_field(*n)) {
                        self.note_password(n); // Scripts often send it themselves.
                    }
                    let hit = self.tab.view.page.node_at(x, y).or(link).or(self.tab.view.doc.find("body")).or(self.tab.view.doc.find("html"));
                    let typing = link.is_some_and(|n| self.is_text_field(n));
                    let after = link.filter(|_| !typing).map_or(After::Nothing, |n| After::Follow(self.tab.view.keys[n]));
                    if let (Some(hit), Some(live)) = (hit, &mut self.tab.live) {
                        live.ask(tell::CLICK, format!("{}\0{x}\0{y}", self.tab.view.keys[hit]), after);
                    }
                    if !typing {
                        return;
                    }
                }
                let Some(node) = link else { return };
                if self.is_text_field(node) {
                    self.tab.focus = Focus::Field(node);
                    self.entered(node);
                } else {
                    self.follow(node);
                }
            }
            _ => {}
        }
    }

    fn tell_media(&mut self, key: u32, text: &str) {
        if let Some(live) = &mut self.tab.live {
            live.tell(tell::MEDIA, format!("{key}\0{text}"));
        }
    }

    /// Starts the program for a sound of the page. `data`: the sound itself if it is not on
    /// the web. `in_pieces`: scripts will hand it over.
    fn load_media(&mut self, key: u32, address: &str, data: &[u8], in_pieces: bool) -> Result<(), String> {
        const REFUSED: &str = "the page may not play this";
        if let Some(i) = self.tab.media.iter().position(|m| m.key == key) {
            self.tab.media.remove(i).end();
        }
        let allows = |address: &str| self.tab.view.policy.allows(Kind::Media, address, "", false);
        let url = if data.is_empty() && !in_pieces {
            let url = self.tab.view.resolve_part(address).ok_or("this is not a valid address")?;
            Some(url).filter(|u| allows(&u.to_string())).ok_or(REFUSED)?.into()
        } else {
            // `blob:` or `data:`
            Some(()).filter(|_| allows(address)).ok_or(REFUSED)?;
            None
        };
        if self.tab.media.len() >= media::MAX_MEDIA {
            let i = media::spare(&self.tab.media).ok_or("too much is played at the same time")?;
            let old = self.tab.media.remove(i);
            self.tell_media(old.key, "gone");
            old.end();
        }
        let pid = if in_pieces {
            vayra_user::media::start(vayra_user::media::PIECES, &Extras::default(), &[], self.reports).map_err(|_| "there is not enough memory")?
        } else {
            self.start_media(url.as_ref(), data)?
        };
        self.tab.media.push(Media::new(pid, key, url));
        Ok(())
    }

    fn start_media(&self, url: Option<&Url>, data: &[u8]) -> Result<u64, String> {
        let is_same = |url: &&Url| self.tab.view.url.as_ref().is_some_and(|p| cookies::site(&p.host) == cookies::site(&url.host));
        let cookies = url.filter(is_same).filter(|u| self.knows(u)).map_or(String::new(), |u| self.jar.header(u, From::Same, unix_time()));
        let address = url.map_or(String::new(), |u| u.to_string());
        vayra_user::media::start(&address, &Extras { cookies, ..Extras::default() }, data, self.reports).map_err(|_| "there is not enough memory".into())
    }

    /// What a script wants with a sound.
    fn media_wants(&mut self, key: u32, what: &str, value: &str) {
        if what == "load" {
            let (address, data) = value.split_once('\0').unwrap_or((value, ""));
            // It is copied more than once on its way.
            if data.len() > MAX_SOUND || free_memory() < data.len() as u64 * 4 + LEAST_FREE {
                return self.tell_media(key, "failed\0it is too large");
            }
            let data: Vec<u8> = data.chars().map(|c| c as u8).collect();
            if let Err(why) = self.load_media(key, address, &data, false) {
                self.tell_media(key, &format!("failed\0{why}"));
            }
            return;
        }
        if what == "pieces" {
            if let Err(why) = self.load_media(key, value, &[], true) {
                self.tell_media(key, &format!("failed\0{why}"));
            }
            return;
        }
        // Nothing is heard before the user has done something on the page.
        let touched = self.tab.live.as_ref().is_some_and(|l| l.touched);
        let Some(m) = self.tab.media.iter_mut().find(|m| m.key == key) else { return };
        if what == "feed" {
            let fits = free_memory() >= value.len() as u64 * 2 + LEAST_FREE;
            if !fits || !m.feed(value.chars().map(|c| c as u8).collect()) {
                // Pieces cannot be left out.
                if let Some(i) = self.tab.media.iter().position(|m| m.key == key) {
                    self.tab.media.remove(i).end();
                }
                self.tell_media(key, "failed\0there is not enough memory");
            }
            return;
        }
        if what == "play" && !touched && !m.is_silent() {
            return self.tell_media(key, "refused");
        }
        if what == "volume" && !touched && m.wants && value != "0" {
            m.play(false);
        }
        match (what, value.parse::<u64>()) {
            ("play", _) => m.play(true),
            ("pause", _) => m.play(false),
            ("seek", Ok(ms)) => m.seek(ms),
            ("volume", Ok(percent)) => m.set_volume(percent.min(100) as u8),
            _ => {}
        }
    }

    /// The program of a sound says something, or has ended. Returns whether `cap` is kept.
    fn media_says(&mut self, i: usize, what: Option<vayra_user::media::Report>, ended: bool, cap: Option<Cap>) -> bool {
        use vayra_user::media::Report;
        let key = self.tab.media[i].key;
        let fail = |b: &mut Self, why: &str| {
            b.tab.media.remove(i).end();
            b.tab.view.failed.insert(key, why.into());
            // The rest is for the user: it would tell the page about other sites.
            println!("[page] cannot be played: {}", why.replace(|c: char| c.is_control(), " "));
            b.tell_media(key, "failed\0it cannot be played");
        };
        match what {
            Some(Report::Moved(to)) => {
                let m = &self.tab.media[i];
                let next = m.url.as_ref().and_then(|u| http::follow(u, &to).ok().filter(|_| !self.leaves_policy(Some(Kind::Media), u, &to)));
                let started = next.and_then(|url| Some((self.start_media(Some(&url), &[]).ok()?, url)));
                match started {
                    Some((pid, url)) if self.tab.media[i].move_to(pid, url.clone()) => {}
                    _ => fail(self, "its address leads nowhere"),
                }
            }
            Some(Report::Failed(why)) => fail(self, &why),
            Some(what) => {
                if let Report::Ready(_, Some((w, h))) = what {
                    self.tab.view.add_film(key, (w as i32, h as i32));
                }
                let m = &mut self.tab.media[i];
                let news = m.says(&what, cap);
                if let Some(news) = news {
                    self.tell_media(key, &news);
                }
                return what == Report::Hello;
            }
            None if ended => fail(self, "the player has stopped"),
            None => {}
        }
        false
    }

    /// The user presses something that belongs to a sound with controls.
    fn press_media(&mut self, (x, y): (i32, i32)) -> bool {
        let Some(n) = self.tab.view.page.node_at(x, y).filter(|n| matches!(self.tab.view.doc.tag(*n), "audio" | "video") && self.tab.view.doc.attr(*n, "controls").is_some()) else { return false };
        let rect = self.tab.view.page.items.iter().find_map(|i| match i {
            Item::Field { node, rect, .. } if *node == n => Some(Rect::new(rect.x, rect.y, rect.w, rect.h)),
            _ => None,
        });
        let (Some(rect), key) = (rect, self.tab.view.keys[n]) else { return false };
        let [play, track, mute] = media_places(rect);
        if let Some(live) = &mut self.tab.live {
            live.touched = true;
        }
        let known = self.tab.media.iter().position(|m| m.key == key);
        let on_bar = y >= track.y;
        if mute.contains(x, y) || on_bar && track.contains(x, y) {
            let Some(i) = known else { return true };
            let m = &mut self.tab.media[i];
            if mute.contains(x, y) {
                m.mute(!m.muted);
            } else if let Some(length) = m.length {
                m.seek(length * (x - track.x).max(0) as u64 / track.w.max(1) as u64);
            }
            return true;
        }
        if on_bar && !play.contains(x, y) {
            return true;
        }
        let i = match known {
            Some(i) => i,
            None => {
                self.tab.view.failed.remove(&key);
                let loaded = media::address(&self.tab.view.doc, n).ok_or("there is nothing to play".to_string()).and_then(|a| self.load_media(key, &a, &[], false));
                if let Err(why) = loaded {
                    self.tab.view.failed.insert(key, why);
                    return true;
                }
                self.tab.media.len() - 1
            }
        };
        let m = &mut self.tab.media[i];
        m.play(!m.wants);
        true
    }

    /// A sound with its controls, or a film.
    fn draw_media(&mut self, ui: &mut Ui, node: usize, r: Rect) {
        let view = &self.tab.view;
        let Some(key) = view.keys.get(node).copied() else { return };
        let is_film = view.doc.tag(node) == "video";
        if is_film {
            let place = self.tab.media.iter().position(|m| m.key == key);
            let film = place.and_then(|i| self.tab.media[i].picture.as_ref());
            // Until it begins, the picture that the page has for it.
            if let Some(p) = film.or_else(|| view.picture(node)) {
                let fit = Some(view.fit(node)).filter(|f| *f != Fit::None).unwrap_or(Fit::Contain);
                let (w, h) = fitted(fit, (p.w, p.h), (r.w, r.h), (r.w, r.h));
                let at = Rect::new(r.x + (r.w - w) / 2, r.y + (r.h - h) / 2, w, h);
                if at.intersect(r) != r {
                    ui.canvas.fill(r, 0x10_1216);
                }
                let clip = ui.canvas.set_clip(r.intersect(ui.canvas.clip()));
                ui.canvas.picture(at, &p.pixels, p.w, p.h);
                ui.canvas.set_clip(clip);
                if let Some(i) = place {
                    self.tab.media[i].set_size(w, h);
                }
            } else {
                ui.canvas.fill(r, 0x10_1216);
                let why = place.and_then(|i| self.tab.media[i].lacks.as_deref());
                if let Some(why) = why.filter(|_| r.h > 80) {
                    ui.canvas.centered(Rect::new(r.x, r.y, r.w, r.h - 40), why, Font::Ui, 0xB0_B6BE);
                }
                if let Some(i) = place {
                    self.tab.media[i].set_size(r.w, r.h);
                }
            }
        }
        let view = &self.tab.view;
        if view.doc.attr(node, "controls").is_none() {
            return;
        }
        let [play, track, mute] = media_places(r);
        let bar = Rect::new(r.x, play.y - 6, r.w, 40);
        ui.canvas.round(bar, if is_film { 0 } else { 8 }, 0xEC_EEF2);
        let m = self.tab.media.iter().find(|m| m.key == key);
        let dark = 0x1A_1A1A;
        if m.is_some_and(|m| m.wants) {
            ui.canvas.fill(Rect::new(play.x + 8, play.y + 7, 4, 14), dark);
            ui.canvas.fill(Rect::new(play.x + 16, play.y + 7, 4, 14), dark);
        } else {
            for i in 0..14 {
                ui.canvas.fill(Rect::new(play.x + 9, play.y + 7 + i, 1 + i.min(13 - i) * 2, 1), dark);
            }
        }
        let text = match (m, view.failed.get(&key)) {
            (None, Some(why)) => return ui.canvas.label(Rect::new(play.right() + 6, bar.y, r.right() - play.right() - 12, bar.h), why, Font::Ui, 0xB0_2020),
            (Some(m), _) if !m.ready && m.wants => "...".into(),
            (Some(m), _) => format!("{} / {}", media::clock(m.position()), m.length.map_or("-".into(), media::clock)),
            (None, None) => "0:00".into(),
        };
        ui.canvas.label(Rect::new(play.right() + 6, bar.y, track.x - play.right() - 8, bar.h), &text, Font::Ui, dark);
        if track.w > 10 {
            let line = Rect::new(track.x, track.y + track.h / 2 - 2, track.w, 4);
            ui.canvas.round(line, 2, 0xB8_BEC8);
            if let Some((at, all)) = m.and_then(|m| Some((m.position(), m.length.filter(|l| *l > 0)?))) {
                let w = (track.w as u64 * at.min(all) / all) as i32;
                ui.canvas.round(Rect::new(line.x, line.y, w.max(4), 4), 2, THEMES[1].accent);
                ui.canvas.circle(line.x + w, line.y + 2, 6, THEMES[1].accent);
            }
        }
        // A loudspeaker, with a line through it if it is off.
        let (x, y) = (mute.x + 6, mute.y + 14);
        ui.canvas.fill(Rect::new(x, y - 3, 4, 7), dark);
        for i in 0..6 {
            ui.canvas.fill(Rect::new(x + 4 + i, y - 3 - i, 1, 7 + 2 * i), dark);
        }
        if m.is_some_and(|m| m.muted) {
            (0..16).for_each(|i| ui.canvas.fill(Rect::new(x - 1 + i, y - 8 + i, 2, 2), 0xD0_2020));
        } else {
            ui.canvas.fill(Rect::new(x + 13, y - 4, 2, 9), dark);
        }
    }

    /// For an element on which the user draws.
    fn tell_drag(&mut self, what: &str, (x, y): (i32, i32)) {
        self.tab.drew = (x, y);
        if let (Some(key), Some(live)) = (self.tab.draws, &mut self.tab.live) {
            live.tell(tell::DRAG, format!("{what}\0{key}\0{x}\0{y}"));
        }
    }

    fn is_text_field(&self, n: usize) -> bool {
        let doc = &self.tab.view.doc;
        match doc.tag(n) {
            "textarea" => true,
            "input" => vayra_web::style::is_field(doc, n) && !matches!(doc.field_kind(n).to_ascii_lowercase().as_str(), "checkbox" | "radio" | "file"),
            _ => false,
        }
    }

    /// What is in a field of the page.
    fn entered(&mut self, n: usize) -> &mut Field {
        let doc = &self.tab.view.doc;
        self.tab.view.fields.entry(n).or_insert_with(|| {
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

    /// Returns the Downloads button rect when visible so its popover can anchor to it.
    fn bar(&mut self, ui: &mut Ui, bar: Rect) -> Option<Rect> {
        const BTN: i32 = 32;
        const PAD: i32 = 8;
        const GAP: i32 = 4;
        let t = ui.theme;
        ui.canvas.fill(bar, t.window);
        ui.canvas.fill(Rect::new(bar.x, bar.bottom() - 1, bar.w, 1), t.line);

        let y = bar.y + (bar.h - BTN) / 2;
        let compact = bar.w < 420;
        let busy = !self.tab.loading.is_empty() || !self.tab.waiting.is_empty();

        // Left navigation buttons.
        let back_r = Rect::new(bar.x + PAD, y, BTN, BTN);
        let fwd_r = Rect::new(back_r.right() + GAP, y, BTN, BTN);
        if ui.icon_button(back_r, "chevron-left", "Back  Alt+Left", self.tab.at > 0, false) {
            self.back();
        }
        if ui.icon_button(fwd_r, "chevron-right", "Forward  Alt+Right", self.tab.at + 1 < self.tab.history.len(), false) {
            self.go(self.tab.at + 1);
        }
        let left_end = fwd_r.right() + PAD;

        // Right action buttons; on narrow windows they move into the More menu.
        let mut rx = bar.right() - PAD;
        rx -= BTN;
        let more_r = Rect::new(rx, y, BTN, BTN);
        if ui.icon_button(more_r, "more", "More", true, self.more_open) {
            self.more_open = !self.more_open;
            if self.more_open {
                self.downloads_open = false;
            }
        }
        let mut downloads_anchor = None;
        if !compact {
            rx -= GAP + BTN;
            let new_r = Rect::new(rx, y, BTN, BTN);
            if ui.icon_button(new_r, "plus", "New tab  Ctrl+T", self.tabs.len() < MAX_TABS, false) {
                self.wanted = self.new_tab(None);
            }
            if !self.downloads.is_empty() {
                rx -= GAP + BTN;
                let dl_r = Rect::new(rx, y, BTN, BTN);
                let running: Vec<&Download> = self.downloads.iter().filter(|d| d.runs()).collect();
                let tip = match running.len() {
                    0 => String::from("Downloads"),
                    1 => String::from("Downloads (1 running)"),
                    n => format!("Downloads ({n} running)"),
                };
                if ui.icon_button(dl_r, "arrow-down", &tip, true, self.downloads_open) {
                    self.downloads_open = !self.downloads_open;
                    if self.downloads_open {
                        self.more_open = false;
                    }
                }
                if !running.is_empty() {
                    let known: Vec<i32> = running.iter().filter_map(|d| d.percent()).collect();
                    let pct = if known.is_empty() {
                        35
                    } else {
                        known.iter().sum::<i32>() / known.len() as i32
                    };
                    let track = Rect::new(dl_r.x + 6, dl_r.bottom() - 5, dl_r.w - 12, 2);
                    ui.canvas.round(track, 1, t.line);
                    let w = (track.w * pct.clamp(10, 100) / 100).max(4).min(track.w);
                    ui.canvas.round(Rect::new(track.x, track.y, w, 2), 1, t.accent);
                }
                downloads_anchor = Some(dl_r);
            }
            rx -= GAP + BTN;
            let star_r = Rect::new(rx, y, BTN, BTN);
            let marked = self.is_marked();
            let star_icon = if marked { "star-full" } else { "star" };
            let star_tip = if marked { "Remove bookmark  Ctrl+D" } else { "Bookmark page  Ctrl+D" };
            if ui.icon_button(star_r, star_icon, star_tip, self.tab.view.url.is_some(), marked) {
                self.toggle_mark();
            }
        }
        let right_start = rx - PAD;

        // Centered round address field with connection symbol and inline reload/stop button.
        let avail = (right_start - left_end).max(48);
        let pill_w = avail.min(680);
        let pill_x = left_end + (avail - pill_w) / 2;
        let pill = Rect::new(pill_x, y, pill_w, BTN);
        let radius = pill.h / 2;
        let reload_r = Rect::new(pill.right() - 29, pill.y + 3, 26, 26);

        let focused = self.tab.focus == Focus::Address;
        let pill_over = ui.is_over(pill);
        let fill = if focused {
            if t.is_light() { t.window } else { t.raised }
        } else if pill_over {
            t.hover
        } else {
            t.card
        };
        ui.canvas.round(pill, radius, fill);
        if focused {
            ui.canvas.outline(pill.inset(-1), radius + 1, mix(t.accent, t.window, 140));
            ui.canvas.outline(pill, radius, t.accent);
        } else {
            ui.canvas.outline(pill, radius, t.line);
        }

        // Handle reload/stop before checking pill clicks so it never focuses the field instead.
        let reload_pressed = if busy {
            ui.icon_button(reload_r, "close", "Stop", true, false)
        } else {
            ui.icon_button(reload_r, "refresh", "Reload  Ctrl+R", true, false)
        };
        if reload_pressed {
            if busy {
                self.stop();
                self.tab.status = "Stopped".into();
            } else {
                self.reload();
            }
        } else if !focused && ui.pressed(pill).is_some() {
            self.tab.focus = Focus::Address;
            self.tab.address = Field::new(&self.tab.address.text);
        }

        let (conn_icon, conn_color, display, is_hint) = self.address_display(t);
        if focused {
            let icon_r = Rect::new(pill.x + 11, pill.y + (pill.h - 14) / 2, 14, 14);
            ui.canvas.symbol(icon_r, conn_icon, conn_color, conn_color);
            let field_r = Rect::new(pill.x + 31, pill.y, (reload_r.x - pill.x - 35).max(8), pill.h);
            if ui.key().is_some_and(|k| k.code == key::ESC) {
                self.tab.address = Field::new(&self.tab.history[self.tab.at].address);
                self.tab.focus = Focus::Page;
                ui.hold_event();
            } else if ui.field_bare(field_r, &mut self.tab.address) {
                let text = self.tab.address.text.clone();
                self.enter(&text);
            }
        } else {
            let room = Rect::new(pill.x + 12, pill.y, (reload_r.x - pill.x - 16).max(0), pill.h);
            let icon_s = 14;
            let gap = 6;
            let text_w = Font::Ui.width(&display);
            let group_w = (icon_s + gap + text_w).min(room.w);
            let start_x = room.x + (room.w - group_w) / 2;
            let icon_r = Rect::new(start_x, room.y + (room.h - icon_s) / 2, icon_s, icon_s);
            ui.canvas.symbol(icon_r, conn_icon, conn_color, conn_color);
            let text_r = Rect::new(icon_r.right() + gap, room.y, (room.right() - icon_r.right() - gap).max(0), room.h);
            ui.canvas.label(text_r, &display, Font::Ui, if is_hint { t.muted } else { t.text });
        }

        // Thin progress line at the bottom edge of the bar while loading.
        if busy {
            let pct = if !self.tab.pending.is_empty() {
                20
            } else {
                let left = self.tab.loading.len() + self.tab.waiting.len();
                let total = self.tab.load_peak.max(left).max(1);
                let done = total.saturating_sub(left);
                (25 + done * 70 / total).clamp(25, 95) as i32
            };
            let w = (bar.w * pct / 100).max(8).min(bar.w);
            ui.canvas.fill(Rect::new(bar.x, bar.bottom() - 2, w, 2), t.accent);
        }
        downloads_anchor
    }

    fn address_display(&self, t: &vayra_user::gfx::theme::Theme) -> (&'static str, u32, String, bool) {
        let warn = if t.is_light() { 0xDC_2626 } else { 0xF8_7171 };
        if let Some(u) = &self.tab.view.url {
            let shown = self.tab.address.text
                .strip_prefix("https://")
                .or_else(|| self.tab.address.text.strip_prefix("http://"))
                .unwrap_or(&self.tab.address.text);
            let cleaned = own::clean_text(shown, 200);
            if u.secure {
                ("lock", t.green, cleaned, false)
            } else {
                ("warning", warn, format!("Not secure  \u{2013}  {cleaned}"), false)
            }
        } else {
            match self.own_kind() {
                Some(OwnKind::Bookmarks) => ("star", t.muted, String::from("Bookmarks"), false),
                Some(OwnKind::History) => ("clock", t.muted, String::from("History"), false),
                Some(OwnKind::Passwords) => ("lock", t.muted, String::from("Passwords"), false),
                Some(OwnKind::Downloads) => ("arrow-down", t.muted, String::from("Downloads"), false),
                Some(OwnKind::Error) => ("warning", warn, own::clean_text(&self.tab.address.text, 200), false),
                _ => ("search", t.muted, String::from("Search or enter website"), true),
            }
        }
    }

    /// Popup menu opened by the toolbar's More button.
    fn more_menu(&mut self, ui: &mut Ui, anchor: (i32, i32)) {
        if !self.more_open {
            return;
        }
        let marked = self.is_marked();
        let busy = !self.tab.loading.is_empty() || !self.tab.waiting.is_empty();
        let has_cookies = !self.jar.sites(unix_time()).is_empty();
        let items = [
            MenuItem { label: "New tab  Ctrl+T", icon: Some("plus"), enabled: self.tabs.len() < MAX_TABS, checked: false, line: false },
            MenuItem {
                label: if marked { "Remove bookmark  Ctrl+D" } else { "Bookmark page  Ctrl+D" },
                icon: Some(if marked { "star-full" } else { "star" }),
                enabled: self.tab.view.url.is_some(),
                checked: marked,
                line: false,
            },
            MenuItem { label: "Bookmarks", icon: Some("star"), enabled: true, checked: false, line: true },
            MenuItem { label: "History  Ctrl+H", icon: Some("clock"), enabled: true, checked: false, line: false },
            MenuItem { label: "Passwords", icon: Some("lock"), enabled: true, checked: false, line: false },
            MenuItem { label: "Downloads", icon: Some("arrow-down"), enabled: true, checked: false, line: false },
            MenuItem { label: "Find in page  Ctrl+F", icon: Some("search"), enabled: self.own_kind().is_none(), checked: false, line: true },
            MenuItem {
                label: if busy { "Stop" } else { "Reload  Ctrl+R" },
                icon: Some(if busy { "close" } else { "refresh" }),
                enabled: true,
                checked: false,
                line: false,
            },
            MenuItem { label: "Reopen closed tab  Ctrl+Shift+T", icon: Some("undo"), enabled: !self.closed.is_empty(), checked: false, line: true },
            MenuItem { label: "Allow scripts", icon: Some("shield"), enabled: true, checked: self.scripts, line: true },
            MenuItem { label: "Clear site cookies", icon: Some("trash"), enabled: has_cookies, checked: false, line: false },
        ];
        if let Some(pick) = ui.menu(anchor, &items) {
            self.more_open = false;
            match pick {
                Some(0) => self.wanted = self.new_tab(None),
                Some(1) => self.toggle_mark(),
                Some(2) => self.open(own::BOOKMARKS, How::New),
                Some(3) => self.open(own::HISTORY, How::New),
                Some(4) => self.open(own::PASSWORDS, How::New),
                Some(5) => self.open(own::DOWNLOADS_PAGE, How::New),
                Some(6) => self.open_find(),
                Some(7) if busy => {
                    self.stop();
                    self.tab.status = "Stopped".into();
                }
                Some(7) => self.reload(),
                Some(8) => self.reopen(),
                Some(9) => self.toggle_scripts(),
                Some(10) => self.clear_cookies(),
                _ => {}
            }
        }
    }

    /// The row of tabs in the shared style, with drag-to-reorder and site badges.
    fn tab_row(&mut self, ui: &mut Ui, row: Rect) {
        let t = ui.theme;
        ui.canvas.fill(row, t.sidebar);
        ui.canvas.fill(Rect::new(row.x, row.bottom() - 1, row.w, 1), t.line);
        let count = self.tabs.len().max(1) as i32;
        let w = ((row.w - 8) / count).min(200).max(28);
        let (mut shown, mut closed) = (None, None);
        let mut prev_plain = false;
        for i in 0..self.tabs.len() {
            let is_now = i == self.now;
            let tab = if is_now { &self.tab } else { &self.tabs[i] };
            let r = Rect::new(row.x + 4 + i as i32 * w, row.y + 4, (w - 4).max(20), row.h - 8);
            let over = ui.is_over(r);
            if is_now {
                ui.canvas.shadow(r, 8, 3, 24);
                ui.canvas.round(r, 8, t.raised);
                ui.canvas.outline(r, 8, t.line);
            } else {
                if prev_plain && !over {
                    ui.canvas.fill(Rect::new(r.x - 2, r.y + 5, 1, (r.h - 10).max(0)), t.line);
                }
                if over {
                    ui.canvas.round(r, 8, t.hover);
                }
            }
            prev_plain = !is_now && !over;

            let can_close = self.tabs.len() > 1 && (r.w > 64 || is_now);
            let show_close = can_close && (is_now || over);
            let cross = Rect::new(r.right() - 22, r.y + (r.h - 18) / 2, 18, 18);

            let mut text_x = r.x + 10;
            if r.w >= 54 {
                let icon_r = Rect::new(r.x + 8, r.y + (r.h - 16) / 2, 16, 16);
                let addr = &tab.history[tab.at].address;
                if let Some(kind) = own::kind_of(addr).filter(|_| tab.view.url.is_none() && tab.error.is_none()) {
                    let sym = match kind {
                        OwnKind::Bookmarks => "star",
                        OwnKind::History => "clock",
                        OwnKind::Passwords => "lock",
                        OwnKind::Downloads => "arrow-down",
                        OwnKind::Start | OwnKind::Error => "globe",
                    };
                    let col = if is_now { t.accent } else { t.muted };
                    ui.canvas.symbol(icon_r, sym, col, col);
                } else if tab.error.is_some() {
                    let warn = if t.is_light() { 0xDC_2626 } else { 0xF8_7171 };
                    ui.canvas.symbol(icon_r, "warning", warn, warn);
                } else {
                    own::draw_site_tile(ui, icon_r, 4, &tab.title, addr, Font::Small);
                }
                text_x = icon_r.right() + 6;
            }
            let right_pad = if can_close { 26 } else { 8 };
            let room = (r.right() - right_pad - text_x).max(0);
            if room >= 10 {
                let title = if tab.is_busy() && !tab.pending.is_empty() && tab.view.url.is_none() {
                    "Loading ..."
                } else {
                    &tab.title
                };
                let color = if tab.asleep { t.muted } else if is_now || over { t.text } else { t.muted };
                ui.canvas.label(Rect::new(text_x, r.y, room, r.h), title, Font::Ui, color);
            }
            if show_close && ui.icon_button(cross, "close", "Close tab  Ctrl+W", true, false) {
                closed = Some(i);
            } else if can_close && ui.pressed(cross).is_some() {
                closed = Some(i);
            } else if ui.pressed(r).is_some() {
                shown = Some(i);
            }
        }
        if let Some(i) = closed {
            self.close_tab(i, ui);
            ui.hold_event();
        } else if let Some(i) = shown {
            self.look_at(i);
            self.moves_tab = true;
            ui.hold_event();
        }
        match ui.event {
            Event::Drag { x, .. } if self.moves_tab => {
                let to = ((x - row.x - 4).max(0) / w.max(1)) as usize;
                self.move_tab(to.min(self.tabs.len() - 1));
                ui.hold_event();
            }
            Event::Up => self.moves_tab = false,
            _ => {}
        }
    }

    /// The part of the window that is not for the page.
    fn top(&self) -> i32 {
        BAR + if self.tabs.len() > 1 { TABS } else { 0 }
    }

    fn reload(&mut self) {
        let Visit { address, from, .. } = &self.tab.history[self.tab.at];
        let (address, from) = (address.clone(), from.clone());
        self.open_for(from, &address, None, How::To(self.tab.at));
    }

    fn draw_page(&mut self, ui: &mut Ui, view: Rect) {
        let marks = self.marks(view);
        // Taken out while it is drawn, as fields change what was entered.
        let items = core::mem::take(&mut self.tab.view.page.items);
        let ground = if self.tab.view.page.background >> 24 == 255 { self.tab.view.page.background & 0xFF_FFFF } else { WHITE };
        // While events are dealt with, nothing outside may be drawn; within the page it is known.
        let limit = if self.is_framed() { view.intersect(ui.canvas.clip()) } else { view };
        let clip = ui.canvas.set_clip(limit);
        ui.canvas.fill(view, ground);
        let scroll = self.tab.scroll;
        let offset = (view.x.saturating_sub(scroll.0), view.y.saturating_sub(scroll.1));
        let limit_web = vayra_web::layout::Rect { x: limit.x, y: limit.y, w: limit.w, h: limit.h };
        let place = |r: &vayra_web::layout::Rect| Rect::new(r.x - scroll.0 + view.x, r.y - scroll.1 + view.y, r.w, r.h);
        let mut last = (u32::MAX, limit);
        let mut done = Entry::default();
        for (i, item) in items.iter().enumerate() {
            let id = self.tab.view.page.clip_id(i);
            let seen = if id == last.0 {
                last.1
            } else {
                let r = self.tab.view.page.clip_rect(i, offset, limit_web);
                last = (id, Rect::new(r.x, r.y, r.w, r.h));
                last.1
            };
            if seen.is_empty() {
                continue;
            }
            let prev = if id == 0 { None } else { Some(ui.canvas.set_clip(seen)) };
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
                Item::Text { x, y, w, text, font, color, underline, strike, .. } => {
                    let (x, y) = (x - self.tab.scroll.0 + view.x, y - self.tab.scroll.1 + view.y);
                    let size = font.size as i32;
                    if y + size >= seen.y && y - size * 2 <= seen.bottom() && color >> 24 != 0 {
                        let color = color & 0xFF_FFFF;
                        self.letters.text(&mut ui.canvas, x, y, text, *font, color);
                        let thick = (size / 16).max(1);
                        if *underline {
                            ui.canvas.fill(Rect::new(x, y + size / 8, *w, thick), color);
                        }
                        if *strike {
                            ui.canvas.fill(Rect::new(x, y - size * 3 / 10, *w, thick), color);
                        }
                        for (part, ground) in marks.get(&i).into_iter().flatten() {
                            let (from, to) = (self.letters.width(&text[..part.start], *font), self.letters.width(&text[..part.end], *font));
                            let r = Rect::new(x + from, y - size, to - from, size + size * 3 / 10);
                            ui.canvas.fill(r, *ground);
                            // Dark letters can be read on all of these colors.
                            let clip = ui.canvas.set_clip(r.intersect(seen));
                            self.letters.text(&mut ui.canvas, x, y, text, *font, 0x1A_1A1A);
                            ui.canvas.set_clip(clip);
                        }
                    }
                }
                Item::Image { node, rect } => {
                    let r = place(rect);
                    if !r.intersect(seen).is_empty() {
                        let fit = self.tab.view.fit(*node);
                        let is_canvas = self.tab.view.doc.tag(*node) == "canvas";
                        let picture = if self.tab.view.doc.tag(*node) == "svg" { self.tab.view.drawing(*node, (r.w, r.h)) } else { self.tab.view.picture(*node) };
                        match picture {
                            Some(p) => {
                                let clip = ui.canvas.set_clip(r.intersect(seen));
                                let (w, h) = fitted(fit, (p.w, p.h), (r.w, r.h), (r.w, r.h));
                                ui.canvas.picture(Rect::new(r.x + (r.w - w) / 2, r.y + (r.h - h) / 2, w, h), &p.pixels, p.w, p.h);
                                ui.canvas.set_clip(clip);
                            }
                            None if r.w > 12 && r.h > 12 && !is_canvas => {
                                ui.canvas.outline(r, 0, 0xD0_D4DA);
                                if let (Some(alt), true) = (self.tab.view.doc.attr(*node, "alt"), r.w > 60 && r.h > 20) {
                                    ui.canvas.label(r.inset(6), alt, Font::Ui, 0x80_8890);
                                }
                            }
                            None => {}
                        }
                    }
                }
                Item::Ground { node, rect, .. } => {
                    let r = place(rect);
                    let view = &self.tab.view;
                    if !r.intersect(seen).is_empty() {
                        if let (Some(p), Some(own), Some(g)) = (view.picture(*node), view.natural(*node), view.ground(*node)) {
                            draw_ground(&mut ui.canvas, r, p, own, g);
                        }
                    }
                }
                Item::Field { node, rect, .. } => self.draw_field(ui, *node, place(rect), &mut done),
                Item::Link { rect, .. } => ui.cursor(place(rect).intersect(seen), windows::Cursor::Pointer),
                Item::Anchor { .. } | Item::Box { .. } | Item::Mark(_) => {}
            }
            if let Some(prev) = prev {
                ui.canvas.set_clip(prev);
            }
        }
        self.tab.view.page.items = items;
        ui.canvas.set_clip(clip);
        if let (Some(live), Some((node, text))) = (&mut self.tab.live, done.typed) {
            live.tell(tell::INPUT, format!("{}\0{}", self.tab.view.keys[node], text.replace('\0', "")));
        }
        match (done.enter, &self.tab.live) {
            (Some(node), Some(_)) => {
                self.note_password(node);
                let Some(live) = &mut self.tab.live else { return };
                let key = self.tab.view.keys[node];
                live.ask(tell::ENTER, key.to_string(), After::Submit(key));
            }
            (Some(node), None) => self.submit(node),
            _ => {}
        }
    }

    fn draw_field(&mut self, ui: &mut Ui, node: usize, r: Rect, done: &mut Entry) {
        let seen = ui.canvas.clip();
        let active = self.tab.focus == Focus::Field(node);
        if r.intersect(seen).is_empty() && !active {
            return;
        }
        if matches!(self.tab.view.doc.tag(node), "audio" | "video") {
            return self.draw_media(ui, node, r);
        }
        if self.tab.view.doc.tag(node) == "iframe" {
            return self.draw_frame(ui, node, r);
        }
        // Fields look the same on every page: light, as most pages are.
        let theme = core::mem::replace(&mut ui.theme, &THEMES[1]);
        self.draw_light_field(ui, node, r, active, done);
        ui.theme = theme;
    }

    fn draw_light_field(&mut self, ui: &mut Ui, node: usize, r: Rect, active: bool, done: &mut Entry) {
        if self.is_text_field(node) {
            let hint = self.tab.view.doc.attr(node, "placeholder").map(String::from);
            let field = self.entered(node);
            if active {
                let before = field.text.clone();
                if ui.field(r, field) {
                    done.enter = Some(node);
                }
                if field.text != before {
                    done.typed = Some((node, field.text.clone()));
                    self.tab.unique = true;
                }
            } else {
                ui.draw_field(r, field, false);
                if let (Some(hint), true) = (hint, field.text.is_empty()) {
                    ui.canvas.label(r.inset(8), &hint, Font::Ui, THEMES[1].muted);
                }
            }
            return;
        }
        let doc = &self.tab.view.doc;
        ui.canvas.round(r, 4, WHITE);
        ui.canvas.outline(r, 4, 0x80_8890);
        if is_file_field(doc, node) {
            let name = self.tab.view.files.get(&self.tab.view.keys[node]).map_or("Choose a file ...", |f| f.name());
            ui.canvas.label(Rect::new(r.x + 8, r.y, r.w - 12, r.h), name, Font::Ui, 0x1A_1A1A);
        } else if doc.tag(node) == "select" {
            let chosen = doc.chosen(node).map_or(String::new(), |o| doc.text(o));
            ui.canvas.label(Rect::new(r.x + 8, r.y, r.w - 26, r.h), chosen.trim(), Font::Ui, 0x1A_1A1A);
            for i in 0..5 {
                ui.canvas.fill(Rect::new(r.right() - 18 + i, r.y + r.h / 2 - 2 + i, 10 - 2 * i, 1), 0x1A_1A1A);
            }
        } else if doc.attr(node, "checked").is_some() {
            ui.canvas.round(r.inset(4), 2, THEMES[1].accent);
        }
    }

    /// Gives everything its place; `false` as long as the page still waits for style sheets.
    fn arrange_page(&mut self, ui: &mut Ui, size: (i32, i32)) -> bool {
        if let Some(until) = self.tab.styles_until {
            if self.tab.sheets > 0 && time_ms() < until {
                ui.wake_in(until.saturating_sub(time_ms()));
                return false;
            }
            // Now it is known which pictures have a place, and how large they are.
            self.tab.styles_until = None;
            self.tab.view.arrange(&self.letters, size);
            self.load_parts();
        }
        self.tab.view.arrange(&self.letters, size);
        true
    }

    fn frame_page(&mut self, ui: &mut Ui, view: Rect) {
        if !self.arrange_page(ui, (view.w, view.h)) {
            ui.canvas.fill(view, WHITE);
            return;
        }
        self.look_after_frames(ui);
        self.tab.view.page.scrolled(self.tab.scroll.1);
        self.mouse(ui, view);
        match (self.tab.focus, ui.key()) {
            (Focus::Page, Some(k)) => {
                self.page_key(k, view);
                self.tell_key(k);
            }
            (Focus::Field(_), Some(k)) if k.code == key::ESC => self.tab.focus = Focus::Page,
            _ => {}
        }
        self.tab.view.arrange(&self.letters, (view.w, view.h));
        if let Some(target) = self.tab.target.take() {
            self.tab.scroll.1 = match target.as_str() {
                "" | "top" => 0,
                _ => self.tab.view.page.anchor(&self.tab.view.doc, &target).unwrap_or(self.tab.scroll.1),
            };
        }
        let page = &self.tab.view.page;
        self.tab.scroll.0 = self.tab.scroll.0.clamp(0, (page.width - view.w).max(0));
        self.tab.scroll.1 = self.tab.scroll.1.clamp(0, (page.height - view.h).max(0));
        self.tab.view.page.scrolled(self.tab.scroll.1);
        self.draw_page(ui, view);
        self.tell_boxes((view.w, view.h));
        self.arrange_frames(ui);
        let (first, total) = (self.tab.scroll.1 as usize, self.tab.view.page.height as usize);
        let bar = core::mem::replace(&mut ui.theme, &THEMES[1]);
        ui.scrollbar(view, first, view.h as usize, total);
        ui.theme = bar;
    }
}

fn is_file_field(doc: &Document, n: usize) -> bool {
    doc.tag(n) == "input" && doc.field_kind(n).eq_ignore_ascii_case("file")
}

/// What the fields of a page did while they were drawn.
#[derive(Default)]
struct Entry {
    enter: Option<usize>,
    typed: Option<(usize, String)>,
}

/// How large a picture is drawn. `own`: its size, `usual`: if nothing else is said.
fn fitted(fit: Fit, own: (i32, i32), place: (i32, i32), usual: (i32, i32)) -> (i32, i32) {
    let (w, h) = (own.0.max(1) as i64, own.1.max(1) as i64);
    let (pw, ph) = (place.0 as i64, place.1 as i64);
    let by_width = (pw, pw * h / w);
    let by_height = (ph * w / h, ph);
    let size = match fit {
        Fit::None => return usual,
        Fit::Cover => if by_width.1 >= ph { by_width } else { by_height },
        Fit::Contain => if by_width.1 <= ph { by_width } else { by_height },
        Fit::Size(want_w, want_h) => match (want_w.of(place.0), want_h.of(place.1)) {
            (Some(w), Some(h)) => (w as i64, h as i64),
            (Some(to), None) => (to as i64, to as i64 * h / w),
            (None, Some(to)) => (to as i64 * w / h, to as i64),
            (None, None) => (w, h),
        },
    };
    (size.0.clamp(1, 50_000) as i32, size.1.clamp(1, 50_000) as i32)
}

/// In the controls of a sound: where one presses to play, to go somewhere, and to be quiet.
fn media_places(r: Rect) -> [Rect; 3] {
    let y = r.bottom() - 34;
    let from = r.x + 40 + Font::Ui.width("00:00 / 00:00") + 12;
    [Rect::new(r.x + 6, y, 28, 28), Rect::new(from, y, (r.right() - 42 - from).max(0), 28), Rect::new(r.right() - 34, y, 28, 28)]
}

fn draw_ground(canvas: &mut Canvas, r: Rect, p: &Picture, own: (i32, i32), g: &Ground) {
    let (w, h) = fitted(g.fit, own, (r.w, r.h), own);
    let clip = canvas.clip();
    canvas.set_clip(r.intersect(clip));
    let seen = canvas.clip();
    // Percents: so far of what is left over.
    let start = |i: usize, room: i32| match g.at[i] {
        Length::Is { px, percent } => px + (room as f32 * percent / 100.0) as i32,
        Length::Auto => 0,
    };
    let places = |i: usize, from: i32, whole: i32, size: i32, seen: (i32, i32)| {
        let first = from + start(i, whole - size);
        if !g.repeat[i] {
            return (first, 1);
        }
        let first = first + (seen.0 - first).div_euclid(size) * size;
        (first, (seen.1 - first + size - 1) / size)
    };
    let (x, across) = places(0, r.x, r.w, w, (seen.x, seen.right()));
    let (y, down) = places(1, r.y, r.h, h, (seen.y, seen.bottom()));
    if across as i64 * down as i64 > 20_000 {
        // Tiny ones are only a colour or a fine pattern.
        canvas.picture(r, &p.pixels, p.w, p.h);
    } else {
        for i in 0..across * down {
            canvas.picture(Rect::new(x + i % across * w, y + i / across * h, w, h), &p.pixels, p.w, p.h);
        }
    }
    canvas.set_clip(clip);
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

    /// `policy`: what the server said about it.
    fn start_scripts(&mut self, policy: &str, ui: &mut Ui) {
        let Some(url) = self.tab.view.url.clone() else { return };
        // What is within a page of another site must not know who the user is.
        let known = self.knows(&url);
        let stored = Some(()).filter(|_| known).and_then(|_| files::read_all(&store_file(&url)).ok()).and_then(|s| String::from_utf8(s).ok());
        let stored = stored.filter(|s| !s.is_empty() && s.split('\0').count() % 2 == 0);
        let count = stored.as_ref().map_or(0, |s| s.split('\0').count() / 2);
        let stored = stored.map_or(String::new(), |s| s + "\0");
        let part = self.tab.history[self.tab.at].address.split_once('#').map_or(String::new(), |(_, p)| format!("#{}", p.replace('\0', "")));
        let cookies = if known { self.jar.for_scripts(&url, unix_time()) } else { String::new() };
        let (w, h) = self.room(ui);
        let depth = self.around.len();
        let policy = policy.replace('\0', "");
        let begin = format!("{url}{part}\0{}\0{}\0{policy}\0{cookies}\0{depth}\0{count}\0{stored}{}", w, h, self.tab.view.html);
        match scripts::start(&begin, settings::load_zone(), self.reports) {
            Ok(pid) => {
                self.pages += 1;
                self.tab.history[self.tab.at].step = Some((self.pages, 0));
                self.tab.live = Some(Live::new(pid, self.pages, url));
            }
            Err(_) => {
                self.tab.status = "Not enough memory for the scripts of this page".into();
                self.tab.view.live = false;
                self.tab.view.doc.with_scripts(false);
                self.tab.view.changed();
            }
        }
    }

    fn end_scripts(&mut self) {
        self.tab.frames.drain(..).for_each(Frame::end);
        self.tab.media.drain(..).for_each(Media::end);
        if let Some(live) = self.tab.live.take() {
            save_store(&live);
            live.end();
        }
    }

    /// Messages that wait, answers that do not come, and what is to be saved.
    fn look_after_scripts(&mut self, ui: &mut Ui) {
        self.look_after_own_scripts(ui);
        for i in 0..self.tab.frames.len() {
            self.within(i, |b| b.look_after_scripts(ui));
        }
    }

    fn look_after_own_scripts(&mut self, ui: &mut Ui) {
        if self.tab.media.iter_mut().fold(false, |left, m| m.pump() | left) {
            ui.wake_in(50);
        }
        let Some(live) = &mut self.tab.live else { return };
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
                if let Some(n) = self.tab.view.node(key) {
                    self.follow(n);
                }
            }
            After::Submit(key) => {
                if let Some(n) = self.tab.view.node(key) {
                    self.submit(n);
                }
            }
            After::Nothing => {}
        }
    }

    /// Loads what the page needs and has not asked for yet.
    fn load_parts(&mut self) {
        let from = self.tab.view.url.clone();
        let sheets = self.tab.view.wanted_sheets();
        let pictures = self.tab.view.wanted_pictures();
        self.tab.waiting.extend(sheets.into_iter().map(|(url, need)| Fetch::new(url, Job::Part(need), from.clone())));
        self.tab.waiting.extend(pictures.into_iter().map(|(source, need)| match source {
            Source::Web(url) => Fetch::new(url, Job::Part(need), from.clone()),
            Source::Data(data) => Fetch::data(data, need, from.clone()),
        }));
        self.load_more();
    }

    fn tell_cookies(&mut self) {
        if let Some(live) = self.tab.live.as_mut().filter(|l| frames::knows(&self.around, &l.url)) {
            let text = self.jar.for_scripts(&live.url, unix_time());
            live.send(scripts::COOKIES, text);
        }
    }

    fn tell_boxes(&mut self, size: (i32, i32)) {
        let Some(live) = &mut self.tab.live else { return };
        let (x, y) = self.tab.scroll;
        if core::mem::take(&mut self.tab.view.moved) {
            let boxes = self.tab.view.boxes();
            live.tell(tell::BOXES, format!("{x}\0{y}\0{}\0{}\0{}\0{boxes}", size.0, size.1, self.tab.view.page.height));
            self.tab.told_scroll = y;
        } else if self.tab.told_scroll != y {
            self.tab.told_scroll = y;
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
            _ if k.char == '\n' => "Enter".into(),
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
        if let Some(live) = &mut self.tab.live {
            live.tell(tell::KEY, format!("{name}\0{code}"));
        }
    }

    /// What a script asks for. It decides nothing here: each wish is checked.
    fn script_wants(&mut self, what: u8, text: &str, ui: &mut Ui) {
        let Some(live) = &mut self.tab.live else { return };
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
                let active = if let Focus::Field(n) = self.tab.focus { self.tab.view.keys.get(n).copied() } else { None };
                self.tab.view.replace(doc, keys, is_newest, active);
                if let Some(key) = active {
                    self.tab.focus = self.tab.view.node(key).map_or(Focus::Page, Focus::Field);
                }
                // Its places are wanted even if nothing moves.
                self.tab.view.changed();
                if self.tab.styles_until.is_none() {
                    self.tab.styles_until = Some(0);
                }
            }
            ask::OPEN => {
                let (page, touched) = (live.url.clone(), live.touched);
                if rest == "2" {
                    // One for each thing that the user does, else a page could open many.
                    live.touched = false;
                    let url = Url::parse(&vayra_web::encode_address(first.split('#').next().unwrap_or("")));
                    match url {
                        Some(url) if touched && (url.secure || !page.secure) => self.open_apart(Some(page), first, true),
                        _ => self.tab.status = "The page wanted to open another one".into(),
                    }
                    return;
                }
                if rest == "3" && self.is_framed() {
                    if touched {
                        self.open_around(Some(page), first);
                    }
                    return;
                }
                // Without the user a page must not fill the history.
                let how = if rest == "1" || !touched { How::To(self.tab.at) } else { How::New };
                match Url::parse(&vayra_web::encode_address(first.split('#').next().unwrap_or(""))) {
                    Some(url) if url.secure || !page.secure => self.open_for(Some(page), first, None, how),
                    _ => self.tab.status = "The page leads to an address that cannot be opened".into(),
                }
            }
            ask::SET_COOKIE if !frames::knows(&self.around, &live.url) => {}
            ask::SET_COOKIE => {
                self.jar.set_by_script(&live.url, text, unix_time());
                if self.jar.has_changes() {
                    save_cookies(&mut self.jar);
                }
                self.tell_cookies();
            }
            ask::FETCH => match live::read_request(text, &live.url) {
                Some(Ok(r)) if !self.tab.view.policy.allows(r.kind, &r.url.to_string(), "", false) => {
                    println!("[page] refused by the policy of the page: {}", r.url);
                    live.tell(tell::ANSWER, format!("{}\0\0\0\0t\0", r.id));
                }
                Some(Ok(mut r)) if self.tab.waiting.len() < MAX_WISHES => {
                    let fetch = Fetch::new(r.url, Job::Answer(r.id, r.no_cookies, r.kind), Some(live.url.clone()));
                    let form = r.extras.form.take();
                    let mut fetch = Fetch { form, extras: r.extras, ..fetch };
                    fetch.asks = fetch.needs_permission().is_some();
                    self.tab.waiting.push_back(fetch);
                    self.load_more();
                }
                Some(Ok(live::Request { id, .. }) | Err(id)) => live.tell(tell::ANSWER, format!("{id}\0\0\0\0t\0")),
                None => {}
            },
            ask::SOCKET => {
                let (page, policy, jar, reports, around) = (live.url.clone(), &self.tab.view.policy, &self.jar, self.reports, &self.around);
                live.socket_wants(text, |address, protocols| {
                    // As pages, only the scheme is called differently.
                    let url = Url::parse(&format!("http{}", address.strip_prefix("ws")?))?;
                    if page.secure && !url.secure || !policy.allows(Kind::Connect, address, "", false) {
                        println!("[page] refused: {address}");
                        return None;
                    }
                    let is_same = cookies::site(&page.host) == cookies::site(&url.host) && frames::knows(around, &url);
                    let cookies = if is_same { jar.header(&url, From::Same, unix_time()) } else { String::new() };
                    let extras = Extras { cookies, origin: page.origin(), method: protocols.into(), ..Extras::default() };
                    sockets::start(&url.to_string(), &extras, reports).ok()
                });
            }
            ask::MEDIA => {
                if let Ok(key) = first.parse() {
                    let (what, value) = rest.split_once('\0').unwrap_or((rest, ""));
                    self.media_wants(key, what, value);
                }
            }
            ask::WANT => {
                let wish = self.tab.view.resolve_part(text).filter(|_| self.tab.waiting.len() < MAX_WISHES);
                let Some(url) = wish else {
                    return live.send(scripts::SCRIPT, format!("{text}\00\0"));
                };
                let mut fetch = Fetch::new(url, Job::Script, Some(live.url.clone()));
                fetch.extras.origin = text.into();
                // Scripts come before pictures.
                let at = self.tab.waiting.iter().position(|f| matches!(f.job, Job::Part(Need::Picture(..)))).unwrap_or(self.tab.waiting.len());
                self.tab.waiting.insert(at, fetch);
                self.load_more();
            }
            ask::SUBMIT => {
                let key = if rest.is_empty() { first } else { rest };
                if let Some(n) = key.parse().ok().and_then(|k| self.tab.view.node(k)) {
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
                    let visit = &mut self.tab.history[self.tab.at];
                    (visit.address, visit.step) = (first.into(), step);
                } else {
                    self.tab.history[self.tab.at].scroll = self.tab.scroll.1;
                    self.tab.history.truncate(self.tab.at + 1);
                    let from = self.tab.history[self.tab.at].from.clone();
                    self.tab.history.push(Visit { address: first.into(), scroll: 0, step, from });
                    if self.tab.history.len() > MAX_HISTORY {
                        self.tab.history.remove(0);
                    }
                    self.tab.at = self.tab.history.len() - 1;
                }
                live.url = url;
                if self.around.is_empty() {
                    self.visited = first.into();
                    keep::add_visit(first, &self.tab.view.doc.title());
                    self.visits = None;
                    self.tabs_changed();
                }
                let Some(live) = &mut self.tab.live else { return };
                self.tab.view.url = Some(live.url.clone());
                if self.tab.focus != Focus::Address {
                    self.tab.address = Field::new(first);
                }
            }
            ask::GO => {
                let to = first.parse::<i32>().ok().and_then(|n| self.tab.at.checked_add_signed(n as isize));
                match to {
                    Some(to) if to == self.tab.at => self.reload(),
                    Some(to) => self.go(to),
                    None => {}
                }
            }
            ask::SCROLL => {
                let page = &self.tab.view.page;
                let place = first.parse().ok().and_then(|k| self.tab.view.node(k)).and_then(|n| page.boxes(&self.tab.view.doc).get(&n).map(|r| r.y));
                self.tab.scroll.1 = place.or(rest.parse().ok()).unwrap_or(self.tab.scroll.1);
            }
            ask::SAY => self.tab.status = format!("The page says: {}", text.chars().map(|c| if c.is_control() { ' ' } else { c }).take(200).collect::<String>()),
            ask::LOG => println!("[page] {}", text.chars().map(|c| if c.is_control() { ' ' } else { c }).take(1000).collect::<String>()),
            // The page around it may be of the same site and would lose what it keeps itself.
            ask::STORE if !self.around.is_empty() => {}
            ask::POST => {
                if let Some((target, data)) = rest.split_once('\0') {
                    self.post(first, target, data);
                }
            }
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

impl Browser {
    /// A message for the tab at `now`.
    fn tab_message(&mut self, ui: &mut Ui, data: &[u8], cap: Option<Cap>, sender: u64) {
        let how = ended_child(sender, data);
        let ended = how.map(|(pid, _)| pid);
        if let Some(live) = self.tab.live.as_ref().filter(|l| l.pid == ended.unwrap_or(sender)) {
            if data.first() == Some(&scripts::HELLO) && ended.is_none() {
                if let (Some(cap), Some(live)) = (cap, &mut self.tab.live) {
                    live.connect(cap);
                }
                return;
            }
            if ended.is_some() {
                // Then the page goes on without them.
                if how.is_some_and(|h| h.1 == scripts::NO_MEMORY as u64) {
                    self.tab.status = "Shown without its scripts: there is not enough memory for them".into();
                    self.tab.view.restore();
                } else if !live.has_shown {
                    self.tab.view.doc.with_scripts(false);
                    self.tab.view.changed();
                }
                self.end_scripts();
            } else if free_memory() < LEAST_FREE {
                // Better than to end the whole Browser.
                self.tab.status = "The scripts of this page were stopped: there is not enough memory".into();
                let _ = kill(live.pid);
            } else if data.first() == Some(&scripts::DRAWN) {
                if let Some((_, content)) = scripts::read_bytes(data, cap) {
                    self.tab.view.draw_on(&content);
                }
                if let Some(live) = &mut self.tab.live {
                    live.tell(tell::SEEN, String::new());
                }
            } else if let Some((what, text)) = scripts::read(data, cap) {
                self.script_wants(what, &text, ui);
            }
            if let Some(cap) = cap {
                let _ = cap.close();
            }
            return;
        }
        if let Some(live) = self.tab.live.as_mut().filter(|l| l.has_socket(ended.unwrap_or(sender))) {
            // Without memory for more, the connection ends.
            let news = ended.is_none().then_some(data).filter(|_| free_memory() >= LEAST_FREE);
            let kept = live.socket_says(ended.unwrap_or(sender), news, cap);
            if let Some(cap) = cap.filter(|_| !kept) {
                let _ = cap.close();
            }
            return self.look_after_scripts(ui);
        }
        if let Some(i) = self.tab.media.iter().position(|m| m.pid == ended.unwrap_or(sender)) {
            let kept = self.media_says(i, if ended.is_some() { None } else { vayra_user::media::read(data) }, ended.is_some(), cap);
            if let Some(cap) = cap.filter(|_| !kept) {
                let _ = cap.close();
            }
            return self.look_after_scripts(ui);
        }
        // Others, such as those that were stopped, do not count any more.
        let from = self.tab.loading.iter().position(|l| l.0 == ended.unwrap_or(sender));
        if let Some(i) = from {
            let what = if ended.is_some() { None } else { load::read(data, cap) };
            if let Some(Loaded::Cookie(line)) = &what {
                // More follows from this program.
                let fetch = &self.tab.loading[i].1;
                if let (Some(url), true) = (fetch.url(), fetch.has_cookies()) {
                    if frames::knows(&self.around, url) {
                        self.jar.set(url, line, unix_time());
                    }
                }
            } else if let Some(Loaded::Want(file, from)) = what {
                let fetch = &self.tab.loading[i].1;
                if let (Some(file), Some(cap)) = (fetch.files.get(file), cap) {
                    self.tab.status = format!("Sending {}: {} of {}", file.name(), ui::size(from.min(file.size)), ui::size(file.size));
                    load::give_part(cap, &file.read(from, load::FILE_PART));
                }
            } else {
                if self.jar.has_changes() {
                    save_cookies(&mut self.jar);
                    self.tell_cookies();
                }
                let (pid, fetch) = self.tab.loading.remove(i);
                if fetch.files.iter().any(|f| f.size > 0) && self.tab.status.starts_with("Sending") {
                    self.tab.status.clear();
                }
                if let Some(Loaded::File(name, _, length)) = what {
                    // What the server says, then the page, then the address.
                    let fallback = fetch.url().map_or_else(|| "index.html".into(), |u| saved::from_percent(&u.file_name()));
                    let own = Some(name).filter(|n| !n.is_empty()).unwrap_or(fetch.name);
                    let name = if own.is_empty() { fallback } else { own };
                    if fetch.extras.save != Save::Never {
                        self.begin_download(pid, &name, length);
                    }
                    self.load_more();
                } else {
                    self.arrived(fetch, what, ui);
                    self.load_more();
                }
            }
        }
        if let Some(cap) = cap {
            let _ = cap.close();
        }
    }

}

impl App for Browser {
    fn message(&mut self, ui: &mut Ui, data: &[u8], cap: Option<Cap>, from: &Received) {
        let sender = from.sender;
        let ended = ended_child(sender, data).map(|(pid, _)| pid);
        let from = ended.unwrap_or(sender);
        if let Some(d) = self.downloads.iter_mut().find(|d| d.pid == from && d.runs()) {
            d.receive(if ended.is_some() { None } else { load::read(data, cap) });
            if !d.runs() {
                let _ = windows::notify(&d.describe());
            }
            if let Some(cap) = cap {
                let _ = cap.close();
            }
            return;
        }
        let is_for = |t: &Tab| -> bool { t.live.as_ref().is_some_and(|l| l.pid == from || l.has_socket(from)) || t.media.iter().any(|m| m.pid == from) || t.loading.iter().any(|l| l.0 == from) };
        let here = self.now;
        let found = |t: &Tab| t.path_to(&is_for);
        let elsewhere = || self.tabs.iter().enumerate().find_map(|(i, t)| Some((i, found(t)?)));
        let (to, path) = found(&self.tab).map(|p| (here, p)).or_else(elsewhere).unwrap_or((here, Vec::new()));
        self.turn_to(to);
        self.at(&path, &mut |b| b.tab_message(ui, data, cap, sender));
        self.grant_wishes();
        // Others may have waited for a program to end.
        for i in 0..self.tabs.len() {
            let waits = if i == self.now { self.tab.waits() } else { self.tabs[i].waits() };
            if waits {
                self.turn_to(i);
                self.load_everywhere();
            }
        }
        self.turn_to(here);
        if to != here {
            // What the user looks at does not change because of a page that is hidden.
            self.wanted = None;
        }
    }

    fn moved(&mut self, _: &mut Ui, at: Option<(i32, i32)>) -> bool {
        if self.own_kind().is_some() || self.asks_to_close || self.asks_clear_history || self.more_open {
            return false;
        }
        self.moved_in(self.page_area, at)
    }

    fn state(&self) -> Option<Vec<u8>> {
        let visit = &self.tab.history[self.tab.at];
        (!visit.address.is_empty() && !visit.address.starts_with(OWN)).then(|| visit.write(self.tab.scroll.1).into_bytes())
    }

    fn rest(&mut self) -> Option<Vec<u8>> {
        let here = self.now;
        self.turn_to(0);
        let mut state = format!("{SLEPT}{}{here}", if self.owns_session { OWNER } else { "" });
        let mut can = !self.downloads.iter().any(Download::runs) && self.offered.is_none();
        for i in 0..self.tabs.len() {
            self.turn_to(i);
            can &= self.tab.can_sleep();
            state.push(NEXT_TAB);
            state += &self.tab.write();
        }
        self.turn_to(here);
        can &= state.len() <= MAX_STATE;
        if can {
            self.save_session(Doing::Asleep);
            // Closing the window now is not what the user does.
            self.owns_session = false;
        }
        can.then(|| state.into_bytes())
    }

    fn chosen(&mut self, _: &mut Ui, file: Chosen) {
        let here = self.now;
        let found = |t: &Tab| t.path_to(&|t| t.choosing.is_some());
        let elsewhere = || self.tabs.iter().enumerate().find_map(|(i, t)| Some((i, found(t)?)));
        let (to, path) = found(&self.tab).map(|p| (here, p)).or_else(elsewhere).unwrap_or((here, Vec::new()));
        self.turn_to(to);
        let mut file = Some(file);
        self.at(&path, &mut |b| file.take().into_iter().for_each(|f| b.put_file(f)));
        self.turn_to(here);
    }

    fn close(&mut self, _: &mut Ui) -> bool {
        if self.downloads.iter().any(Download::runs) {
            self.asks_to_close = true;
            return false;
        }
        self.end_all();
        true
    }

    fn frame(&mut self, ui: &mut Ui) {
        let dialog = self.asks_to_close || self.asks_clear_history;
        let held = dialog.then(|| ui.hold_event());
        self.draw(ui);
        if let Some(held) = held {
            ui.event = held;
            if self.asks_to_close {
                self.ask_to_close(ui);
            } else if self.asks_clear_history {
                self.ask_clear_history(ui);
            }
        }
    }
}

impl Browser {
    /// The mouse is there in the window, or not over this page any more. `area`: where that is.
    fn moved_in(&mut self, area: Rect, at: Option<(i32, i32)>) -> bool {
        let window = at;
        let at = at.filter(|(x, y)| area.contains(*x, *y) && self.tab.styles_until.is_none());
        let at = at.map(|(x, y)| (x - area.x + self.tab.scroll.0, y - area.y + self.tab.scroll.1));
        let page = &self.tab.view.page;
        let over = at.and_then(|(x, y)| page.node_at(x, y).or(page.link_at(x, y)));
        if let Some(live) = &mut self.tab.live {
            let key = over.map(|n| self.tab.view.keys[n]);
            // Many pages do something each time; they get as much as they can show.
            if self.tab.told_over.0 != key || key.is_some() && time_ms() >= self.tab.told_over.1 + MOVES_MS {
                self.tab.told_over = (key, time_ms());
                live.tell(tell::MOVE, key.zip(at).map_or(String::new(), |(k, (x, y))| format!("{k}\0{x}\0{y}")));
            }
        }
        let page = over.filter(|n| self.tab.view.doc.tag(*n) == "iframe").map(|n| self.tab.view.keys[n]);
        self.tab.pointed = page;
        let mut changed = self.tab.view.set_over(over);
        for i in 0..self.tab.frames.len() {
            let (key, area) = (self.tab.frames[i].key, self.tab.frames[i].area);
            changed |= self.within(i, |b| b.moved_in(area, window.filter(|_| page == Some(key)))).unwrap_or(false);
        }
        changed
    }

    /// Before the window closes.
    fn end_all(&mut self) {
        self.save_session(Doing::Closed);
        for i in 0..self.tabs.len() {
            self.turn_to(i);
            self.stop();
            self.end_scripts();
        }
    }

    fn draw(&mut self, ui: &mut Ui) {
        if let Some(i) = self.wanted.take() {
            self.look_at(i);
        }
        self.shown = self.now;
        self.look_after_scripts(ui);
        self.grant_wishes();
        self.look_after_tabs(ui);
        self.look_after_session(ui);
        // Handle the More menu first so its deferred popup catches clicks and keys before anything behind it.
        let top_y = ui.area.y + if self.tabs.len() > 1 { TABS } else { 0 };
        self.more_menu(ui, (ui.area.right() - 8, top_y + BAR - 7 + 4));

        if let Some(k) = ui.key() {
            let taken = match k.shortcut() {
                _ if k.ctrl() && k.shift() && matches!(k.code, key::PAGE_UP | key::PAGE_DOWN) => {
                    let to = if k.code == key::PAGE_UP { self.now.saturating_sub(1) } else { self.now + 1 };
                    self.move_tab(to);
                    true
                }
                Some(b'f') => {
                    if self.own_kind().is_none() {
                        self.open_find();
                    }
                    true
                }
                Some(b'd') => {
                    self.toggle_mark();
                    true
                }
                Some(b'h') => {
                    self.open(own::HISTORY, How::New);
                    true
                }
                Some(b'c') => self.where_keys_go(&mut |b| b.tab.focus == Focus::Page && b.copy_selection()),
                Some(b'a') => self.where_keys_go(&mut |b| {
                    let is_page = b.tab.focus == Focus::Page;
                    if is_page {
                        b.select_all();
                    }
                    is_page
                }),
                _ if k.ctrl() && matches!(k.code, key::TAB | key::PAGE_UP | key::PAGE_DOWN) => {
                    let back = k.code == key::PAGE_UP || k.code == key::TAB && k.modifiers & SHIFT != 0;
                    let count = self.tabs.len();
                    self.look_at((self.now + if back { count - 1 } else { 1 }) % count);
                    true
                }
                Some(b't') if k.modifiers & SHIFT != 0 => {
                    self.reopen();
                    true
                }
                Some(b't') => {
                    if let Some(new) = self.new_tab(None) {
                        self.look_at(new);
                    }
                    true
                }
                Some(b'w') => {
                    self.close_tab(self.now, ui);
                    true
                }
                Some(n @ b'1'..=b'9') => {
                    // 9 is the last one.
                    self.look_at(if n == b'9' { self.tabs.len() - 1 } else { (n - b'1') as usize });
                    true
                }
                Some(b'l') => {
                    self.tab.focus = Focus::Address;
                    self.tab.address = Field::new(&self.tab.address.text);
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
        if self.tabs.len() > 1 {
            let row = area.cut_top(TABS);
            self.tab_row(ui, row);
        }
        let bar = area.cut_top(BAR);
        let downloads_anchor = self.bar(ui, bar);
        self.page_area = area;

        self.leave_downloads(ui, area, downloads_anchor);
        let hold_for_overlay = self.overlay_consumes(ui, area, downloads_anchor);
        let held = hold_for_overlay.then(|| ui.hold_event());
        if let Some(kind) = self.own_kind() {
            self.draw_own_page(ui, area, kind);
        } else {
            self.frame_page(ui, area);
            self.grant_wishes();
            if self.tab.view.wants_mouse() || !self.tab.frames.is_empty() {
                ui.follow_mouse();
            }
        }
        if let Some(held) = held {
            ui.event = held;
        }
        self.draw_overlays(ui, area, downloads_anchor);

        if !self.tab.status.is_empty() && !self.tab.status.starts_with("Loading ") {
            let t = ui.theme;
            let text = own::clean_text(&self.tab.status, 120);
            let w = (Font::Small.width(&text) + 20).clamp(48, (area.w - 28).max(48));
            let pill = Rect::new(area.x + 14, area.bottom() - 14 - 28, w, 28);
            ui.canvas.shadow(pill, 8, 10, 60);
            ui.canvas.round(pill, 8, t.raised);
            ui.canvas.outline(pill, 8, t.line);
            ui.canvas.label(Rect::new(pill.x + 10, pill.y, (pill.w - 20).max(0), pill.h), &text, Font::Small, t.muted);
        }
        if self.tab.view.live {
            self.tab.title = title_of(&self.tab.view); // Scripts may change it.
        }
        ui.set_title(&self.tab.title);
        self.shown = self.now;
    }
}
