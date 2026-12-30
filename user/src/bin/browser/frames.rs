//! Pages within a page (`<iframe>`). Each is like a tab without a history of its own, with its
//! own programs. While something is done for one, [`Browser::tab`] is that page, and those
//! around it are in [`Browser::around`]. What belongs to the whole tab then has to wait.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use new_os_hal::cookies;
use vayra_script::codes::tell;
use vayra_user::gfx::Rect;
use vayra_user::http::{Says, Url};
use vayra_user::ui::{Event, Ui};
use vayra_user::*;
use vayra_web::policy::{Kind, Policy};
use vayra_web::Document;

use crate::media::Media;
use crate::page::View;
use crate::{Browser, Focus, How, Tab, LEAST_FREE};

/// Of one page, and of all tabs together: each may need two programs.
const MAX_FRAMES: usize = 8;
const MAX_FRAMES_ALL: usize = 16;
/// Pages around a page.
const MAX_DEPTH: usize = 3;
/// Bytes of a message from page to page.
const MAX_POST: usize = 4 << 20;
/// Stands for a page that must not act for its site. No server can have this name (RFC 2606),
/// and as it is kept in the history, loading a page again changes nothing.
pub const NOBODY: &str = "nobody.invalid";
/// Of a page that is not shown, but may still do something.
const HIDDEN: (i32, i32) = (300, 150);

/// What a page within another may do (`sandbox`).
#[derive(Clone, Copy, PartialEq)]
pub struct Rules {
    pub scripts: bool,
    /// It counts as a page of its own site; else as one of a site that nobody knows.
    pub own: bool,
    pub forms: bool,
    pub popups: bool,
    /// Lead the whole tab to another page.
    pub top: bool,
}

pub const ALL: Rules = Rules { scripts: true, own: true, forms: true, popups: true, top: true };

impl Rules {
    fn of(doc: &Document, n: usize, around: Rules) -> Self {
        let Some(said) = doc.attr(n, "sandbox") else { return around };
        let has = |word: &str| said.split_ascii_whitespace().any(|w| w.eq_ignore_ascii_case(word));
        Self {
            // Without `allow-same-origin` it would have to be a stranger to its own site, which
            // is not possible here.
            scripts: around.scripts && has("allow-scripts") && has("allow-same-origin"),
            own: around.own && has("allow-same-origin"),
            forms: around.forms && has("allow-forms"),
            // A tab of its own knows nothing of these rules.
            popups: around.popups && has("allow-popups") && has("allow-popups-to-escape-sandbox"),
            top: around.top && (has("allow-top-navigation") || has("allow-top-navigation-by-user-activation")),
        }
    }
}

pub struct Frame {
    /// The number of its element.
    pub key: u32,
    /// What that says is to be in it.
    source: String,
    rules: Rules,
    /// Taken out while something is done for it.
    tab: Option<Box<Tab>>,
    /// Where it was drawn in the window.
    pub area: Rect,
    /// It has got its place since the page around it was drawn.
    is_arranged: bool,
}

impl Frame {
    /// See [`Tab::forget_scripts`].
    pub fn forget_scripts(&mut self) -> bool {
        self.tab.as_deref_mut().is_some_and(Tab::forget_scripts)
    }

    pub fn end(self) {
        if let Some(tab) = self.tab {
            tab.end();
        }
    }
}

/// What a page within another wants from the whole tab.
pub enum Wish {
    /// A tab of its own for an address, and whether it is shown.
    Tab(Option<Url>, String, bool),
    /// The whole tab is to show this.
    Open(Option<Url>, String),
}

/// Whether a server may know who the user is: not if a page of another site is around, or one
/// that must not act for its site.
pub fn knows(around: &[(Tab, usize)], url: &Url) -> bool {
    around.iter().all(|(t, i)| t.frames[*i].rules.own && t.view.url.as_ref().is_some_and(|u| cookies::site(&u.host) == cookies::site(&url.host)))
}

impl Tab {
    pub fn inner(&self) -> impl Iterator<Item = &Tab> {
        self.frames.iter().filter_map(|f| f.tab.as_deref())
    }

    /// Downloads that are on their way.
    pub fn loads(&self) -> usize {
        self.loading.len() + self.inner().map(Tab::loads).sum::<usize>()
    }

    pub fn waits(&self) -> bool {
        !self.waiting.is_empty() || self.inner().any(Tab::waits)
    }

    fn count(&self) -> usize {
        self.frames.len() + self.inner().map(Tab::count).sum::<usize>()
    }

    /// Which way leads to the page that is meant: this one, or one within it.
    pub fn path_to(&self, is_it: &dyn Fn(&Tab) -> bool) -> Option<Vec<usize>> {
        if is_it(self) {
            return Some(Vec::new());
        }
        self.frames.iter().enumerate().find_map(|(i, f)| Some([&[i], &f.tab.as_ref()?.path_to(is_it)?[..]].concat()))
    }

    pub fn forget_choosing(&mut self) {
        self.choosing = None;
        self.frames.iter_mut().filter_map(|f| f.tab.as_deref_mut()).for_each(Tab::forget_choosing);
    }

    fn end(self) {
        self.loading.iter().for_each(|(pid, _)| drop(kill(*pid)));
        self.media.into_iter().for_each(Media::end);
        if let Some(live) = self.live {
            live.end();
        }
        self.frames.into_iter().for_each(Frame::end);
    }
}

impl Browser {
    pub fn is_framed(&self) -> bool {
        !self.around.is_empty()
    }

    pub fn knows(&self, url: &Url) -> bool {
        knows(&self.around, url)
    }

    pub fn rules(&self) -> Rules {
        self.around.last().map_or(ALL, |(t, i)| t.frames[*i].rules)
    }

    /// Does something for a page within this one.
    pub fn within<R>(&mut self, i: usize, f: impl FnOnce(&mut Self) -> R) -> Option<R> {
        let inner = self.tab.frames.get_mut(i)?.tab.take()?;
        let outer = core::mem::replace(&mut self.tab, *inner);
        self.around.push((outer, i));
        let result = f(self);
        let (outer, i) = self.around.pop()?;
        let inner = core::mem::replace(&mut self.tab, outer);
        self.tab.frames[i].tab = Some(Box::new(inner));
        Some(result)
    }

    /// The same for the page to which `path` leads.
    pub fn at(&mut self, path: &[usize], f: &mut dyn FnMut(&mut Self)) {
        match path {
            [] => f(self),
            [first, rest @ ..] => drop(self.within(*first, |b| b.at(rest, f))),
        }
    }

    /// The same for the page that gets what is typed.
    pub fn where_keys_go(&mut self, f: &mut dyn FnMut(&mut Self) -> bool) -> bool {
        match self.tab.focus {
            Focus::Frame(key) => self.frame(key).and_then(|i| self.within(i, |b| b.where_keys_go(f))).unwrap_or(false),
            _ => f(self),
        }
    }

    /// Whether the user worked on this page last, and not on one around or within it.
    pub fn has_focus(&self) -> bool {
        let is_here = matches!(self.tab.focus, Focus::Page | Focus::Field(_));
        is_here && self.now == self.shown && self.around.iter().all(|(t, i)| t.focus == Focus::Frame(t.frames[*i].key))
    }

    /// Who leads elsewhere, if a page does: one that must not act for its site is nobody.
    fn leader(&self, from: Option<Url>) -> Option<Url> {
        if self.rules().own { from } else { Url::parse(&format!("https://{NOBODY}/")) }
    }

    fn frame(&self, key: u32) -> Option<usize> {
        self.tab.frames.iter().position(|f| f.key == key)
    }

    pub fn load_everywhere(&mut self) {
        self.load_more();
        for i in 0..self.tab.frames.len() {
            self.within(i, Self::load_everywhere);
        }
    }

    /// The size of the page.
    pub fn room(&self, ui: &Ui) -> (i32, i32) {
        match self.around.last() {
            Some((t, i)) => t.frames[*i].size(),
            None => (ui.area.w, ui.area.h - self.top()),
        }
    }

    /// Whether the page here may be this one. `moved`: a server sends it there.
    pub fn may_go_to(&self, url: &Url, moved: bool) -> Result<(), &'static str> {
        let Some((outer, _)) = self.around.last() else { return Ok(()) };
        if !outer.view.policy.allows(Kind::Frame, &url.to_string(), "", moved) {
            return Err("The page around it does not allow this one");
        }
        let around = || self.around.iter().filter_map(|a| a.0.view.url.as_ref());
        if !url.secure && around().any(|u| u.secure) {
            return Err("Not shown: others could read and change it on the way");
        }
        if around().any(|u| u == url) {
            return Err("This page is already around it");
        }
        Ok(())
    }

    /// Whether a page may be shown within those around it, as its server says.
    pub fn may_be_within(&self, url: &Url, says: &Says) -> Result<(), &'static str> {
        let policy = Policy::new(&says.policy, &url.to_string());
        let mut around = self.around.iter().map(|a| a.0.view.url.as_ref());
        let fine = if policy.speaks_of(Kind::Around) {
            around.all(|u| u.is_some_and(|u| policy.allows(Kind::Around, &format!("{}/", u.origin()), "", false)))
        } else {
            let says = |word: &str| says.frames.split(',').any(|w| w.trim().eq_ignore_ascii_case(word));
            !self.is_framed() || !says("deny") && (!says("sameorigin") || around.all(|u| u.is_some_and(|u| u.origin() == url.origin())))
        };
        if fine { Ok(()) } else { Err("This site does not want to be shown within another one") }
    }

    /// Opens a tab of its own. `show`: the user wants to see it at once.
    pub fn open_apart(&mut self, from: Option<Url>, address: &str, show: bool) {
        if !self.rules().popups {
            return;
        }
        if self.is_framed() {
            let from = self.leader(from);
            return self.wishes.push(Wish::Tab(from, address.into(), show));
        }
        let new = self.new_tab(Some((from, address)));
        if show {
            self.wanted = new;
        }
    }

    /// Shows another page in the whole tab.
    pub fn open_around(&mut self, from: Option<Url>, address: &str) {
        if self.rules().top {
            let from = self.leader(from);
            self.wishes.push(Wish::Open(from, address.into()));
        }
    }

    pub fn grant_wishes(&mut self) {
        for wish in core::mem::take(&mut self.wishes) {
            match wish {
                Wish::Tab(from, address, show) => self.open_apart(from, &address, show),
                // `None` would be the user.
                Wish::Open(Some(from), address) => self.open_for(Some(from), &address, None, How::New),
                Wish::Open(None, _) => {}
            }
        }
    }

    /// The pages within this one are those that it names now.
    pub fn look_after_frames(&mut self, ui: &mut Ui) {
        let doc = &self.tab.view.doc;
        let is_shown = |n: &usize| doc.tag(*n) == "iframe" && doc.is_inside(*n, "template").is_none() && !(self.tab.view.live && doc.is_inside(*n, "noscript").is_some());
        let elements: Vec<usize> = (0..doc.nodes.len()).filter(is_shown).take(MAX_FRAMES).collect();
        if elements.is_empty() && self.tab.frames.is_empty() {
            return;
        }
        let around = self.rules();
        let all: Vec<_> = elements.iter().map(|n| (self.tab.view.keys[*n], source(doc, *n), Rules::of(doc, *n, around))).collect();
        while let Some(i) = self.tab.frames.iter().position(|f| !all.iter().any(|a| a.0 == f.key)) {
            self.tab.frames.remove(i).end();
        }
        for (key, source, rules) in all {
            let i = match self.frame(key) {
                Some(i) if self.tab.frames[i].source == source => continue,
                Some(i) => {
                    (self.tab.frames[i].source, self.tab.frames[i].rules) = (source, rules);
                    i
                }
                None => {
                    let count: usize = self.tabs.iter().chain(self.around.iter().map(|a| &a.0)).chain([&self.tab]).map(Tab::count).sum();
                    if self.around.len() >= MAX_DEPTH || count >= MAX_FRAMES_ALL || free_memory() < LEAST_FREE {
                        continue;
                    }
                    let tab = Some(Box::new(Tab { focus: Focus::Page, ..Tab::empty() }));
                    self.tab.frames.push(Frame { key, source, rules, tab, area: Rect::default(), is_arranged: false });
                    self.tab.frames.len() - 1
                }
            };
            self.fill_frame(i, ui);
        }
        // Scripts wait for this.
        for i in 0..self.tab.frames.len() {
            let Some(inner) = &mut self.tab.frames[i].tab else { continue };
            if inner.fresh && !inner.is_busy() && inner.styles_until.is_none() {
                inner.fresh = false;
                if let Some(live) = &mut self.tab.live {
                    live.tell(tell::POSTED, format!("load\0{}", self.tab.frames[i].key));
                }
            }
        }
    }

    /// Loads what an element says is to be in it.
    fn fill_frame(&mut self, i: usize, ui: &mut Ui) {
        let source = self.tab.frames[i].source.clone();
        let (from, said) = (self.tab.view.url.clone(), self.tab.view.said.clone());
        if let Some(text) = source.strip_prefix(TEXT) {
            // It counts as a part of this page, with all that this one may do.
            self.within(i, |b| {
                b.stop();
                (b.tab.how, b.tab.from) = (How::To(0), from.clone());
                b.show_page(View::new(from, text.as_bytes(), "text/html; charset=utf-8"), "about:srcdoc".into(), String::new(), &said, false, ui);
                b.load_more();
            });
            return;
        }
        let part = source.split_once('#').map_or(String::new(), |(_, p)| format!("#{p}"));
        let is_web = !source.is_empty() && !["about:", "javascript:", "data:", "blob:"].iter().any(|s| source.get(..s.len()).is_some_and(|t| t.eq_ignore_ascii_case(s)));
        let address = if is_web { self.tab.view.resolve_part(&source).map(|u| format!("{u}{part}")) } else { None };
        self.within(i, |b| b.open_for(from, &address.unwrap_or_default(), None, How::To(0)));
    }

    /// Whether the wheel of the mouse moves the page in this element.
    pub fn frame_scrolls(&self, key: u32) -> bool {
        let inner = self.frame(key).and_then(|i| Some((&self.tab.frames[i], self.tab.frames[i].tab.as_ref()?)));
        inner.is_some_and(|(f, t)| t.view.page.height > f.size().1 || t.pointed.is_some())
    }

    pub fn draw_frame(&mut self, ui: &mut Ui, node: usize, r: Rect) {
        let seen = ui.canvas.clip().intersect(r);
        let Some(i) = self.tab.view.keys.get(node).and_then(|k| self.frame(*k)) else { return };
        let key = self.tab.frames[i].key;
        let has_focus = self.tab.focus == Focus::Frame(key);
        self.tab.frames[i].area = r;
        if seen.is_empty() {
            return; // See [`Self::arrange_frames`].
        }
        self.tab.frames[i].is_arranged = true;
        let is_its = match ui.event {
            Event::Down { x, y, .. } => has_focus && seen.contains(x, y),
            Event::Wheel(_) => self.tab.pointed == Some(key) && self.frame_scrolls(key),
            Event::Drag { .. } | Event::Up | Event::Key(_) => has_focus,
            _ => true,
        };
        let held = (!is_its).then(|| ui.hold_event());
        let clip = ui.canvas.set_clip(seen);
        self.within(i, |b| {
            if !has_focus && b.tab.focus != Focus::Page {
                b.tab.focus = Focus::Page;
            }
            b.frame_page(ui, r);
        });
        ui.canvas.set_clip(clip);
        if let Some(event) = held {
            ui.event = event;
        }
    }

    /// Pages that nobody sees get their places too: the scripts in them wait for that.
    pub fn arrange_frames(&mut self, ui: &mut Ui) {
        for i in 0..self.tab.frames.len() {
            if core::mem::take(&mut self.tab.frames[i].is_arranged) {
                continue;
            }
            let size = self.tab.frames[i].size();
            self.within(i, |b| {
                if b.arrange_page(ui, size) {
                    b.look_after_frames(ui);
                    b.tell_boxes(size);
                    b.arrange_frames(ui);
                }
            });
        }
    }

    /// A page says something to another: only to its neighbours, and only if they are who it
    /// means.
    pub fn post(&mut self, to: &str, target: &str, data: &str) {
        let Some(origin) = self.tab.live.as_ref().map(|l| l.url.origin()).filter(|_| data.len() <= MAX_POST) else { return };
        let depth = self.around.len();
        let (receiver, from) = match to {
            "parent" | "top" if depth > 0 => {
                let at = if to == "top" { 0 } else { depth - 1 };
                let (outer, i) = &mut self.around[at];
                // Others further within are no neighbours that one could answer.
                let from = if at + 1 == depth { outer.frames[*i].key.to_string() } else { String::new() };
                (Some(outer), from)
            }
            _ => {
                let i = to.parse().ok().and_then(|k| self.frame(k));
                (i.and_then(|i| self.tab.frames[i].tab.as_deref_mut()), "parent".into())
            }
        };
        let Some(live) = receiver.and_then(|r| r.live.as_mut()) else { return };
        if (target == "*" || live.url.origin() == target) && free_memory() > LEAST_FREE + 2 * data.len() as u64 {
            live.post(format!("message\0{from}\0{origin}\0{data}"));
        }
    }
}

impl Frame {
    fn size(&self) -> (i32, i32) {
        if self.area.is_empty() { HIDDEN } else { (self.area.w, self.area.h) }
    }
}

/// Before the text of a page that is in the element itself.
const TEXT: &str = "\0";

/// What an element says is to be in it: an address, or [`TEXT`] and a page.
fn source(doc: &Document, n: usize) -> String {
    match doc.attr(n, "srcdoc") {
        Some(text) => format!("{TEXT}{text}"),
        None => doc.attr(n, "src").unwrap_or("").trim().replace('\0', ""),
    }
}
