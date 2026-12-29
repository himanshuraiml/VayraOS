//! The pages that the Browser makes itself, and what the user does besides looking at
//! pages: bookmarks, passwords, finding, selecting, downloads and sending files.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::ops::Range;

use new_os_hal::saved::Offer;
use vayra_script::codes::tell;
use vayra_user::files::Chosen;
use vayra_user::gfx::{Font, Rect};
use vayra_user::ui::{key, Field, Ui};
use vayra_user::windows::{self, DOWNLOADS};
use vayra_user::*;
use vayra_web::Item;

use crate::downloads::{Download, State};
use crate::keep::{self, Doing};
use crate::page::{escape, View};
use crate::{Browser, Focus, How, NEXT_TAB};

/// Begins the addresses that only the Browser itself can open and link to.
pub const OWN: &str = "vayra:";
pub const BOOKMARKS: &str = "vayra:bookmarks";
pub const HISTORY: &str = "vayra:history";
pub const PASSWORDS: &str = "vayra:passwords";
/// Links on these pages; what they are about follows after a space.
const UNMARK: &str = "vayra:unmark";
const FORGET_VISITS: &str = "vayra:forget-history";
const COPY_PASSWORD: &str = "vayra:copy-password";
const DROP_PASSWORD: &str = "vayra:drop-password";

const STYLE: &str = "<style>body{max-width:720px;margin:32px auto;padding:0 20px;color:#334155}h1{color:#0d9488;font-size:26px}
h2{font-size:16px;margin:24px 0 6px}p{line-height:1.5;margin:4px 0}small{color:#64748b}</style>";
/// Rows of the history that are shown.
const MAX_ROWS: usize = 300;
const MAX_DOWNLOADS: usize = 4;
/// So long after a change the tabs are saved.
const SESSION_MS: u64 = 1500;
/// Narrower windows are used like a phone: dragging moves the page.
pub const NARROW: i32 = 560;

const SELECTED: u32 = 0xB4_D5FE;
const FOUND: u32 = 0xFF_E58A;
const FOUND_NOW: u32 = 0xFF_A733;

/// A part of the text of the page.
pub struct Selection {
    pub range: Range<usize>,
    /// Where it began; this stays selected.
    from: Range<usize>,
    text: String,
    version: u64,
}

pub struct Find {
    field: Field,
    /// For which text on which page this is.
    done: (String, u64),
    found: Vec<Range<usize>>,
    now: usize,
}

/// A password that was just used.
pub struct Offered {
    origin: String,
    user: String,
    secret: String,
    change: bool,
}

/// A row at the bottom with buttons. Returns the one that was pressed.
fn strip(ui: &mut Ui, area: &mut Rect, text: &str, buttons: &[&str]) -> Option<usize> {
    let row = area.cut_bottom(42);
    let t = ui.theme;
    ui.canvas.fill(row, t.sidebar);
    ui.canvas.fill(Rect::new(row.x, row.y, row.w, 1), t.border);
    let mut x = row.right() - 8;
    let mut pressed = None;
    for (i, label) in buttons.iter().enumerate().rev() {
        let w = (Font::Ui.width(label) + 20).min(180);
        x -= w;
        if ui.button(Rect::new(x, row.y + 6, w, 30), label, true) {
            pressed = Some(i);
        }
        x -= 6;
    }
    ui.canvas.label(Rect::new(row.x + 12, row.y, x - row.x - 16, row.h), text, Font::Ui, t.text);
    pressed
}

fn own_view(title: &str, body: &str) -> View {
    View::new(None, format!("<title>{title}</title>{STYLE}<h1>{title}</h1>{body}").as_bytes(), "text/html")
}

/// One of the pages that begin with [`OWN`].
pub fn page(address: &str) -> Option<View> {
    let name = |title: &str, address: &str| escape(if title.is_empty() { address } else { title });
    let mut body = String::new();
    match address {
        BOOKMARKS => {
            for b in keep::bookmarks().0 {
                let to = escape(&b.address);
                body += &format!("<p><a href=\"{to}\">{}</a> &nbsp; <small><a href=\"{UNMARK} {to}\">Remove</a></small></p>", name(&b.title, &b.address));
            }
            if body.is_empty() {
                body += "<p>There are none yet. The star next to the address or Ctrl+D adds the page that you see.</p>";
            }
            Some(own_view("Bookmarks", &body))
        }
        HISTORY => {
            let offset = settings::load_zone() as i64 * 60;
            let mut day = String::new();
            for v in keep::visits().iter().rev().take(MAX_ROWS) {
                let at = v.at.saturating_add_signed(offset);
                let date = time::date(at);
                if date != day {
                    body += &format!("<h2>{date}</h2>");
                    day = date;
                }
                body += &format!("<p><small>{}</small> &nbsp; <a href=\"{}\">{}</a></p>", time::clock(at), escape(&v.address), name(&v.title, &v.address));
            }
            body = match body.is_empty() {
                true => "<p>There is nothing yet.</p>".into(),
                false => format!("<p><a href='{FORGET_VISITS}'>Clear the history</a></p>{body}"),
            };
            Some(own_view("History", &body))
        }
        PASSWORDS => {
            for p in keep::passwords().0 {
                let which = escape(&format!("{} {}", p.origin, p.user));
                let copy = if p.secret.is_some() { format!("<a href=\"{COPY_PASSWORD} {which}\">Copy</a> &nbsp; ") } else { String::new() };
                let user = if p.secret.is_some() { escape(&p.user) } else { "never saved".into() };
                body += &format!("<p><b>{}</b> &nbsp; {user} &nbsp; <small>{copy}<a href=\"{DROP_PASSWORD} {which}\">Remove</a></small></p>", escape(&p.origin));
            }
            if !keep::can_keep_passwords() {
                body += "<p>This disk is not encrypted, so passwords are not saved.</p>";
            } else if body.is_empty() {
                body += "<p>There are none yet. After you log in somewhere, the Browser asks whether to save the password.</p>";
            }
            Some(own_view("Passwords", &body))
        }
        _ => None,
    }
}

impl Browser {
    /// Whether the page that is shown was made by the Browser itself.
    pub fn is_own(&self) -> bool {
        let address = &self.tab.history[self.tab.at].address;
        self.around.is_empty() && self.tab.view.url.is_none() && (address.is_empty() || address.starts_with(OWN))
    }

    /// Follows a link that only works on pages of the Browser. `false` if it is another one.
    pub fn follow_own(&mut self, link: &str) -> bool {
        let (what, about) = link.split_once(' ').unwrap_or((link, ""));
        let is_it = |p: &new_os_hal::saved::Password| format!("{} {}", p.origin, p.user).trim() == about;
        let result = match what {
            BOOKMARKS | HISTORY | PASSWORDS => {
                self.open(what, How::New);
                return true;
            }
            UNMARK => keep::change_bookmarks(|b| {
                b.remove(about);
                true
            }),
            FORGET_VISITS => keep::forget_visits(),
            DROP_PASSWORD => keep::change_passwords(|all| {
                all.0.retain(|p| !is_it(p));
                true
            }),
            COPY_PASSWORD => {
                let all = keep::passwords();
                let secret = all.0.iter().find(|p| is_it(p)).and_then(|p| p.secret.as_deref());
                let copied = secret.is_some_and(windows::copy);
                self.tab.status = if copied { "The password is on the clipboard" } else { "It could not be copied" }.into();
                return true;
            }
            _ => return false,
        };
        self.bookmarks = keep::bookmarks();
        self.passwords = keep::passwords();
        self.tab.resume = self.tab.scroll.1;
        self.reload();
        if let Err(why) = result {
            self.tab.status = why;
        }
        true
    }

    // Bookmarks.

    pub fn is_marked(&self) -> bool {
        self.bookmarks.has(&self.tab.history[self.tab.at].address)
    }

    pub fn toggle_mark(&mut self) {
        let address = self.tab.history[self.tab.at].address.clone();
        if self.tab.view.url.is_none() {
            return;
        }
        let title = self.tab.view.doc.title();
        let is_new = !self.is_marked();
        let result = keep::change_bookmarks(|b| match is_new {
            true => b.add(&address, if title.is_empty() { &address } else { &title }),
            false => {
                b.remove(&address);
                true
            }
        });
        self.bookmarks = keep::bookmarks();
        self.tab.status = match result {
            Ok(()) if is_new => "Bookmarked".into(),
            Ok(()) => "Bookmark removed".into(),
            Err(why) => why,
        };
    }

    // The tabs for the next time.

    /// Something changed that belongs to them.
    pub fn tabs_changed(&mut self) {
        if self.owns_session && self.session_due.is_none() {
            self.session_due = Some(time_ms() + SESSION_MS);
        }
    }

    pub fn look_after_session(&mut self, ui: &mut Ui) {
        let Some(due) = self.session_due else { return };
        let now = time_ms();
        if due <= now {
            self.save_session(Doing::Open);
        } else {
            ui.wake_in(due - now);
        }
    }

    pub fn save_session(&mut self, doing: Doing) {
        if !self.owns_session {
            return;
        }
        self.session_due = None;
        let here = self.now;
        let mut tabs = String::new();
        let mut shown = 0;
        let mut count = 0;
        for i in 0..self.tabs.len() {
            self.turn_to(i);
            // An empty tab is no loss.
            if self.tab.history.iter().any(|v| !v.address.is_empty()) {
                if i <= here {
                    shown = count;
                }
                count += 1;
                tabs.push(NEXT_TAB);
                tabs += &self.tab.write();
            }
        }
        self.turn_to(here);
        keep::save_session(doing, &if count > 0 { format!("{shown}{tabs}") } else { tabs });
    }

    /// Moves the tab that is shown.
    pub fn move_tab(&mut self, to: usize) {
        if to < self.tabs.len() && to != self.now {
            core::mem::swap(&mut self.tab, &mut self.tabs[self.now]);
            let tab = self.tabs.remove(self.now);
            self.tabs.insert(to, tab);
            core::mem::swap(&mut self.tab, &mut self.tabs[to]);
            self.now = to;
            self.tabs_changed();
        }
    }

    // Passwords.

    /// Remembers what is in the form of a field or button, to ask whether to save it.
    pub fn note_password(&mut self, node: usize) {
        let Some(url) = self.tab.view.url.as_ref().filter(|_| self.around.is_empty()) else { return };
        let view = &self.tab.view;
        let doc = &view.doc;
        let kind = doc.field_kind(node).to_ascii_lowercase();
        let presses = matches!((doc.tag(node), kind.as_str()), ("form", _) | ("button", "submit") | ("input", "submit" | "image"));
        if !presses && !self.is_text_field(node) || !self.can_keep_passwords {
            return;
        }
        let secrets = self.fields_like(node, true);
        let filled: Vec<&(usize, String)> = secrets.iter().filter(|s| !s.1.is_empty()).collect();
        // The old one, the new one, and the new one again.
        let Some((field, secret)) = filled.get(if filled.len() >= 3 { 1 } else { 0 }) else { return };
        let user = self.fields_like(node, false).into_iter().rfind(|u| u.0 < *field && !u.1.is_empty()).map_or(String::new(), |u| u.1);
        let origin = url.origin();
        self.offered = match self.passwords.offer(&origin, &user, secret) {
            Offer::Nothing => None,
            offer => Some(Offered { origin, user, secret: secret.clone(), change: offer == Offer::Change }),
        };
    }

    /// The fields in the same form as `node` that are for passwords, or the other ones, and
    /// what is in them.
    fn fields_like(&self, node: usize, secret: bool) -> Vec<(usize, String)> {
        let view = &self.tab.view;
        let doc = &view.doc;
        let form = if doc.tag(node) == "form" { Some(node) } else { doc.form_of(node) };
        let is_one = |n: &usize| {
            let kind = doc.field_kind(*n).to_ascii_lowercase();
            doc.tag(*n) == "input" && if secret { kind == "password" } else { matches!(kind.as_str(), "text" | "email" | "tel") }
        };
        let own = (0..doc.nodes.len()).filter(is_one).filter(|n| doc.form_of(*n) == form);
        own.map(|n| (n, view.fields.get(&n).map_or_else(|| doc.attr(n, "value").unwrap_or("").into(), |f| f.text.clone()))).collect()
    }

    /// If the user is in a form to log in that is still empty: the fields for name and
    /// password.
    fn login_fields(&self) -> Option<(Option<usize>, usize)> {
        let Focus::Field(here) = self.tab.focus else { return None };
        if self.passwords.0.is_empty() || here >= self.tab.view.keys.len() || self.tab.view.doc.tag(here) != "input" {
            return None;
        }
        let secrets = self.fields_like(here, true);
        // With several, this is where a new one is set.
        let [(secret, text)] = &secrets[..] else { return None };
        let user = self.fields_like(here, false).into_iter().rfind(|u| u.0 < *secret).map(|u| u.0);
        (text.is_empty() && (here == *secret || Some(here) == user)).then_some((user, *secret))
    }

    /// Puts a text into a field as if the user had typed it.
    fn fill_in(&mut self, node: usize, text: &str) {
        let secret = self.tab.view.doc.field_kind(node).eq_ignore_ascii_case("password");
        self.tab.view.fields.insert(node, Field::holding(text, secret));
        self.tab.unique = true;
        let key = self.tab.view.keys[node];
        if let Some(live) = &mut self.tab.live {
            live.tell(tell::INPUT, format!("{key}\0{}", text.replace('\0', "")));
        }
    }

    // Finding.

    pub fn open_find(&mut self) {
        let old = self.find.take().map_or(String::new(), |f| f.field.text);
        self.find = Some(Find { field: Field::new(&old), done: (String::new(), 0), found: Vec::new(), now: 0 });
        self.tab.focus = Focus::Find;
    }

    pub fn close_find(&mut self) {
        self.find = None;
        if self.tab.focus == Focus::Find {
            self.tab.focus = Focus::Page;
        }
    }

    /// The row in which the user writes what to find.
    pub fn find_row(&mut self, ui: &mut Ui, area: &mut Rect) {
        let Some(find) = &mut self.find else { return };
        let row = area.cut_bottom(42);
        ui.canvas.fill(row, ui.theme.sidebar);
        ui.canvas.fill(Rect::new(row.x, row.y, row.w, 1), ui.theme.border);
        let field = Rect::new(row.x + 8, row.y + 6, (row.w - 250).clamp(60, 320), 30);
        let has_focus = self.tab.focus == Focus::Find;
        let (enter, back, close) = match ui.key() {
            Some(k) if has_focus => (k.code == key::ENTER, k.shift(), k.code == key::ESC),
            _ => (false, false, false),
        };
        if has_focus {
            ui.field(field, &mut find.field);
        } else {
            ui.draw_field(field, &find.field, false);
        }
        let text = match (find.found.len(), find.done.0.is_empty()) {
            (_, true) => String::new(),
            (0, _) => "Not found".into(),
            (n, _) => format!("{} of {n}", find.now + 1),
        };
        ui.canvas.label(Rect::new(field.right() + 10, row.y, 86, row.h), &text, Font::Ui, ui.theme.muted);
        let button = |i: i32| Rect::new(row.right() - 38 * (3 - i), row.y + 6, 30, 30);
        let some = !find.found.is_empty();
        let up = ui.button(button(0), "<", some) || enter && back;
        let down = ui.button(button(1), ">", some) || enter && !back;
        let end = ui.button(button(2), "x", true) || close;
        let is_new = find.field.text != find.done.0;
        if ui.pressed(field).is_some() {
            self.tab.focus = Focus::Find;
        }
        if end {
            self.close_find();
            ui.hold_event();
        } else if (up || down) && some && !is_new {
            let n = find.found.len();
            find.now = (find.now + if up { n - 1 } else { 1 }) % n;
            self.tab.reveal = true;
        }
    }

    /// Looks for the text again if it or the page has changed.
    fn update_find(&mut self) {
        let Some(find) = &mut self.find else { return };
        let wanted = (find.field.text.clone(), self.tab.view.version);
        if find.done == wanted {
            return;
        }
        let is_new = find.done.0 != wanted.0;
        let top = self.tab.scroll.1;
        let (words, page) = self.tab.view.words();
        find.found = words.find(&wanted.0);
        find.done = wanted;
        if is_new {
            // The first one from here on.
            let y = |r: &Range<usize>| words.pieces(r.clone()).first().map_or(0, |p| place_of(&page.items[p.0]).1);
            find.now = find.found.iter().position(|r| y(r) >= top).unwrap_or(0);
            self.tab.reveal = !find.found.is_empty();
        }
        find.now = find.now.min(find.found.len().saturating_sub(1));
    }

    // Selecting.

    /// A press of the mouse in the page, at this place of the page. Whether it selects
    /// something at once.
    pub fn begin_selection(&mut self, (x, y): (i32, i32), clicks: i32, extend: bool) -> bool {
        let old = self.tab.selected.take();
        let version = self.tab.view.version;
        let (words, page) = self.tab.view.words();
        let Some(at) = words.at(page, &self.letters, x, y) else { return false };
        let is_on = words.is_on(page, x, y);
        let (from, range) = match (clicks, old) {
            (_, Some(old)) if extend && old.version == version => {
                let range = old.from.start.min(at)..old.from.end.max(at);
                (old.from, range)
            }
            (2, _) if is_on => (words.word(at), words.word(at)),
            (3.., _) if is_on => (words.paragraph(at), words.paragraph(at)),
            _ => (at..at, at..at),
        };
        let text = words.text()[range.clone()].to_string();
        let selects = !range.is_empty();
        self.tab.selected = Some(Selection { range, from, text, version });
        selects
    }

    /// The mouse is now at this place of the page.
    pub fn extend_selection(&mut self, (x, y): (i32, i32)) {
        self.check_selection();
        let Some(mut s) = self.tab.selected.take() else { return };
        let (words, page) = self.tab.view.words();
        if let Some(at) = words.at(page, &self.letters, x, y) {
            s.range = s.from.start.min(at)..s.from.end.max(at);
            if let Some(text) = words.text().get(s.range.clone()) {
                s.text = text.into();
                self.tab.selected = Some(s);
            }
        }
    }

    pub fn select_all(&mut self) {
        let version = self.tab.view.version;
        let text = self.tab.view.words().0.text().to_string();
        self.tab.selected = Some(Selection { range: 0..text.len(), from: 0..text.len(), text, version });
    }

    /// `false` if nothing is selected.
    pub fn copy_selection(&mut self) -> bool {
        let Some(s) = self.tab.selected.as_ref().filter(|s| !s.range.is_empty()) else { return false };
        self.tab.status = if windows::copy(&s.text) { "Copied" } else { "This is too much to copy" }.into();
        true
    }

    /// If the page got a new shape, the same text stays selected, or nothing.
    fn check_selection(&mut self) {
        let version = self.tab.view.version;
        let Some(mut s) = self.tab.selected.take() else { return };
        let fits = s.version == version || self.tab.view.words().0.text().get(s.range.clone()) == Some(&s.text);
        s.version = version;
        self.tab.selected = Some(s).filter(|_| fits);
    }

    /// What is to be marked in the text of the page: for each item the parts and their color.
    pub fn marks(&mut self, view: Rect) -> BTreeMap<usize, Vec<(Range<usize>, u32)>> {
        // Only the outermost page is searched.
        let finds = self.around.is_empty();
        if finds {
            self.update_find();
        }
        self.check_selection();
        let mut marks: BTreeMap<usize, Vec<(Range<usize>, u32)>> = BTreeMap::new();
        if !(finds && self.find.is_some()) && self.tab.selected.is_none() {
            return marks;
        }
        let (words, page) = self.tab.view.words();
        let mut add = |range: &Range<usize>, color: u32| {
            for (item, part) in words.pieces(range.clone()) {
                marks.entry(item).or_default().push((part, color));
            }
        };
        if let Some(s) = &self.tab.selected {
            add(&s.range, SELECTED);
        }
        if let Some(find) = self.find.as_ref().filter(|_| finds) {
            for (i, range) in find.found.iter().enumerate() {
                add(range, if i == find.now { FOUND_NOW } else { FOUND });
            }
            if let Some(range) = find.found.get(find.now).filter(|_| core::mem::take(&mut self.tab.reveal)) {
                let first = words.pieces(range.clone()).first().map(|p| place_of(&page.items[p.0]));
                if let Some((x, y)) = first {
                    if y - 30 < self.tab.scroll.1 || y + 20 > self.tab.scroll.1 + view.h {
                        self.tab.scroll.1 = (y - view.h / 3).clamp(0, (page.height - view.h).max(0));
                    }
                    if x < self.tab.scroll.0 || x + 60 > self.tab.scroll.0 + view.w {
                        self.tab.scroll.0 = (x - view.w / 3).clamp(0, (page.width - view.w).max(0));
                    }
                }
            }
        }
        marks
    }

    // Downloads and files to be sent.

    /// A program of the tab that is worked on has found a file instead of a page.
    pub fn begin_download(&mut self, pid: u64, name: &str, length: Option<u64>) {
        self.tab.status.clear();
        self.downloads.retain(|d| !matches!(d.state, State::Done(_)));
        let running = self.downloads.iter().filter(|d| d.runs()).count();
        let download = match running < MAX_DOWNLOADS {
            true => Download::new(pid, name, length, self.downloads.iter().map(Download::left).sum()),
            false => Err("There are too many downloads at once".into()),
        };
        match download {
            Ok(d) => self.downloads.push(d),
            Err(why) => {
                let _ = kill(pid);
                self.tab.status = why;
            }
        }
        if self.tab.view.url.is_none() && self.tab.history[self.tab.at].address.is_empty() {
            // The tab was only opened for that.
            self.tab.how = How::To(self.tab.at);
            let status = core::mem::take(&mut self.tab.status);
            self.tab.from = None;
            self.show(self.start(), String::new());
            self.tab.status = status;
        }
    }

    /// Lets the user choose a file for a field of the page.
    pub fn choose_file(&mut self, node: usize) {
        // One that is busy may ask long after the click, when the user is about to choose a
        // file for another page.
        if !self.has_focus() {
            return;
        }
        // Only one can be meant: a page that asked before must not get this file.
        self.tabs.iter_mut().chain(self.around.iter_mut().map(|a| &mut a.0)).chain([&mut self.tab]).for_each(crate::Tab::forget_choosing);
        self.tab.choosing = Some(self.tab.view.keys[node]);
        // Else the page could go to sleep meanwhile.
        self.tab.unique = true;
        if windows::choose().is_err() {
            self.tab.status = "Files cannot be opened".into();
        }
    }

    /// The user has chosen it. For the tab that is worked on.
    pub fn put_file(&mut self, file: Chosen) {
        let Some(key) = self.tab.choosing.take() else { return };
        let name = file.name().to_string();
        self.tab.view.files.insert(key, Rc::new(file));
        if let Some(live) = &mut self.tab.live {
            // As in other browsers, which do not tell where it is.
            live.tell(tell::INPUT, format!("{key}\0C:\\fakepath\\{name}"));
        }
    }

    // Rows at the bottom.

    pub fn strips(&mut self, ui: &mut Ui, area: &mut Rect) {
        let narrow = area.w < NARROW;
        if self.tab.selected.as_ref().is_some_and(|s| narrow && !s.range.is_empty()) {
            match strip(ui, area, "Text is selected", &["Copy", "x"]) {
                Some(0) => drop(self.copy_selection()),
                Some(_) => self.tab.selected = None,
                None => {}
            }
        }
        // The latest ones; the others follow once these are gone.
        let first = self.downloads.len().saturating_sub(3);
        for i in (first..self.downloads.len()).rev() {
            let d = &self.downloads[i];
            let buttons = match d.state {
                State::Running => &["Cancel"][..],
                State::Done(_) => &["Show", "x"],
                State::Failed(_) => &["x"],
            };
            match strip(ui, area, &d.describe(), buttons) {
                Some(0) if d.runs() => {
                    self.downloads[i].stop();
                    self.downloads.remove(i);
                }
                Some(0) if matches!(d.state, State::Done(_)) => {
                    if windows::launch("files", &[DOWNLOADS]).is_err() {
                        self.tab.status = "Files cannot be opened".into();
                    }
                    self.downloads.remove(i);
                }
                Some(_) => drop(self.downloads.remove(i)),
                None => continue,
            }
            ui.hold_event();
            break;
        }
        self.password_strips(ui, area);
    }

    fn password_strips(&mut self, ui: &mut Ui, area: &mut Rect) {
        if let Some(o) = &self.offered {
            let site = o.origin.split_once("://").map_or("", |s| s.1);
            let who = if o.user.is_empty() { site.into() } else { format!("{} at {site}", o.user) };
            let ask = format!("{} the password of {who}?", if o.change { "Change" } else { "Save" });
            let answer = strip(ui, area, &ask, &["Never here", "Not now", if o.change { "Change" } else { "Save" }]);
            // The offer stays until there is an answer.
            if let Some((answer, o)) = answer.and_then(|a| Some((a, self.offered.take()?))) {
                let result = match answer {
                    0 => keep::change_passwords(|p| p.never(&o.origin)),
                    2 => keep::change_passwords(|p| p.save(&o.origin, &o.user, &o.secret)),
                    _ => Ok(()),
                };
                self.passwords = keep::passwords();
                if let Err(why) = result {
                    self.tab.status = why;
                }
                ui.hold_event();
            }
        }
        // Only after a click, and only on exactly the site for which it was saved.
        let Some((user, secret)) = self.login_fields() else { return };
        let Some(origin) = self.tab.view.url.as_ref().map(|u| u.origin()) else { return };
        let known: Vec<(String, String)> = self.passwords.of(&origin).take(3).map(|p| (p.user.clone(), p.secret.clone().unwrap_or_default())).collect();
        if known.is_empty() {
            return;
        }
        let names: Vec<&str> = known.iter().map(|k| if k.0.is_empty() { "Password" } else { &k.0 }).collect();
        if let Some(i) = strip(ui, area, "Log in with a saved password", &names) {
            if let Some(user) = user {
                self.fill_in(user, &known[i].0);
            }
            self.fill_in(secret, &known[i].1);
            self.tab.focus = Focus::Field(secret);
            ui.hold_event();
        }
    }

    /// The user wants to close the window while something is being saved.
    pub fn ask_to_close(&mut self, ui: &mut Ui) {
        if !self.downloads.iter().any(Download::runs) {
            self.asks_to_close = false;
            return;
        }
        match ui.ask("Close the Browser?", "A download is not finished yet.", &["Go on", "Close"], true) {
            Some(1) => {
                self.downloads.iter_mut().for_each(Download::stop);
                ui.quit = true;
                self.end_all();
            }
            Some(_) => self.asks_to_close = false,
            None => {}
        }
    }
}

fn place_of(item: &Item) -> (i32, i32) {
    match item {
        Item::Text { x, y, .. } => (*x, *y),
        _ => (0, 0),
    }
}
