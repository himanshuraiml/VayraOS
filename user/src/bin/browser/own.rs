//! The pages that the Browser makes itself, drawn with the shared toolkit so they follow
//! every theme, plus bookmarks, history, passwords, finding, selecting, downloads and
//! sending files.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::ops::Range;

use new_os_hal::saved::{Offer, Password};
use vayra_script::codes::tell;
use vayra_user::files::Chosen;
use vayra_user::form::grounds;
use vayra_user::gfx::{mix, Font, Rect, WHITE};
use vayra_user::ui::{key, Event, Field, Ui};
use vayra_user::windows::{self, DOWNLOADS};
use vayra_user::*;
use vayra_web::Item;

use crate::downloads::{Download, State};
use crate::keep::{self, Doing};
use crate::{cookie_file, own_file, Browser, Focus, How, NEXT_TAB, NO_SCRIPTS, STORE};

/// Begins the addresses that only the Browser itself can open.
pub const OWN: &str = "vayra:";
pub const BOOKMARKS: &str = "vayra:bookmarks";
pub const HISTORY: &str = "vayra:history";
pub const PASSWORDS: &str = "vayra:passwords";
pub const DOWNLOADS_PAGE: &str = "vayra:downloads";

/// Rows of the history that are shown.
const MAX_ROWS: usize = 300;
/// Maximum tiles on the start page (bookmarks plus suggestions).
const MAX_FAVOURITES: usize = 10;
const MAX_RECENT: usize = 5;
const MAX_DOWNLOADS: usize = 4;
/// So long after a change the tabs are saved.
const SESSION_MS: u64 = 1500;
/// Narrower windows are used like a phone: dragging moves the page.
pub const NARROW: i32 = 560;
/// Widest centred column on own pages.
const MAX_W: i32 = 640;
/// Wheel step on own pages.
const WHEEL: i32 = 48;

const SELECTED: u32 = 0xB4_D5FE;
const FOUND: u32 = 0xFF_E58A;
const FOUND_NOW: u32 = 0xFF_A733;

/// Suggestions shown on the start page alongside bookmarks.
const SUGGESTIONS: [(&str, &str); 4] = [
    ("Wikipedia", "https://en.wikipedia.org/"),
    ("Search", "https://html.duckduckgo.com/html/"),
    ("Hacker News", "https://news.ycombinator.com/"),
    ("Free books", "https://www.gutenberg.org/"),
];

/// Calm, readable tile gradients paired with white monogram letters.
const TILE_COLORS: [(u32, u32); 8] = [
    (0x3B_82F6, 0x25_63EB),
    (0x63_66F1, 0x4F_46E5),
    (0x14_B8A6, 0x0D_9488),
    (0x10_B981, 0x05_9669),
    (0xEA_580C, 0xC2_410C),
    (0xE1_1D48, 0xBE_123C),
    (0x8B_5CF6, 0x7C_3AED),
    (0x64_748B, 0x47_5569),
];

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum OwnKind {
    Start,
    Bookmarks,
    History,
    Passwords,
    Downloads,
    Error,
}

/// Details of a page that could not be opened.
pub struct PageError {
    pub address: String,
    pub why: String,
    /// Optional `http://` link when an `https://` request on port 443 failed.
    pub plain_fallback: Option<String>,
}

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
    /// Focus the search input on the next pass (handles fast key batches after Ctrl+F).
    needs_focus: bool,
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

pub fn kind_of(address: &str) -> Option<OwnKind> {
    match address {
        "" => Some(OwnKind::Start),
        BOOKMARKS => Some(OwnKind::Bookmarks),
        HISTORY => Some(OwnKind::History),
        PASSWORDS => Some(OwnKind::Passwords),
        DOWNLOADS_PAGE => Some(OwnKind::Downloads),
        _ => None,
    }
}

pub fn title_of_kind(kind: OwnKind) -> &'static str {
    match kind {
        OwnKind::Start => "Browser",
        OwnKind::Bookmarks => "Bookmarks",
        OwnKind::History => "History",
        OwnKind::Passwords => "Passwords",
        OwnKind::Downloads => "Downloads",
        OwnKind::Error => "Not opened",
    }
}

/// Strips control characters and bounds length for any string that came from the web.
pub fn clean_text(text: &str, max_chars: usize) -> String {
    let mut out = String::new();
    for c in text.chars().take(max_chars) {
        out.push(if c.is_control() { ' ' } else { c });
    }
    out.trim().to_string()
}

/// Short host name used for site badges and captions.
pub fn site_host(address: &str) -> &str {
    let rest = address
        .strip_prefix("https://")
        .or_else(|| address.strip_prefix("http://"))
        .unwrap_or(address);
    let host = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    host.strip_prefix("www.").unwrap_or(host)
}

fn site_color(host: &str) -> (u32, u32) {
    let hash = host.bytes().fold(0x811C_9DC5u32, |h, b| (h ^ b as u32).wrapping_mul(0x0100_0193));
    TILE_COLORS[hash as usize % TILE_COLORS.len()]
}

fn site_letter(name: &str, address: &str) -> String {
    let pick = |s: &str| s.chars().find(|c| c.is_alphanumeric());
    let ch = pick(name).or_else(|| pick(site_host(address))).unwrap_or('?');
    let mut out = String::new();
    for c in ch.to_uppercase() {
        out.push(c);
    }
    out
}

/// Draws a rounded coloured tile with the first letter of the site's name.
pub fn draw_site_tile(ui: &mut Ui, r: Rect, radius: i32, name: &str, address: &str, font: Font) {
    let host = site_host(address);
    let (top, bottom) = site_color(if host.is_empty() { name } else { host });
    ui.canvas.round_gradient(r, radius, top, bottom);
    let letter = site_letter(name, address);
    ui.canvas.centered(r, &letter, font, WHITE);
}

fn danger_color(ui: &Ui) -> u32 {
    if ui.theme.is_light() { 0xDC_2626 } else { 0xF8_7171 }
}

fn matches_query(query: &str, fields: &[&str]) -> bool {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return true;
    }
    q.split_whitespace().all(|word| fields.iter().any(|f| f.to_lowercase().contains(word)))
}

fn wrap_lines(text: &str, room: i32, font: Font) -> Vec<&str> {
    let mut out = Vec::new();
    let mut rest = text;
    while !rest.is_empty() {
        let mut end = font.fitting(rest, room.max(1));
        if end < rest.len() {
            end = rest[..end].rfind(' ').filter(|e| *e > 0).unwrap_or(end);
        }
        end = end.max(rest.chars().next().map_or(1, char::len_utf8));
        out.push(rest[..end].trim_end());
        rest = rest[end..].trim_start();
        if out.len() >= 6 {
            break;
        }
    }
    out
}

fn column(area: Rect) -> Rect {
    let side = ((area.w - MAX_W) / 2).max(if area.w < 420 { 14 } else { 24 });
    Rect::new(area.x + side, area.y, (area.w - 2 * side).max(0), area.h)
}

fn card_rect(ui: &mut Ui, r: Rect) {
    ui.canvas.round(r, 12, grounds(ui.theme).1);
}

/// Forgets a click outside `area`: rows that are scrolled away lie there unseen.
fn only_inside(ui: &mut Ui, area: Rect) {
    if matches!(ui.event, Event::Down { x, y, .. } if !area.contains(x, y)) {
        ui.hold_event();
    }
}

fn scroll_own(ui: &Ui, scroll: &mut i32, view_h: i32, total_h: i32) {
    let delta = match ui.event {
        Event::Wheel(steps) => steps.saturating_mul(WHEEL),
        Event::Key(k) if k.code == key::PAGE_DOWN => (view_h - WHEEL).max(WHEEL),
        Event::Key(k) if k.code == key::PAGE_UP => -((view_h - WHEEL).max(WHEEL)),
        Event::Key(k) if k.code == key::HOME => -(*scroll),
        Event::Key(k) if k.code == key::END => total_h,
        _ => 0,
    };
    let max_scroll = (total_h - view_h).max(0);
    *scroll = scroll.saturating_add(delta).clamp(0, max_scroll);
}

fn draw_progress_bar(ui: &mut Ui, r: Rect, percent: Option<i32>) {
    let t = ui.theme;
    let radius = r.h / 2;
    ui.canvas.round(r, radius, t.line);
    let w = match percent {
        Some(p) => (r.w.saturating_mul(p.clamp(0, 100)) / 100).max(r.h).min(r.w),
        None => (r.w / 3).max(r.h).min(r.w),
    };
    ui.canvas.round(Rect::new(r.x, r.y, w, r.h), radius, t.accent);
}

/// Fixed bottom row height on the start page so controls stay in one place.
const FOOTER_H: i32 = 36;

impl Browser {
    /// Which built-in Browser page is currently shown, if any.
    pub fn own_kind(&self) -> Option<OwnKind> {
        if !self.around.is_empty() || self.tab.view.url.is_some() {
            return None;
        }
        if self.tab.error.is_some() {
            return Some(OwnKind::Error);
        }
        kind_of(&self.tab.history[self.tab.at].address)
    }

    /// Whether the page that is shown was made by the Browser itself.
    pub fn is_own(&self) -> bool {
        self.own_kind().is_some()
    }

    /// Toggles whether pages may run scripts and saves the preference.
    pub fn toggle_scripts(&mut self) {
        self.scripts = !self.scripts;
        let file = own_file(NO_SCRIPTS);
        let result = if self.scripts { trees::remove(&file) } else { trees::save(&file, b"") };
        if let Err(e) = result {
            self.tab.status = e;
        }
    }

    /// Clears saved cookies and script storage.
    pub fn clear_cookies(&mut self) {
        // First, as open pages would write again what they had stored.
        let with_scripts = self.tab.forget_scripts();
        for i in 0..self.tabs.len() {
            if i != self.now && self.tabs[i].forget_scripts() {
                self.put_to_sleep(i); // Loaded again when somebody looks at it.
            }
        }
        self.jar = new_os_hal::cookies::Jar::default();
        let folder = own_file(STORE);
        let rest = if files::stat(&folder).is_ok() { trees::remove(&folder) } else { Ok(()) };
        if let Err(e) = trees::save(&cookie_file(), b"").and(rest) {
            self.tab.status = e;
        } else {
            self.tab.status = "Cookies cleared".into();
        }
        if with_scripts {
            self.reload();
        }
    }

    /// Draws the active built-in page (Start, Bookmarks, History, Passwords, Downloads, Error).
    pub fn draw_own_page(&mut self, ui: &mut Ui, area: Rect, kind: OwnKind) {
        if area.is_empty() {
            return;
        }
        ui.canvas.fill(area, grounds(ui.theme).0);
        only_inside(ui, area);
        match kind {
            OwnKind::Start => self.draw_start_page(ui, area),
            OwnKind::Bookmarks => self.draw_bookmarks_page(ui, area),
            OwnKind::History => self.draw_history_page(ui, area),
            OwnKind::Passwords => self.draw_passwords_page(ui, area),
            OwnKind::Downloads => self.draw_downloads_page(ui, area),
            OwnKind::Error => self.draw_error_page(ui, area),
        }
    }

    fn draw_start_page(&mut self, ui: &mut Ui, area: Rect) {
        let t = ui.theme;
        let col = column(area);
        let compact = area.w < 380 || area.h < 380;
        let sites: Vec<String> = self.jar.sites(unix_time()).into_iter().map(String::from).collect();
        let pin_footer = area.h >= 300;
        let sites_note_h = if sites.is_empty() { 0 } else { 20 };
        let body = if pin_footer {
            Rect::new(area.x, area.y, area.w, (area.h - FOOTER_H - sites_note_h - 16).max(0))
        } else {
            area
        };

        // Gather favourites: up to 6 newest bookmarks plus suggestions not already listed.
        let mut favs: Vec<(String, String)> = Vec::new();
        let mut seen: BTreeSet<String> = BTreeSet::new();
        for b in self.bookmarks.0.iter().rev().take(6) {
            if seen.insert(b.address.clone()) {
                let raw = if b.title.is_empty() { site_host(&b.address) } else { &b.title };
                favs.push((clean_text(raw, 40), b.address.clone()));
            }
        }
        for (name, addr) in SUGGESTIONS {
            if favs.len() < MAX_FAVOURITES && seen.insert(addr.into()) {
                favs.push((name.into(), addr.into()));
            }
        }

        // Gather up to MAX_RECENT unique recently visited web pages.
        let mut recent: Vec<(String, String)> = Vec::new();
        let mut recent_seen: BTreeSet<String> = BTreeSet::new();
        for v in self.visits.get_or_insert_with(keep::visits).iter().rev() {
            if v.address.starts_with(OWN) || v.address.is_empty() || !recent_seen.insert(v.address.clone()) {
                continue;
            }
            let raw = if v.title.is_empty() { site_host(&v.address) } else { &v.title };
            recent.push((clean_text(raw, 80), v.address.clone()));
            if recent.len() >= MAX_RECENT {
                break;
            }
        }

        let mark_s = if compact { 36 } else { 52 };
        let title_font = if compact { Font::Strong } else { Font::Title };
        let show_sub = area.h >= 220;
        let search_h = if compact { 36 } else { 44 };
        let tile_s = if compact { 40 } else { 52 };
        let cell_h = tile_s + 26;
        let cols = ((col.w + 12) / if compact { 82 } else { 104 }).clamp(2, 5) as usize;
        let fav_rows = favs.len().div_ceil(cols).max(1) as i32;
        let chip_items = [
            ("star", "Bookmarks", BOOKMARKS),
            ("clock", "History", HISTORY),
            ("lock", "Passwords", PASSWORDS),
            ("arrow-down", "Downloads", DOWNLOADS_PAGE),
        ];
        let chips_h = self.quick_chips_height(col.w, &chip_items);
        let recent_h = if recent.is_empty() { 0 } else { 28 + recent.len() as i32 * 40 + 16 };
        let inline_footer_h = if pin_footer { 0 } else { sites_note_h + FOOTER_H + 16 };

        let hero_h = mark_s
            + 8
            + title_font.height()
            + if show_sub { 4 + Font::Small.height() } else { 0 }
            + if compact { 12 } else { 20 }
            + search_h;
        let favs_h = 24 + fav_rows * (cell_h + 8);
        let total_h = 24 + hero_h + 24 + favs_h + 16 + chips_h + 12 + recent_h + inline_footer_h + 12;

        // Scrollable area.
        let held_event = match ui.event {
            Event::Down { x, y, .. } if !body.contains(x, y) => Some(ui.hold_event()),
            _ => None,
        };
        scroll_own(ui, &mut self.tab.own_scroll, body.h, total_h);
        let top_pad = if total_h < body.h { ((body.h - total_h) / 3).max(16) } else { 16 };

        let clip = ui.canvas.set_clip(body.intersect(ui.canvas.clip()));
        let mut y = body.y + top_pad - self.tab.own_scroll;

        // VayraOS mark and title.
        let mark_r = Rect::new(col.x + (col.w - mark_s) / 2, y, mark_s, mark_s);
        ui.canvas.mark(mark_r, t);
        y += mark_s + 8;
        ui.canvas.centered(Rect::new(col.x, y, col.w, title_font.height()), "Browser", title_font, t.text);
        y += title_font.height();
        if show_sub {
            y += 4;
            ui.canvas.centered(Rect::new(col.x, y, col.w, Font::Small.height()), "Search the web or enter an address.", Font::Small, t.muted);
            y += Font::Small.height();
        }
        y += if compact { 12 } else { 20 };

        // Large rounded search field.
        let search_w = col.w.min(540);
        let search_r = Rect::new(col.x + (col.w - search_w) / 2, y, search_w, search_h);
        let was_search_focused = self.tab.focus == Focus::StartSearch;
        if let Event::Down { x, y: my, .. } = ui.event {
            if search_r.contains(x, my) {
                self.tab.focus = Focus::StartSearch;
                ui.focus_search(Some(search_r));
            } else if was_search_focused {
                self.tab.focus = Focus::Page;
            }
        }
        let search_active = self.tab.focus == Focus::StartSearch;
        let pressed_enter = matches!(ui.key(), Some(k) if search_active && k.code == key::ENTER);
        let pressed_empty_esc = matches!(ui.key(), Some(k) if search_active && k.code == key::ESC && self.start_search.text.is_empty());
        if search_active && ui.search(search_r, &mut self.start_search, "Search or enter website") && pressed_enter {
            let query = core::mem::take(&mut self.start_search.text);
            self.start_search = Field::default();
            self.tab.focus = Focus::Page;
            self.enter(&query);
            ui.hold_event();
            ui.canvas.set_clip(clip);
            if let Some(h) = held_event {
                ui.event = h;
            }
            return;
        } else if !search_active {
            ui.search(search_r, &mut self.start_search, "Search or enter website");
            ui.canvas.outline(search_r, search_r.h / 2, t.border); // The ground may have its colour.
        }
        if pressed_empty_esc {
            self.tab.focus = Focus::Page;
        }
        if search_active && ui.key().is_some() {
            ui.hold_event();
        }
        y += search_h + 24;

        // Favourites grid with round coloured monogram tiles.
        ui.canvas.label(Rect::new(col.x + 4, y, col.w - 8, 20), "Favourites", Font::Small, t.muted);
        y += 24;
        let cell_w = col.w / cols as i32;
        let mut open_url: Option<String> = None;
        for (i, (name, addr)) in favs.iter().enumerate() {
            let cx = col.x + (i % cols) as i32 * cell_w;
            let cy = y + (i / cols) as i32 * (cell_h + 8);
            let cell = Rect::new(cx + 2, cy, (cell_w - 4).max(0), cell_h);
            if ui.is_over(cell) {
                ui.canvas.round(cell, 12, t.hover);
            }
            let tile = Rect::new(cell.x + (cell.w - tile_s) / 2, cell.y + 4, tile_s, tile_s);
            draw_site_tile(ui, tile, tile_s / 2, name, addr, if compact { Font::Strong } else { Font::Title });
            let label_r = Rect::new(cell.x + 4, tile.bottom() + 4, (cell.w - 8).max(0), 18);
            ui.canvas.centered(label_r, name, Font::Small, t.text);
            if ui.pressed(cell).is_some() {
                open_url = Some(addr.clone());
            }
        }
        y += fav_rows * (cell_h + 8) + 12;

        // Quick navigation pills for Browser pages.
        let mut x = col.x;
        let mut cy = y;
        let chip_h = 30;
        for (icon, label, target) in chip_items {
            let w = (Font::Small.width(label) + 40).min(col.w.max(40));
            if x + w > col.right() && x > col.x {
                x = col.x;
                cy += chip_h + 6;
            }
            let r = Rect::new(x, cy, w, chip_h);
            let over = ui.is_over(r);
            ui.canvas.round(r, chip_h / 2, if over { t.hover } else { grounds(t).1 });
            ui.canvas.symbol(Rect::new(r.x + 11, r.y + (chip_h - 14) / 2, 14, 14), icon, t.muted, t.muted);
            ui.canvas.label(Rect::new(r.x + 30, r.y, (r.w - 38).max(0), chip_h), label, Font::Small, t.text);
            if ui.pressed(r).is_some() {
                open_url = Some(target.into());
            }
            x += w + 8;
        }
        y = cy + chip_h + 16;

        // Recently visited card.
        if !recent.is_empty() {
            ui.canvas.label(Rect::new(col.x + 4, y, col.w - 8, 20), "Recently visited", Font::Small, t.muted);
            y += 24;
            let row_h = 40;
            let card = Rect::new(col.x, y, col.w, recent.len() as i32 * row_h);
            card_rect(ui, card);
            for (i, (title, addr)) in recent.iter().enumerate() {
                let row = Rect::new(card.x, card.y + i as i32 * row_h, card.w, row_h);
                if i > 0 {
                    ui.canvas.fill(Rect::new(row.x + 40, row.y, (row.w - 52).max(0), 1), t.line);
                }
                ui.row(row, false);
                let dot = Rect::new(row.x + 12, row.y + (row_h - 20) / 2, 20, 20);
                draw_site_tile(ui, dot, 10, title, addr, Font::Small);
                let host = site_host(addr);
                let host_w = if col.w >= 340 { Font::Small.width(host).min(col.w / 3) } else { 0 };
                let title_w = (row.w - 44 - host_w - if host_w > 0 { 16 } else { 8 }).max(0);
                ui.canvas.label(Rect::new(row.x + 40, row.y, title_w, row_h), title, Font::Ui, t.text);
                if host_w > 0 {
                    ui.canvas.label(Rect::new(row.right() - 12 - host_w, row.y, host_w, row_h), host, Font::Small, t.muted);
                }
                if ui.pressed(row).is_some() {
                    open_url = Some(addr.clone());
                }
            }
            y += card.h + 16;
        }

        if !pin_footer {
            self.draw_start_footer(ui, Rect::new(col.x, y + sites_note_h, col.w, FOOTER_H), &sites);
        }
        ui.canvas.set_clip(clip);
        ui.scrollbar(body.inset(3), self.tab.own_scroll as usize, body.h as usize, total_h as usize);

        if let Some(h) = held_event {
            ui.event = h;
        }
        if pin_footer {
            let footer_r = Rect::new(col.x, area.bottom() - FOOTER_H - 12, col.w, FOOTER_H);
            self.draw_start_footer(ui, footer_r, &sites);
        }
        if let Some(addr) = open_url {
            self.open(&addr, How::New);
        }
    }

    fn quick_chips_height(&self, room_w: i32, items: &[(&str, &str, &str)]) -> i32 {
        let mut x = 0;
        let mut rows = 1;
        for (_, label, _) in items {
            let w = (Font::Small.width(label) + 40).min(room_w.max(40));
            if x + w > room_w && x > 0 {
                x = 0;
                rows += 1;
            }
            x += w + 8;
        }
        rows * 36
    }

    /// Bottom row on the start page: scripts switch at the left, cookie reset at the right.
    fn draw_start_footer(&mut self, ui: &mut Ui, row: Rect, sites: &[String]) {
        let t = ui.theme;
        if !sites.is_empty() {
            let shown: Vec<String> = sites.iter().take(4).map(|s| clean_text(s, 40)).collect();
            let extra = if sites.len() > 4 { format!(" and {} more", sites.len() - 4) } else { String::new() };
            let note = format!("Sites that can know you again: {}{extra}", shown.join(", "));
            ui.canvas.label(Rect::new(row.x, row.y - 20, row.w, 18), &note, Font::Small, t.muted);
        }
        let row_h = row.h;
        // Scripts switch stays at a fixed position at the left edge of the column.
        let toggle_r = Rect::new(row.x, row.y + (row_h - 24) / 2, 42, 24);
        let state_text = if self.scripts { "Scripts on" } else { "Scripts off" };
        let label_w = Font::Small.width(state_text).min((row.w - 50).max(0));
        let label_r = Rect::new(toggle_r.right() + 8, row.y, label_w, row_h);
        let toggled = ui.toggle(toggle_r, self.scripts);
        let label_hit = ui.is_over(label_r);
        ui.canvas.label(label_r, state_text, Font::Small, if label_hit { t.text } else { t.muted });
        if toggled || ui.pressed(label_r).is_some() {
            self.toggle_scripts();
        }
        if !sites.is_empty() {
            let label = "Log out everywhere";
            let w = (Font::Small.width(label) + 24).min((row.w - 130).max(80));
            let btn = Rect::new(row.right() - w, row.y + (row_h - 30) / 2, w, 30);
            if ui.button(btn, label, true) {
                self.clear_cookies();
            }
        }
    }

    /// Shared header for Bookmarks, History, Passwords and Downloads pages.
    fn own_header(
        &mut self,
        ui: &mut Ui,
        area: Rect,
        title: &str,
        subtitle: &str,
        search_hint: Option<&str>,
        action: Option<(&str, bool)>,
    ) -> (Rect, bool) {
        let t = ui.theme;
        let col = column(area);
        let narrow = col.w < 460;
        let mut y = area.y + 20;
        let title_r = Rect::new(col.x, y, col.w, Font::Title.height());
        let mut act_pressed = false;
        let mut right_edge = col.right();
        if let Some((label, enabled)) = action {
            let w = (Font::Ui.width(label) + 24).min((col.w / 2).max(64));
            let btn = Rect::new(right_edge - w, y + (Font::Title.height() - 32) / 2, w, 32);
            act_pressed = ui.button(btn, label, enabled);
            right_edge = btn.x - 8;
        }
        ui.canvas.label(Rect::new(title_r.x, title_r.y, (right_edge - title_r.x).max(0), title_r.h), title, Font::Title, t.text);
        y += Font::Title.height() + 4;
        if !subtitle.is_empty() {
            ui.canvas.label(Rect::new(col.x, y, col.w, Font::Small.height()), subtitle, Font::Small, t.muted);
            y += Font::Small.height() + 8;
        }
        if let Some(hint) = search_hint {
            let search_w = if narrow { col.w } else { col.w.min(340) };
            let search_r = Rect::new(col.x, y + 4, search_w, 34);
            let was_focused = self.tab.focus == Focus::OwnSearch;
            if let Event::Down { x, y: my, .. } = ui.event {
                if search_r.contains(x, my) {
                    self.tab.focus = Focus::OwnSearch;
                    ui.focus_search(Some(search_r));
                } else if was_focused {
                    self.tab.focus = Focus::Page;
                }
            }
            let active = self.tab.focus == Focus::OwnSearch;
            let esc_empty = matches!(ui.key(), Some(k) if active && k.code == key::ESC && self.own_search.text.is_empty());
            let changed = ui.search(search_r, &mut self.own_search, hint);
            if !ui.is_search_focused(search_r) {
                ui.canvas.outline(search_r, search_r.h / 2, t.border);
            }
            if changed {
                self.tab.own_scroll = 0;
            }
            if esc_empty {
                self.tab.focus = Focus::Page;
            }
            if active && ui.key().is_some() {
                ui.hold_event();
            }
            y += 46;
        }
        let body = Rect::new(area.x, y + 8, area.w, (area.bottom() - y - 8).max(0));
        only_inside(ui, body);
        (body, act_pressed)
    }

    fn draw_bookmarks_page(&mut self, ui: &mut Ui, area: Rect) {
        let t = ui.theme;
        let total = self.bookmarks.0.len();
        let sub = match total {
            0 => "Save pages you want to visit again.".into(),
            1 => "1 saved page".into(),
            n => format!("{n} saved pages"),
        };
        let hint = (total > 0).then_some("Search bookmarks");
        let (body, _) = self.own_header(ui, area, "Bookmarks", &sub, hint, None);
        if total == 0 {
            if ui.empty(body, "star", "No bookmarks yet", "Click the star in the address bar or press Ctrl+D to save a page.", Some("Go to start page")) {
                self.open("", How::New);
            }
            return;
        }
        let q = self.own_search.text.clone();
        let items: Vec<(String, String)> = self
            .bookmarks
            .0
            .iter()
            .rev()
            .filter(|b| matches_query(&q, &[&b.title, &b.address]))
            .map(|b| (clean_text(if b.title.is_empty() { site_host(&b.address) } else { &b.title }, 100), b.address.clone()))
            .collect();
        if items.is_empty() {
            if ui.empty(body, "search", "No matching bookmarks", "Try another word or clear your search.", Some("Clear search")) {
                self.own_search = Field::default();
                self.tab.own_scroll = 0;
            }
            return;
        }
        let col = column(body);
        let row_h = 52;
        let content_h = items.len() as i32 * row_h + 24;
        scroll_own(ui, &mut self.tab.own_scroll, body.h, content_h);
        let clip = ui.canvas.set_clip(body.intersect(ui.canvas.clip()));
        let card = Rect::new(col.x, body.y + 4 - self.tab.own_scroll, col.w, items.len() as i32 * row_h);
        card_rect(ui, card);
        let mut open_addr = None;
        let mut remove_addr = None;
        for (i, (title, addr)) in items.iter().enumerate() {
            let row = Rect::new(card.x, card.y + i as i32 * row_h, card.w, row_h);
            if i > 0 {
                ui.canvas.fill(Rect::new(row.x + 52, row.y, (row.w - 64).max(0), 1), t.line);
            }
            ui.row(row, false);
            let badge = Rect::new(row.x + 12, row.y + (row_h - 28) / 2, 28, 28);
            draw_site_tile(ui, badge, 14, title, addr, Font::Ui);
            let del_r = Rect::new(row.right() - 40, row.y + (row_h - 32) / 2, 32, 32);
            let text_w = (del_r.x - row.x - 56).max(0);
            let shown_addr = clean_text(site_host(addr), 100);
            ui.canvas.label(Rect::new(row.x + 50, row.y + 8, text_w, 20), title, Font::Strong, t.text);
            ui.canvas.label(Rect::new(row.x + 50, row.y + 28, text_w, 16), &shown_addr, Font::Small, t.muted);
            if ui.icon_button(del_r, "trash", "Remove bookmark", true, false) {
                remove_addr = Some(addr.clone());
            } else if ui.pressed(row).is_some() {
                open_addr = Some(addr.clone());
            }
        }
        ui.canvas.set_clip(clip);
        ui.scrollbar(body.inset(3), self.tab.own_scroll as usize, body.h as usize, content_h as usize);
        if let Some(addr) = remove_addr {
            if let Err(why) = keep::change_bookmarks(|b| {
                b.remove(&addr);
                true
            }) {
                self.tab.status = why;
            }
            self.bookmarks = keep::bookmarks();
        } else if let Some(addr) = open_addr {
            self.open(&addr, How::New);
        }
    }

    fn draw_history_page(&mut self, ui: &mut Ui, area: Rect) {
        let t = ui.theme;
        let has_any = !self.visits.get_or_insert_with(keep::visits).is_empty();
        let (body, clear_clicked) = self.own_header(
            ui,
            area,
            "History",
            "Pages you visited on this device.",
            has_any.then_some("Search history"),
            has_any.then_some(("Clear", true)),
        );
        if clear_clicked {
            self.asks_clear_history = true;
        }
        if !has_any {
            if ui.empty(body, "clock", "No history yet", "Pages you visit will appear here so you can find them again.", Some("Go to start page")) {
                self.open("", How::New);
            }
            return;
        }
        let q = self.own_search.text.clone();
        let offset = settings::load_zone() as i64 * 60;
        let mut groups: Vec<(String, Vec<(String, String, String)>)> = Vec::new();
        for v in self.visits.iter().flatten().rev().take(MAX_ROWS) {
            if !matches_query(&q, &[&v.title, &v.address]) {
                continue;
            }
            let at = v.at.saturating_add_signed(offset);
            let date = time::date(at);
            let clock = time::clock(at);
            let raw = if v.title.is_empty() { site_host(&v.address) } else { &v.title };
            let entry = (clock, clean_text(raw, 100), v.address.clone());
            if groups.last().is_some_and(|g| g.0 == date) {
                groups.last_mut().unwrap().1.push(entry);
            } else {
                groups.push((date, Vec::from([entry])));
            }
        }
        if groups.is_empty() {
            if ui.empty(body, "search", "No matching pages", "Try another word or clear your search.", Some("Clear search")) {
                self.own_search = Field::default();
                self.tab.own_scroll = 0;
            }
            return;
        }
        let col = column(body);
        let row_h = 48;
        let content_h: i32 = groups.iter().map(|(_, entries)| 26 + entries.len() as i32 * row_h + 14).sum::<i32>() + 16;
        scroll_own(ui, &mut self.tab.own_scroll, body.h, content_h);
        let clip = ui.canvas.set_clip(body.intersect(ui.canvas.clip()));
        let mut y = body.y + 4 - self.tab.own_scroll;
        let mut open_addr = None;
        for (date, entries) in &groups {
            ui.canvas.label(Rect::new(col.x + 12, y, (col.w - 24).max(0), 22), date, Font::Small, t.muted);
            y += 26;
            let card = Rect::new(col.x, y, col.w, entries.len() as i32 * row_h);
            card_rect(ui, card);
            for (i, (clock, title, addr)) in entries.iter().enumerate() {
                let row = Rect::new(card.x, card.y + i as i32 * row_h, card.w, row_h);
                if i > 0 {
                    ui.canvas.fill(Rect::new(row.x + 14, row.y, (row.w - 28).max(0), 1), t.line);
                }
                ui.row(row, false);
                let show_time = col.w >= 320;
                let time_w = if show_time { 48 } else { 0 };
                if show_time {
                    ui.canvas.label(Rect::new(row.x + 12, row.y, time_w, row_h), clock, Font::Small, t.muted);
                }
                let tx = row.x + 14 + time_w;
                let tw = (row.right() - 14 - tx).max(0);
                let shown_addr = clean_text(site_host(addr), 100);
                ui.canvas.label(Rect::new(tx, row.y + 6, tw, 20), title, Font::Strong, t.text);
                ui.canvas.label(Rect::new(tx, row.y + 25, tw, 16), &shown_addr, Font::Small, t.muted);
                if ui.pressed(row).is_some() {
                    open_addr = Some(addr.clone());
                }
            }
            y += card.h + 14;
        }
        ui.canvas.set_clip(clip);
        ui.scrollbar(body.inset(3), self.tab.own_scroll as usize, body.h as usize, content_h as usize);
        if let Some(addr) = open_addr {
            self.open(&addr, How::New);
        }
    }

    fn draw_passwords_page(&mut self, ui: &mut Ui, area: Rect) {
        let t = ui.theme;
        let can_keep = keep::can_keep_passwords();
        let total = self.passwords.0.len();
        let sub = if can_keep {
            "Saved only on this encrypted disk."
        } else {
            "This disk is not encrypted, so passwords are not saved."
        };
        let (body, _) = self.own_header(ui, area, "Passwords", sub, (total > 0).then_some("Search sites"), None);
        if total == 0 {
            let text = if can_keep {
                "After you sign in on a site, the Browser will ask whether to save your password."
            } else {
                "Turn on disk encryption to keep passwords safely on this device."
            };
            ui.empty(body, "lock", if can_keep { "No saved passwords" } else { "Passwords are not saved" }, text, None);
            return;
        }
        let q = self.own_search.text.clone();
        let items: Vec<Password> = self
            .passwords
            .0
            .iter()
            .filter(|p| matches_query(&q, &[&p.origin, &p.user]))
            .cloned()
            .collect();
        if items.is_empty() {
            if ui.empty(body, "search", "No matching sites", "Try another word or clear your search.", Some("Clear search")) {
                self.own_search = Field::default();
                self.tab.own_scroll = 0;
            }
            return;
        }
        let col = column(body);
        let row_h = 54;
        let content_h = items.len() as i32 * row_h + 24;
        scroll_own(ui, &mut self.tab.own_scroll, body.h, content_h);
        let clip = ui.canvas.set_clip(body.intersect(ui.canvas.clip()));
        let card = Rect::new(col.x, body.y + 4 - self.tab.own_scroll, col.w, items.len() as i32 * row_h);
        card_rect(ui, card);
        let mut copy_item: Option<Password> = None;
        let mut drop_item: Option<Password> = None;
        for (i, p) in items.iter().enumerate() {
            let row = Rect::new(card.x, card.y + i as i32 * row_h, card.w, row_h);
            if i > 0 {
                ui.canvas.fill(Rect::new(row.x + 52, row.y, (row.w - 64).max(0), 1), t.line);
            }
            ui.row(row, false);
            let badge = Rect::new(row.x + 12, row.y + (row_h - 28) / 2, 28, 28);
            let has_secret = p.secret.is_some();
            ui.canvas.round(badge, 14, if has_secret { t.accent_soft } else { t.hover });
            let icon = if has_secret { "lock" } else { "eye-off" };
            let ic = if has_secret { t.accent } else { t.muted };
            ui.canvas.symbol(badge.inset(6), icon, ic, ic);

            let del_r = Rect::new(row.right() - 40, row.y + (row_h - 32) / 2, 32, 32);
            let copy_r = Rect::new(del_r.x - 36, row.y + (row_h - 32) / 2, 32, 32);
            let text_right = if has_secret { copy_r.x - 8 } else { del_r.x - 8 };
            let text_w = (text_right - row.x - 50).max(0);
            let origin = clean_text(&p.origin, 100);
            let user = if !has_secret {
                "Never saved".into()
            } else if p.user.is_empty() {
                "Password saved".into()
            } else {
                clean_text(&p.user, 100)
            };
            ui.canvas.label(Rect::new(row.x + 50, row.y + 9, text_w, 20), &origin, Font::Strong, t.text);
            ui.canvas.label(Rect::new(row.x + 50, row.y + 29, text_w, 16), &user, Font::Small, t.muted);
            if has_secret && ui.icon_button(copy_r, "copy", "Copy password", true, false) {
                copy_item = Some(p.clone());
            }
            if ui.icon_button(del_r, "trash", "Remove", true, false) {
                drop_item = Some(p.clone());
            }
        }
        ui.canvas.set_clip(clip);
        ui.scrollbar(body.inset(3), self.tab.own_scroll as usize, body.h as usize, content_h as usize);
        if let Some(p) = copy_item {
            let copied = p.secret.as_deref().is_some_and(windows::copy);
            self.tab.status = if copied { "The password is on the clipboard" } else { "It could not be copied" }.into();
        } else if let Some(target) = drop_item {
            if let Err(why) = keep::change_passwords(|all| {
                all.0.retain(|p| !(p.origin == target.origin && p.user == target.user && p.secret.is_some() == target.secret.is_some()));
                true
            }) {
                self.tab.status = why;
            }
            self.passwords = keep::passwords();
        }
    }

    fn draw_downloads_page(&mut self, ui: &mut Ui, area: Rect) {
        let t = ui.theme;
        let has_finished = self.downloads.iter().any(|d| !d.runs());
        let (body, clear_clicked) = self.own_header(
            ui,
            area,
            "Downloads",
            "Files are saved in your Downloads folder.",
            None,
            if has_finished { Some(("Clear finished", true)) } else { Some(("Open folder", true)) },
        );
        if clear_clicked {
            if has_finished {
                self.downloads.retain(Download::runs);
            } else if windows::launch("files", &[DOWNLOADS]).is_err() {
                self.tab.status = "Files cannot be opened".into();
            }
        }
        if self.downloads.is_empty() {
            if ui.empty(body, "arrow-down", "No downloads yet", "Files you save from the web will appear here with their progress.", Some("Open Downloads folder")) {
                if windows::launch("files", &[DOWNLOADS]).is_err() {
                    self.tab.status = "Files cannot be opened".into();
                }
            }
            return;
        }
        let col = column(body);
        let row_h = 62;
        let content_h = self.downloads.len() as i32 * row_h + 24;
        scroll_own(ui, &mut self.tab.own_scroll, body.h, content_h);
        let clip = ui.canvas.set_clip(body.intersect(ui.canvas.clip()));
        let card = Rect::new(col.x, body.y + 4 - self.tab.own_scroll, col.w, self.downloads.len() as i32 * row_h);
        card_rect(ui, card);
        let mut cancel_idx = None;
        let mut remove_idx = None;
        let mut show_folder = false;
        let count = self.downloads.len();
        for pos in 0..count {
            let i = count - 1 - pos;
            let row = Rect::new(card.x, card.y + pos as i32 * row_h, card.w, row_h);
            if pos > 0 {
                ui.canvas.fill(Rect::new(row.x + 56, row.y, (row.w - 68).max(0), 1), t.line);
            }
            ui.row(row, false);
            let d = &self.downloads[i];
            let running = d.runs();
            let done = matches!(d.state, State::Done(_));
            let badge = Rect::new(row.x + 12, row.y + (row_h - 32) / 2, 32, 32);
            let (bg, fg, icon) = if running {
                (t.accent_soft, t.accent, "arrow-down")
            } else if done {
                (mix(t.green, grounds(t).1, 45), t.green, "check")
            } else {
                let err = danger_color(ui);
                (mix(err, grounds(t).1, 45), err, "warning")
            };
            ui.canvas.round(badge, 10, bg);
            ui.canvas.symbol(badge.inset(7), icon, fg, fg);

            let act_r = Rect::new(row.right() - 40, row.y + (row_h - 32) / 2, 32, 32);
            let show_r = Rect::new(act_r.x - 36, row.y + (row_h - 32) / 2, 32, 32);
            let text_right = if done { show_r.x - 8 } else { act_r.x - 8 };
            let text_w = (text_right - row.x - 56).max(0);
            let name = clean_text(&d.name, 100);
            let sub = clean_text(&d.subtitle(), 120);
            if running {
                ui.canvas.label(Rect::new(row.x + 54, row.y + 8, text_w, 20), &name, Font::Strong, t.text);
                ui.canvas.label(Rect::new(row.x + 54, row.y + 27, text_w, 16), &sub, Font::Small, t.muted);
                draw_progress_bar(ui, Rect::new(row.x + 54, row.y + 48, text_w, 4), d.percent());
            } else {
                ui.canvas.label(Rect::new(row.x + 54, row.y + 12, text_w, 20), &name, Font::Strong, t.text);
                ui.canvas.label(Rect::new(row.x + 54, row.y + 32, text_w, 16), &sub, Font::Small, t.muted);
            }
            if done && ui.icon_button(show_r, "open", "Show in Files", true, false) {
                show_folder = true;
            }
            if running {
                if ui.icon_button(act_r, "close", "Cancel download", true, false) {
                    cancel_idx = Some(i);
                }
            } else if ui.icon_button(act_r, "close", "Remove from list", true, false) {
                remove_idx = Some(i);
            }
        }
        ui.canvas.set_clip(clip);
        ui.scrollbar(body.inset(3), self.tab.own_scroll as usize, body.h as usize, content_h as usize);
        if show_folder && windows::launch("files", &[DOWNLOADS]).is_err() {
            self.tab.status = "Files cannot be opened".into();
        }
        if let Some(i) = cancel_idx {
            self.downloads[i].stop();
            self.downloads.remove(i);
        } else if let Some(i) = remove_idx {
            self.downloads.remove(i);
        }
    }

    fn draw_error_page(&mut self, ui: &mut Ui, area: Rect) {
        let Some(err) = &self.tab.error else { return };
        let t = ui.theme;
        let addr_clean = clean_text(&err.address, 200);
        let why_clean = clean_text(&err.why, 240);
        let fallback = err.plain_fallback.clone();
        let compact = area.w < 340 || area.h < 280;
        let card_w = (area.w - 32).clamp(160, 480);
        let pad = if compact { 16 } else { 24 };
        let inner_w = (card_w - 2 * pad).max(80);
        let why_lines = wrap_lines(&why_clean, inner_w, Font::Ui);
        let icon_s = if compact { 36 } else { 44 };
        let title_font = if compact { Font::Strong } else { Font::Title };
        let addr_h = 28;
        let main_h = pad * 2
            + icon_s
            + 12
            + title_font.height()
            + 8
            + why_lines.len() as i32 * Font::Ui.height()
            + 12
            + addr_h
            + 20
            + 34;
        let extra_h = if fallback.is_some() { 14 + 92 } else { 0 };
        let total_h = main_h + extra_h + 24;

        scroll_own(ui, &mut self.tab.own_scroll, area.h, total_h);
        let top_pad = if total_h < area.h { ((area.h - total_h) / 3).max(16) } else { 16 };
        let clip = ui.canvas.set_clip(area.intersect(ui.canvas.clip()));
        let card = Rect::new(area.x + (area.w - card_w) / 2, area.y + top_pad - self.tab.own_scroll, card_w, main_h);
        card_rect(ui, card);

        let warn = danger_color(ui);
        let mut y = card.y + pad;
        let badge = Rect::new(card.x + (card.w - icon_s) / 2, y, icon_s, icon_s);
        ui.canvas.round(badge, icon_s / 2, mix(warn, grounds(t).1, 40));
        ui.canvas.symbol(badge.inset(icon_s / 4), "warning", warn, warn);
        y += icon_s + 12;
        ui.canvas.centered(Rect::new(card.x + pad, y, inner_w, title_font.height()), "This page could not be opened", title_font, t.text);
        y += title_font.height() + 8;
        for line in why_lines {
            ui.canvas.centered(Rect::new(card.x + pad, y, inner_w, Font::Ui.height()), line, Font::Ui, t.muted);
            y += Font::Ui.height();
        }
        y += 12;
        let pill_r = Rect::new(card.x + pad, y, inner_w, addr_h);
        ui.canvas.round(pill_r, 8, if t.is_light() { t.sidebar } else { t.window });
        ui.canvas.centered(pill_r.inset(6), &addr_clean, Font::Small, t.muted);
        y += addr_h + 20;

        let can_back = self.tab.at > 0;
        let try_w = 112.min(inner_w);
        let back_w = 92.min((inner_w - try_w - 8).max(0));
        let group_w = try_w + if can_back && back_w >= 64 { back_w + 8 } else { 0 };
        let mut bx = card.x + (card.w - group_w) / 2;
        let mut go_back = false;
        let mut retry = false;
        if can_back && back_w >= 64 {
            go_back = ui.button(Rect::new(bx, y, back_w, 34), "Go back", true);
            bx += back_w + 8;
        }
        if ui.main_button(Rect::new(bx, y, try_w, 34), "Try again", t.button) {
            retry = true;
        }

        let mut open_plain = None;
        if let Some(plain_url) = fallback {
            let extra = Rect::new(card.x, card.bottom() + 14, card_w, 92);
            card_rect(ui, extra);
            let inner = extra.inset(14);
            ui.canvas.label(Rect::new(inner.x, inner.y, inner.w, 20), "Connection is not encrypted", Font::Strong, t.text);
            ui.canvas.label(Rect::new(inner.x, inner.y + 20, inner.w, 16), "Others could read and change what you see and send.", Font::Small, t.muted);
            let btn_w = (Font::Ui.width("Try without encryption") + 24).min(inner.w);
            if ui.button(Rect::new(inner.x, inner.bottom() - 30, btn_w, 30), "Try without encryption", true) {
                open_plain = Some(plain_url);
            }
        }
        ui.canvas.set_clip(clip);
        ui.scrollbar(area.inset(3), self.tab.own_scroll as usize, area.h as usize, total_h as usize);

        if go_back {
            self.back();
        } else if retry {
            self.reload();
        } else if let Some(url) = open_plain {
            self.open(&url, How::New);
        }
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
        self.find = Some(Find {
            field: Field::new(&old),
            needs_focus: true,
            done: (String::new(), 0),
            found: Vec::new(),
            now: 0,
        });
        self.tab.focus = Focus::Find;
    }

    pub fn close_find(&mut self) {
        self.find = None;
        if self.tab.focus == Focus::Find {
            self.tab.focus = Focus::Page;
        }
    }

    fn find_card_rect(&self, area: Rect) -> Option<Rect> {
        self.find.as_ref()?;
        let w = (area.w - 24).clamp(180, 380).min(area.w);
        Some(Rect::new(area.right() - w - 12, area.y + 10, w, 46))
    }

    /// Raised card for finding text inside the page.
    fn draw_find_card(&mut self, ui: &mut Ui, area: Rect) {
        let Some(card) = self.find_card_rect(area) else { return };
        let Some(find) = &mut self.find else { return };
        let t = ui.theme;
        ui.canvas.shadow(card, 12, 14, 70);
        ui.canvas.round(card, 12, t.raised);
        ui.canvas.outline(card, 12, t.line);

        let show_count = card.w >= 300;
        let btn_s = 28;
        let close_r = Rect::new(card.right() - 8 - btn_s, card.y + (card.h - btn_s) / 2, btn_s, btn_s);
        let next_r = Rect::new(close_r.x - 2 - btn_s, close_r.y, btn_s, btn_s);
        let prev_r = Rect::new(next_r.x - 2 - btn_s, close_r.y, btn_s, btn_s);
        let count_w = if show_count { 68 } else { 0 };
        let search_w = (prev_r.x - count_w - card.x - 14).max(72);
        let search_r = Rect::new(card.x + 8, card.y + (card.h - 30) / 2, search_w, 30);

        if let Event::Down { x, y, .. } = ui.event {
            if search_r.contains(x, y) {
                self.tab.focus = Focus::Find;
                find.needs_focus = true;
            } else if !card.contains(x, y) && self.tab.focus == Focus::Find {
                self.tab.focus = Focus::Page;
            }
        }
        let has_focus = self.tab.focus == Focus::Find;
        if has_focus && find.needs_focus {
            ui.focus_search(Some(search_r));
            find.needs_focus = false;
        }
        let (enter, back, close) = match ui.key() {
            Some(k) if has_focus => (k.code == key::ENTER, k.shift(), k.code == key::ESC),
            _ => (false, false, false),
        };
        if close {
            self.close_find();
            ui.hold_event();
            return;
        }
        ui.search(search_r, &mut find.field, "Find in page");
        if show_count {
            let text = match (find.found.len(), find.done.0.is_empty()) {
                (_, true) => String::new(),
                (0, _) => "No match".into(),
                (n, _) => format!("{} of {n}", find.now + 1),
            };
            ui.canvas.centered(Rect::new(search_r.right() + 4, card.y, count_w - 6, card.h), &text, Font::Small, t.muted);
        }
        let some = !find.found.is_empty();
        let up = ui.icon_button(prev_r, "chevron-up", "Previous  Shift+Enter", some, false) || (enter && back);
        let down = ui.icon_button(next_r, "chevron-down", "Next  Enter", some, false) || (enter && !back);
        let end = ui.icon_button(close_r, "close", "Close  Esc", true, false);
        let is_new = find.field.text != find.done.0;
        let clicked_card = ui.pressed(card).is_some();
        if end {
            self.close_find();
            ui.hold_event();
        } else if (up || down) && some && !is_new {
            let n = find.found.len();
            find.now = (find.now + if up { n - 1 } else { 1 }) % n;
            self.tab.reveal = true;
            ui.hold_event();
        } else if clicked_card || (has_focus && ui.key().is_some()) {
            ui.hold_event();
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
            Ok(d) => {
                self.downloads.push(d);
                self.downloads_open = true;
            }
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
            self.show_start();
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

    // Floating raised cards drawn over the page.

    fn downloads_popover_rect(&self, area: Rect, anchor: Rect) -> Option<Rect> {
        if !self.downloads_open || self.downloads.is_empty() {
            return None;
        }
        let shown = self.downloads.len().min(4) as i32;
        let w = (area.w - 24).clamp(200, 340);
        let h = 42 + shown * 58 + 42;
        let x = (anchor.right() - w).clamp(area.x + 12, (area.right() - w - 12).max(area.x + 12));
        let y = area.y + 8;
        Some(Rect::new(x, y, w, h.min((area.h - 24).max(100))))
    }

    fn password_offer_rect(&self, area: Rect) -> Option<Rect> {
        self.offered.as_ref()?;
        let w = (area.w - 28).clamp(200, 360);
        let h = 116;
        Some(Rect::new(area.right() - 14 - w, area.bottom() - 14 - h, w, h))
    }

    fn login_fill_rect(&self, area: Rect) -> Option<Rect> {
        if self.offered.is_some() {
            return None;
        }
        let (_, _) = self.login_fields()?;
        let origin = self.tab.view.url.as_ref()?.origin();
        let count = self.passwords.of(&origin).take(3).count();
        if count == 0 {
            return None;
        }
        let w = (area.w - 28).clamp(200, 320);
        let h = 42 + count as i32 * 36 + 12;
        Some(Rect::new(area.right() - 14 - w, area.bottom() - 14 - h, w, h))
    }

    fn selection_bar_rect(&self, area: Rect) -> Option<Rect> {
        let narrow = area.w < NARROW;
        let has = self.tab.selected.as_ref().is_some_and(|s| narrow && !s.range.is_empty());
        if !has {
            return None;
        }
        let w = (area.w - 28).clamp(160, 260);
        let h = 44;
        Some(Rect::new(area.x + (area.w - w) / 2, area.bottom() - 14 - h, w, h))
    }

    /// A click beside the list of downloads closes it. It came up by itself, so the page
    /// gets the click too.
    pub fn leave_downloads(&mut self, ui: &Ui, area: Rect, anchor: Option<Rect>) {
        let Event::Down { x, y, .. } = ui.event else { return };
        let card = anchor.and_then(|a| self.downloads_popover_rect(area, a));
        if !card.into_iter().chain(anchor).any(|r| r.contains(x, y)) {
            self.downloads_open = false;
        }
    }

    /// Whether the current event targets a floating card so the page underneath ignores it.
    pub fn overlay_consumes(&self, ui: &Ui, area: Rect, downloads_anchor: Option<Rect>) -> bool {
        if self.tab.focus == Focus::Find && self.find.is_some() && matches!(ui.event, Event::Key(_)) {
            return true;
        }
        if self.downloads_open && matches!(ui.event, Event::Key(k) if k.code == key::ESC) {
            return true;
        }
        let Event::Down { x, y, .. } = ui.event else { return false };
        let pop = downloads_anchor.and_then(|a| self.downloads_popover_rect(area, a));
        [
            pop,
            self.find_card_rect(area),
            self.password_offer_rect(area),
            self.login_fill_rect(area),
            self.selection_bar_rect(area),
        ]
        .into_iter()
        .flatten()
        .any(|r| r.contains(x, y))
    }

    /// Draws floating cards above the page (find, selection, password offers, downloads).
    pub fn draw_overlays(&mut self, ui: &mut Ui, area: Rect, downloads_anchor: Option<Rect>) {
        if self.downloads.is_empty() {
            self.downloads_open = false;
        }
        self.draw_selection_card(ui, area);
        self.draw_password_card(ui, area);
        self.draw_find_card(ui, area);
        if let Some(anchor) = downloads_anchor {
            self.draw_downloads_popover(ui, area, anchor);
        }
    }

    fn draw_selection_card(&mut self, ui: &mut Ui, area: Rect) {
        let Some(card) = self.selection_bar_rect(area) else { return };
        let t = ui.theme;
        ui.canvas.shadow(card, 12, 14, 70);
        ui.canvas.round(card, 12, t.raised);
        ui.canvas.outline(card, 12, t.line);
        let close_r = Rect::new(card.right() - 36, card.y + 8, 28, 28);
        let copy_r = Rect::new(close_r.x - 68, card.y + 7, 62, 30);
        ui.canvas.label(Rect::new(card.x + 14, card.y, (copy_r.x - card.x - 18).max(0), card.h), "Selected", Font::Ui, t.text);
        let copy = ui.main_button(copy_r, "Copy", t.button);
        let close = ui.icon_button(close_r, "close", "Clear selection", true, false);
        let clicked = ui.pressed(card).is_some();
        if copy {
            let _ = self.copy_selection();
            ui.hold_event();
        } else if close {
            self.tab.selected = None;
            ui.hold_event();
        } else if clicked {
            ui.hold_event();
        }
    }

    fn draw_password_card(&mut self, ui: &mut Ui, area: Rect) {
        let t = ui.theme;
        if let Some(card) = self.password_offer_rect(area) {
            let Some(o) = &self.offered else { return };
            let site = clean_text(o.origin.split_once("://").map_or(&o.origin, |s| s.1), 80);
            let who = if o.user.is_empty() {
                site
            } else {
                format!("{} at {site}", clean_text(&o.user, 60))
            };
            let title = if o.change { "Update password?" } else { "Save password?" };
            let ok_label = if o.change { "Change" } else { "Save" };

            ui.canvas.shadow(card, 12, 16, 75);
            ui.canvas.round(card, 12, t.raised);
            ui.canvas.outline(card, 12, t.line);

            let inner = card.inset(14);
            let badge = Rect::new(inner.x, inner.y, 28, 28);
            ui.canvas.round(badge, 8, t.accent_soft);
            ui.canvas.symbol(badge.inset(6), "lock", t.accent, t.accent);
            let close_r = Rect::new(inner.right() - 26, inner.y, 26, 26);
            ui.canvas.label(Rect::new(badge.right() + 10, inner.y, (close_r.x - badge.right() - 14).max(0), 22), title, Font::Strong, t.text);
            ui.canvas.label(Rect::new(badge.right() + 10, inner.y + 22, (inner.right() - badge.right() - 10).max(0), 18), &who, Font::Small, t.muted);

            let btn_y = inner.bottom() - 32;
            let save_w = 84.min(inner.w);
            let later_w = 80.min((inner.w - save_w - 8).max(0));
            let never_w = 96.min((inner.w - save_w - later_w - 16).max(0));
            let save_r = Rect::new(inner.right() - save_w, btn_y, save_w, 32);
            let later_r = Rect::new(save_r.x - 8 - later_w, btn_y, later_w, 32);
            let never_r = Rect::new(later_r.x - 8 - never_w, btn_y, never_w, 32);

            let close = ui.icon_button(close_r, "close", "Not now", true, false);
            let never = never_w >= 60 && ui.button(never_r, "Never here", true);
            let later = later_w >= 56 && ui.button(later_r, "Not now", true);
            let save = ui.main_button(save_r, ok_label, t.button);
            let clicked = ui.pressed(card).is_some();

            let answer = if never {
                Some(0)
            } else if close || later {
                Some(1)
            } else if save {
                Some(2)
            } else {
                None
            };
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
            } else if clicked {
                ui.hold_event();
            }
            return;
        }

        // Only after a click, and only on exactly the site for which it was saved.
        let Some(card) = self.login_fill_rect(area) else { return };
        let Some((user, secret)) = self.login_fields() else { return };
        let Some(origin) = self.tab.view.url.as_ref().map(|u| u.origin()) else { return };
        let known: Vec<(String, String)> = self
            .passwords
            .of(&origin)
            .take(3)
            .map(|p| (p.user.clone(), p.secret.clone().unwrap_or_default()))
            .collect();
        if known.is_empty() {
            return;
        }
        ui.canvas.shadow(card, 12, 16, 75);
        ui.canvas.round(card, 12, t.raised);
        ui.canvas.outline(card, 12, t.line);
        let head = Rect::new(card.x + 14, card.y + 10, (card.w - 28).max(0), 26);
        ui.canvas.symbol(Rect::new(head.x, head.y + 5, 16, 16), "lock", t.accent, t.accent);
        ui.canvas.label(Rect::new(head.x + 24, head.y, (head.w - 24).max(0), head.h), "Use saved password", Font::Strong, t.text);
        let mut chosen = None;
        for (i, (u, _)) in known.iter().enumerate() {
            let row = Rect::new(card.x + 4, card.y + 42 + i as i32 * 36, (card.w - 8).max(0), 36);
            ui.row(row, false);
            ui.canvas.symbol(Rect::new(row.x + 10, row.y + 10, 16, 16), "user", t.muted, t.muted);
            let name = if u.is_empty() { "Saved password".into() } else { clean_text(u, 60) };
            ui.canvas.label(Rect::new(row.x + 34, row.y, (row.w - 80).max(0), row.h), &name, Font::Ui, t.text);
            ui.canvas.label(Rect::new(row.right() - 40, row.y, 32, row.h), "Fill", Font::Small, t.accent);
            if ui.pressed(row).is_some() {
                chosen = Some(i);
            }
        }
        if let Some(i) = chosen {
            if let Some(user_node) = user {
                self.fill_in(user_node, &known[i].0);
            }
            self.fill_in(secret, &known[i].1);
            self.tab.focus = Focus::Field(secret);
            ui.hold_event();
        } else if ui.pressed(card).is_some() {
            ui.hold_event();
        }
    }

    fn draw_downloads_popover(&mut self, ui: &mut Ui, area: Rect, anchor: Rect) {
        let Some(card) = self.downloads_popover_rect(area, anchor) else { return };
        let t = ui.theme;
        if let Event::Key(k) = ui.event {
            if k.code == key::ESC {
                self.downloads_open = false;
                ui.hold_event();
                return;
            }
        }
        ui.canvas.shadow(card, 12, 16, 80);
        ui.canvas.round(card, 12, t.raised);
        ui.canvas.outline(card, 12, t.line);

        let head = Rect::new(card.x + 14, card.y + 8, (card.w - 28).max(0), 28);
        ui.canvas.label(Rect::new(head.x, head.y, (head.w - 60).max(0), head.h), "Downloads", Font::Strong, t.text);
        let has_finished = self.downloads.iter().any(|d| !d.runs());
        let mut clear_done = false;
        if has_finished {
            let cw = 52;
            let clear_r = Rect::new(head.right() - cw, head.y + 2, cw, 24);
            if ui.is_over(clear_r) {
                ui.canvas.round(clear_r, 6, t.hover);
            }
            ui.canvas.centered(clear_r, "Clear", Font::Small, t.accent);
            clear_done = ui.pressed(clear_r).is_some();
        }
        ui.canvas.fill(Rect::new(card.x, card.y + 41, card.w, 1), t.line);

        let mut cancel_idx = None;
        let mut remove_idx = None;
        let mut show_folder = false;
        let count = self.downloads.len();
        let shown = count.min(4).min(((card.h - 84) / 58).max(1) as usize);
        for pos in 0..shown {
            let i = count - 1 - pos;
            let row = Rect::new(card.x, card.y + 42 + pos as i32 * 58, card.w, 58);
            if pos > 0 {
                ui.canvas.fill(Rect::new(row.x + 14, row.y, (row.w - 28).max(0), 1), t.line);
            }
            ui.row(row, false);
            let d = &self.downloads[i];
            let running = d.runs();
            let done = matches!(d.state, State::Done(_));
            let act_r = Rect::new(row.right() - 36, row.y + (row.h - 28) / 2, 28, 28);
            let show_r = Rect::new(act_r.x - 30, row.y + (row.h - 28) / 2, 28, 28);
            let text_right = if done { show_r.x - 6 } else { act_r.x - 6 };
            let text_w = (text_right - row.x - 14).max(0);
            let name = clean_text(&d.name, 80);
            let sub = clean_text(&d.subtitle(), 80);
            ui.canvas.label(Rect::new(row.x + 14, row.y + 8, text_w, 18), &name, Font::Ui, t.text);
            ui.canvas.label(Rect::new(row.x + 14, row.y + 26, text_w, 16), &sub, Font::Small, t.muted);
            if running {
                draw_progress_bar(ui, Rect::new(row.x + 14, row.y + 46, text_w, 4), d.percent());
                if ui.icon_button(act_r, "close", "Cancel download", true, false) {
                    cancel_idx = Some(i);
                }
            } else {
                if done && ui.icon_button(show_r, "open", "Show in Files", true, false) {
                    show_folder = true;
                }
                if ui.icon_button(act_r, "close", "Remove", true, false) {
                    remove_idx = Some(i);
                }
            }
        }

        let foot = Rect::new(card.x, card.bottom() - 42, card.w, 42);
        ui.canvas.fill(Rect::new(foot.x, foot.y, foot.w, 1), t.line);
        let btn_r = Rect::new(foot.x + 6, foot.y + 5, (foot.w - 12).max(0), 32);
        if ui.is_over(btn_r) {
            ui.canvas.round(btn_r, 8, t.hover);
        }
        ui.canvas.centered(btn_r, "Show all downloads", Font::Small, t.accent);
        let open_all = ui.pressed(btn_r).is_some();
        let clicked = ui.pressed(card).is_some();

        if clear_done {
            self.downloads.retain(Download::runs);
            ui.hold_event();
        } else if show_folder {
            if windows::launch("files", &[DOWNLOADS]).is_err() {
                self.tab.status = "Files cannot be opened".into();
            }
            self.downloads_open = false;
            ui.hold_event();
        } else if let Some(i) = cancel_idx {
            self.downloads[i].stop();
            self.downloads.remove(i);
            ui.hold_event();
        } else if let Some(i) = remove_idx {
            self.downloads.remove(i);
            ui.hold_event();
        } else if open_all {
            self.downloads_open = false;
            self.open(DOWNLOADS_PAGE, How::New);
            ui.hold_event();
        } else if clicked {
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

    /// Confirms clearing all browsing history.
    pub fn ask_clear_history(&mut self, ui: &mut Ui) {
        match ui.ask("Clear history?", "All visited pages will be removed.", &["Cancel", "Clear"], true) {
            Some(1) => {
                if let Err(why) = keep::forget_visits() {
                    self.tab.status = why;
                }
                self.visits = None;
                self.asks_clear_history = false;
                self.tab.own_scroll = 0;
            }
            Some(_) => self.asks_clear_history = false,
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
