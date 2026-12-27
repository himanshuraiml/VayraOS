//! Browser: shows pages from the web. No scripts and no cookies: a page can show things and
//! lead to others, nothing else.
#![no_std]
#![no_main]

extern crate alloc;

mod letters;
mod page;

use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use letters::Letters;
use page::{escape, Need, Picture, View};
use vayra_user::gfx::theme::THEMES;
use vayra_user::gfx::{Canvas, Font, Rect, WHITE};
use vayra_user::http::Url;
use vayra_user::load::{self, Loaded};
use vayra_user::ui::{self, key, App, Event, Field, Key, Ui};
use vayra_user::windows::{ALT, SHIFT};
use vayra_user::*;
use vayra_web::Item;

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
<p><small>This Browser runs no scripts and keeps no cookies. Pages that need them, for example to log in, do not work yet.</small></p>";

const SEARCH: &str = "https://html.duckduckgo.com/html/?q=";

#[derive(Clone, Copy, PartialEq)]
enum Focus {
    Page,
    Address,
    Field(usize),
}

enum Job {
    /// With the part of the address after `#`.
    Page(String),
    Part(Need),
}

/// How the history changes when a page arrives.
#[derive(Clone, Copy, PartialEq)]
enum How {
    New,
    /// Goes to this entry.
    To(usize),
}

struct Visit {
    address: String,
    scroll: i32,
}

struct Browser {
    letters: Letters,
    view: View,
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
    waiting: VecDeque<(Url, Job)>,
    loading: Vec<(u64, Job)>,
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
    reports: Cap,
}

fn main(_: u64) -> u32 {
    let Ok(reports) = endpoint() else { return 1 };
    let Some(letters) = Letters::new().filter(|_| watch_children(reports).is_ok()) else { return 1 };
    let mut app = Browser {
        letters,
        view: View::new(None, START.as_bytes(), "text/html"),
        address: Field::new(""),
        pending: String::new(),
        focus: Focus::Address,
        history: Vec::from([Visit { address: String::new(), scroll: 0 }]),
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
        reports,
    };
    // From another device: how far down, then the address.
    let state = env::take_state().and_then(|s| String::from_utf8(s).ok());
    if let Some((scroll, address)) = state.as_deref().and_then(|s| s.split_once(' ')) {
        app.open(address, How::New);
        app.resume = scroll.parse().unwrap_or(0);
    } else if let Some(address) = env::args().get(1) {
        app.enter(address);
    }
    ui::run("browser", (900, 560), Some(reports), &mut app)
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

    /// Opens an address. The old page stays until the new one is there.
    fn open(&mut self, address: &str, how: How) {
        self.stop();
        self.how = how;
        self.focus = Focus::Page;
        self.target = None;
        if address.is_empty() {
            return self.show(View::new(None, START.as_bytes(), "text/html"), String::new());
        }
        self.address = Field::new(&self.history[self.at].address);
        self.pending = address.into();
        let (plain, part) = address.split_once('#').unwrap_or((address, ""));
        let Some(url) = Url::parse(&vayra_web::encode_address(plain)) else {
            return self.fail(None, address, "this is not an address that can be opened");
        };
        self.status = format!("Loading {} ...", url.host);
        self.waiting.push_back((url, Job::Page(part.into())));
        self.load_more();
    }

    fn load_more(&mut self) {
        while self.loading.len() < MAX_LOADING {
            let Some((url, job)) = self.waiting.pop_front() else { break };
            let size = match &job {
                Job::Part(Need::Picture(_, size)) => *size,
                _ => (0, 0),
            };
            match load::start(&url.to_string(), size, self.reports) {
                Ok(pid) => self.loading.push((pid, job)),
                Err(_) if self.loading.is_empty() => {
                    self.status = "Not enough memory to load this".into();
                    self.waiting.clear();
                }
                Err(_) => {
                    // Once one of the others has ended.
                    self.waiting.push_front((url, job));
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
        self.scroll = (0, core::mem::take(&mut self.resume));
        match self.how {
            How::To(at) if at < self.history.len() => {
                self.at = at;
                self.scroll.1 = self.history[at].scroll;
                self.history[at].address = address.clone();
            }
            _ => {
                self.history.truncate(self.at + 1);
                self.history.push(Visit { address: address.clone(), scroll: 0 });
                if self.history.len() > MAX_HISTORY {
                    self.history.remove(0);
                }
                self.at = self.history.len() - 1;
            }
        }
        self.address = Field::new(&address);
        self.view = view;
        self.held = None;
        self.focus = if address.is_empty() { Focus::Address } else { Focus::Page };
        if !self.status.starts_with("Loading") {
            self.status.clear();
        }
    }

    fn arrived(&mut self, job: Job, what: Option<Loaded>, ui: &mut Ui) {
        match (job, what) {
            (Job::Page(part), Some(Loaded::Content(data, kind, address))) => {
                let Some(url) = Url::parse(&address) else { return };
                let shown = if part.is_empty() { address } else { format!("{address}#{part}") };
                let start = &data[..data.len().min(1000)];
                if start.contains(&0) {
                    let kind = if kind.is_empty() { "unknown" } else { &kind };
                    let why = format!("The Browser cannot show this kind of file ({kind}). In the Terminal, \"get\" with this address downloads it.");
                    return self.fail(None, &shown, &why);
                }
                let mut view = View::new(Some(url), &data, &kind);
                if let Some(next) = refresh(&view) {
                    // The page only leads to another one.
                    return self.open(&next, self.how);
                }
                if !part.is_empty() && self.how == How::New {
                    self.target = Some(part);
                }
                let sheets = view.wanted_sheets();
                self.sheets = sheets.len();
                self.styles_until = Some(time_ms() + if sheets.is_empty() { 0 } else { SHEETS_MS });
                ui.wake_in(SHEETS_MS);
                self.waiting.extend(sheets.into_iter().map(|(url, need)| (url, Job::Part(need))));
                self.show(view, shown);
            }
            (Job::Page(_), Some(Loaded::Picture(pixels, (w, h), natural))) => {
                let address = self.pending.clone();
                let url = Url::parse(&address);
                self.show(View::of_picture(url, Picture { pixels, w, h }, natural), address);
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
                if let Some(Loaded::Content(data, kind, _)) = what {
                    self.view.add_sheet(i, &data, &kind);
                }
            }
            (Job::Part(Need::Picture(nodes, _)), Some(Loaded::Picture(pixels, (w, h), natural))) => {
                self.view.add_picture(&nodes, Picture { pixels, w, h }, natural);
            }
            _ => {}
        }
    }

    // Moving around.

    fn go(&mut self, to: usize) {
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
                return self.view.changed();
            }
            return match self.view.doc.tag(node) {
                "input" | "button" => self.submit(node),
                _ => {}
            };
        }
        let address = doc.attr(node, "href").unwrap_or("").trim().to_string();
        if let Some(part) = address.strip_prefix('#') {
            self.target = Some(part.into());
            return;
        }
        match self.view.resolve(&address) {
            Some(url) => {
                let part = address.split_once('#').map_or(String::new(), |(_, p)| format!("#{p}"));
                self.open(&format!("{url}{part}"), How::New);
            }
            None if address.starts_with("javascript:") => self.status = "This link needs scripts, which do not work yet".into(),
            None => self.status = format!("This link leads out of the web: {}", address.chars().take(60).collect::<String>()),
        }
    }

    fn submit(&mut self, node: usize) {
        let fields = &self.view.fields;
        let result = self.view.doc.submit(node, &|n| fields.get(&n).map(|f| f.text.clone()));
        match result.map(|address| self.view.resolve(&address)) {
            Ok(Some(url)) => self.open(&url.to_string(), How::New),
            Ok(None) => self.status = "This form leads nowhere".into(),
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
                let Some(node) = self.view.page.link_at(x, y) else { return };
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
                Item::Link { .. } | Item::Anchor { .. } => {}
            }
        }
        // Fields look the same on every page: light, as most pages are.
        let theme = core::mem::replace(&mut ui.theme, &THEMES[1]);
        let mut enter = None;
        for (node, r) in fields {
            let active = self.focus == Focus::Field(node);
            if r.intersect(seen).is_empty() && !active {
                continue;
            }
            if self.is_text_field(node) {
                let hint = self.view.doc.attr(node, "placeholder").map(String::from);
                let field = self.entered(node);
                if active {
                    if ui.field(r, field) {
                        enter = Some(node);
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
        if let Some(node) = enter {
            self.submit(node);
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
            let pictures = self.view.wanted_pictures();
            self.waiting.extend(pictures.into_iter().map(|(url, need)| (url, Job::Part(need))));
            self.load_more();
        }
        self.view.arrange(&self.letters, (view.w, view.h));
        self.mouse(ui, view);
        match (self.focus, ui.key()) {
            (Focus::Page, Some(k)) => self.page_key(k, view),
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

/// Where `<meta http-equiv="refresh">` leads, if at once and not to the page itself.
fn refresh(view: &View) -> Option<String> {
    let doc = &view.doc;
    let is_refresh = |n: &usize| doc.tag(*n) == "meta" && doc.attr(*n, "http-equiv").is_some_and(|h| h.eq_ignore_ascii_case("refresh"));
    let content = doc.attr((0..doc.nodes.len()).find(is_refresh)?, "content")?;
    let (wait, rest) = content.split_once([';', ','])?;
    let rest = rest.trim();
    let address = if rest.get(..4)?.eq_ignore_ascii_case("url=") { &rest[4..] } else { rest };
    let url = view.resolve(address.trim_matches(['"', '\'', ' ']))?;
    let inside = doc.find("noscript").is_some_and(|n| doc.text(n).contains("refresh"));
    (wait.trim().parse::<f32>().ok()? < 5.0 && Some(&url) != view.url.as_ref() && !inside).then(|| url.to_string())
}

impl App for Browser {
    fn message(&mut self, ui: &mut Ui, data: &[u8], cap: Option<Cap>, sender: u64) {
        let ended = ended_child(sender, data).map(|(pid, _)| pid);
        // Others, such as those that were stopped, do not count any more.
        let from = self.loading.iter().position(|l| l.0 == ended.unwrap_or(sender));
        if let Some(i) = from {
            let what = if ended.is_some() { None } else { load::read(data, cap) };
            let (_, job) = self.loading.remove(i);
            self.arrived(job, what, ui);
            self.load_more();
        }
        if let Some(cap) = cap {
            let _ = cap.close();
        }
    }

    fn state(&self) -> Option<Vec<u8>> {
        let address = &self.history[self.at].address;
        (!address.is_empty()).then(|| format!("{} {address}", self.scroll.1).into_bytes())
    }

    fn close(&mut self, _: &mut Ui) -> bool {
        self.stop();
        true
    }

    fn frame(&mut self, ui: &mut Ui) {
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
