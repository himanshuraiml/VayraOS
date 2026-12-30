//! Case-insensitive, whitespace-collapsing search across all pages with bounded match storage.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use vayra_user::gfx::{Font, Rect};
use vayra_user::pdf::{LookData, Place};
use vayra_user::ui::{key, Field, Ui};

use crate::coords::place_to_rect;

pub const MAX_MATCHES: usize = 10_000;

pub struct Match {
    pub rects: Vec<Place>,
}

pub struct FindState {
    pub open: bool,
    pub active: bool,
    pub want_focus: bool,
    pub field: Field,
    pub query: String,
    /// Normalized query tokens as lowercase chars with whitespace collapsed to single `' '`.
    norm_query: Vec<char>,
    /// Matches grouped by page number so results are always in document order and lookup is fast.
    pages: BTreeMap<usize, Vec<Match>>,
    total_matches: usize,
    pub truncated: bool,
    /// `(page, match_index_on_page)` so inserting matches on earlier pages never shifts it.
    current: Option<(usize, usize)>,
    user_moved: bool,
    start_page: usize,
    /// Cursor (`0..total_pages`) offset from `start_page` for amortized O(1) scan selection.
    next_scan: usize,
    pub scanned: usize,
    pub total_pages: usize,
    pub failed_pages: usize,
    /// Bitset of pages already checked for the current query.
    done: Vec<bool>,
    /// Pages that take long: looked at when all others are done.
    last: Vec<usize>,
    pub pending_scroll: bool,
}

impl Default for FindState {
    fn default() -> Self {
        Self::new()
    }
}

impl FindState {
    pub fn new() -> Self {
        Self {
            open: false,
            active: false,
            want_focus: false,
            field: Field::new(""),
            query: String::new(),
            norm_query: Vec::new(),
            pages: BTreeMap::new(),
            total_matches: 0,
            truncated: false,
            current: None,
            user_moved: false,
            start_page: 0,
            next_scan: 0,
            scanned: 0,
            total_pages: 0,
            failed_pages: 0,
            done: Vec::new(),
            last: Vec::new(),
            pending_scroll: false,
        }
    }

    pub fn has_query(&self) -> bool {
        !self.field.text.is_empty() || !self.query.is_empty()
    }

    pub fn open_bar(&mut self, current_page: usize, total_pages: usize) {
        if self.open {
            self.field.select_all();
            self.active = true;
            self.want_focus = true;
            return;
        }
        self.open = true;
        self.active = true;
        self.want_focus = true;
        self.field.select_all();
        let wanted = if !self.field.text.is_empty() { self.field.text.clone() } else { self.query.clone() };
        if !wanted.is_empty() && (self.done.is_empty() || self.total_pages != total_pages || self.query != wanted) {
            self.restart(wanted, current_page, total_pages);
        } else {
            self.total_pages = total_pages;
        }
    }

    pub fn close_bar(&mut self) {
        self.open = false;
        self.active = false;
        self.pages.clear();
        self.total_matches = 0;
        self.truncated = false;
        self.current = None;
        self.user_moved = false;
        self.next_scan = 0;
        self.scanned = 0;
        self.failed_pages = 0;
        self.done.clear();
        self.last.clear();
        self.pending_scroll = false;
    }

    pub fn restart(&mut self, query: String, start_page: usize, total_pages: usize) {
        self.query = query;
        self.norm_query = normalize_query(&self.query);
        self.pages.clear();
        self.total_matches = 0;
        self.truncated = false;
        self.current = None;
        self.user_moved = false;
        self.start_page = if total_pages == 0 { 0 } else { start_page % total_pages };
        self.next_scan = 0;
        self.scanned = 0;
        self.total_pages = total_pages;
        self.failed_pages = 0;
        self.done = alloc::vec![false; total_pages];
        self.last.clear();
        self.pending_scroll = !self.norm_query.is_empty();
    }

    pub fn is_searching(&self) -> bool {
        self.open && !self.norm_query.is_empty() && !self.truncated && self.scanned < self.total_pages
    }

    pub fn next_page_to_scan(&mut self) -> Option<usize> {
        if !self.is_searching() || self.total_pages == 0 {
            return None;
        }
        while self.next_scan < self.total_pages {
            let p = (self.start_page + self.next_scan) % self.total_pages;
            if !self.done.get(p).copied().unwrap_or(true) && !self.last.contains(&p) {
                return Some(p);
            }
            self.next_scan += 1;
        }
        self.last.iter().copied().find(|&p| self.needs_page(p))
    }

    /// Whether any page besides this one is still to be searched.
    pub fn waits_besides(&self, page: usize) -> bool {
        self.is_searching() && self.scanned + usize::from(self.needs_page(page)) + self.last.iter().filter(|&&p| p != page && self.needs_page(p)).count() < self.total_pages
    }

    pub fn put_last(&mut self, page: usize) {
        if !self.last.contains(&page) {
            self.last.push(page);
        }
    }

    pub fn needs_page(&self, page: usize) -> bool {
        self.open && !self.norm_query.is_empty() && !self.truncated && self.done.get(page).is_some_and(|&d| !d)
    }

    pub fn mark_page_failed(&mut self, page: usize) {
        if let Some(d) = self.done.get_mut(page) {
            if !*d {
                *d = true;
                self.scanned += 1;
                self.failed_pages += 1;
            }
        }
    }

    pub fn scan_look(&mut self, look: &LookData) {
        let page = look.page;
        if !self.needs_page(page) {
            return;
        }
        self.done[page] = true;
        self.scanned += 1;

        let found = find_in_page(&look.text, &look.places, &self.norm_query, MAX_MATCHES.saturating_sub(self.total_matches));
        if !found.is_empty() {
            self.total_matches += found.len();
            self.pages.insert(page, found.into_iter().map(|rects| Match { rects }).collect());
            let pick = match self.current {
                None => true,
                Some((cp, _)) if !self.user_moved => is_earlier_circular(page, cp, self.start_page),
                Some(_) => false,
            };
            if pick {
                self.current = Some((page, 0));
                self.pending_scroll = true;
            }
        }
        if self.total_matches >= MAX_MATCHES {
            self.truncated = true;
        }
    }

    pub fn current_rect(&self) -> Option<(usize, Place)> {
        let (page, idx) = self.current?;
        let m = self.pages.get(&page)?.get(idx)?;
        Some((page, *m.rects.first()?))
    }

    fn current_ordinal(&self) -> Option<usize> {
        let (cp, ci) = self.current?;
        let mut ord = 0usize;
        for (&p, list) in &self.pages {
            if p < cp {
                ord += list.len();
            } else if p == cp {
                return Some(ord + ci + 1);
            } else {
                break;
            }
        }
        None
    }

    fn at_ordinal(&self, mut ord: usize) -> Option<(usize, usize)> {
        for (&p, list) in &self.pages {
            if ord < list.len() {
                return Some((p, ord));
            }
            ord -= list.len();
        }
        None
    }

    pub fn step(&mut self, back: bool) {
        if self.total_matches == 0 {
            return;
        }
        self.user_moved = true;
        let n = self.total_matches;
        let cur = self.current_ordinal().map(|o| o - 1);
        let next = match cur {
            Some(i) if back => (i + n - 1) % n,
            Some(i) => (i + 1) % n,
            None if back => n - 1,
            None => 0,
        };
        if let Some(pos) = self.at_ordinal(next) {
            self.current = Some(pos);
            self.pending_scroll = true;
        }
    }

    pub fn status_text(&self) -> String {
        if self.norm_query.is_empty() {
            return String::new();
        }
        if self.is_searching() {
            let base = format!("Searching page {} of {}", (self.scanned + 1).min(self.total_pages), self.total_pages);
            if self.total_matches == 0 {
                return base;
            }
            let cur = self.current_ordinal().unwrap_or(0);
            return format!("{cur} of {}  ({base})", self.total_matches);
        }
        let mut s = if self.total_matches == 0 {
            String::from("Nothing found")
        } else {
            let cur = self.current_ordinal().unwrap_or(0);
            let total = if self.truncated { format!("{}+", self.total_matches) } else { format!("{}", self.total_matches) };
            format!("{cur} of {total}")
        };
        if self.failed_pages > 0 {
            let word = if self.failed_pages == 1 { "page" } else { "pages" };
            s.push_str(&format!(" ({} {word} could not be searched)", self.failed_pages));
        }
        s
    }

    /// Draws the slim Find bar below the toolbar; returns `(changed_query, step_back, closed)`.
    pub fn draw_bar(&mut self, area: &mut Rect, ui: &mut Ui) -> (bool, Option<bool>, bool) {
        if !self.open {
            return (false, None, false);
        }
        const BAR_H: i32 = 40;
        const FIELD_H: i32 = 28;
        const BTN: i32 = 28;
        let t = ui.theme;
        let bar = area.cut_top(BAR_H);
        let bg = if t.is_light() { t.sidebar } else { t.bar };
        ui.canvas.fill(bar, bg);
        ui.canvas.fill(Rect::new(bar.x, bar.bottom() - 1, bar.w, 1), t.line);

        let y = bar.y + (BAR_H - FIELD_H) / 2;
        let pad = if bar.w < 320 { 8 } else { 12 };
        let status = self.status_text();
        let status_w = if status.is_empty() || bar.w < 320 {
            0
        } else {
            (Font::Small.width(&status) + 8).min((bar.w / 3).max(80))
        };
        let fixed = 2 * pad + 3 * BTN + 12 + status_w + if status_w > 0 { 8 } else { 0 };
        let field_w = (bar.w - fixed).clamp(80, 260);
        let field_r = Rect::new(bar.x + pad, y, field_w, FIELD_H);

        if self.want_focus {
            ui.focus_search(Some(field_r));
            self.want_focus = false;
        }
        let mut step = None;
        let mut close = false;
        let is_focused = self.active || ui.is_search_focused(field_r);
        let intercepted = ui.key().filter(|_| is_focused).and_then(|k| match k.code {
            key::ESC => Some((true, None)),
            key::ENTER | 61 => Some((false, Some(k.shift()))),
            _ => None,
        });
        if let Some((do_close, do_step)) = intercepted {
            close |= do_close;
            step = do_step.or(step);
        }

        // Hold intercepted keys so `ui.search` does not clear the query on Esc.
        let held = intercepted.map(|_| ui.hold_event());
        let changed = ui.search(field_r, &mut self.field, "Find");
        if let Some(held) = held {
            ui.event = held;
        }
        self.active = ui.is_search_focused(field_r);

        let mut x = field_r.right() + 6;
        if ui.icon_button(Rect::new(x, y, BTN, BTN), "chevron-up", "Previous match  Shift+Enter", self.total_matches > 0, false) {
            step = Some(true);
        }
        x += BTN + 2;
        if ui.icon_button(Rect::new(x, y, BTN, BTN), "chevron-down", "Next match  Enter", self.total_matches > 0, false) {
            step = Some(false);
        }
        x += BTN + 6;
        if status_w > 0 {
            ui.canvas.label(Rect::new(x, y, status_w, FIELD_H), &status, Font::Small, t.muted);
        }
        close |= ui.icon_button(Rect::new(bar.right() - pad - BTN, y, BTN, BTN), "close", "Close  Esc", true, false);
        let changed_query = changed && intercepted.is_none();
        (changed_query, step, close)
    }

    pub fn draw_highlights(&self, ui: &mut Ui, page: usize, size: (f32, f32), page_r: Rect, scale: f32, turns: u8) {
        if !self.open {
            return;
        }
        let Some(list) = self.pages.get(&page) else { return };
        for (i, m) in list.iter().enumerate() {
            let (color, alpha) = if self.current == Some((page, i)) { (0xFF_A733, 150) } else { (0xFF_E58A, 110) };
            for &pl in &m.rects {
                let r = place_to_rect(size, page_r, scale, turns, pl);
                ui.canvas.round_alpha(r, 2, color, alpha);
            }
        }
    }
}

fn is_earlier_circular(a: usize, b: usize, start: usize) -> bool {
    let da = if a >= start { a - start } else { (usize::MAX / 2).saturating_add(a) };
    let db = if b >= start { b - start } else { (usize::MAX / 2).saturating_add(b) };
    da < db
}

fn normalize_query(q: &str) -> Vec<char> {
    let mut out = Vec::new();
    let mut last_sp = false;
    for ch in q.chars() {
        if ch.is_whitespace() {
            if !last_sp && !out.is_empty() {
                out.push(' ');
                last_sp = true;
            }
        } else {
            last_sp = false;
            for lc in ch.to_lowercase() {
                out.push(lc);
            }
        }
    }
    if out.last() == Some(&' ') {
        out.pop();
    }
    out
}

/// Finds matches in `text` (collapsing runs of whitespace to single spaces, case-folding with
/// `char::to_lowercase`) and merges each matched line into one rectangle.
fn find_in_page(text: &[char], places: &[Place], needle: &[char], limit: usize) -> Vec<Vec<Place>> {
    if needle.is_empty() || limit == 0 || text.is_empty() || text.len() != places.len() {
        return Vec::new();
    }
    // Build folded stream mapping each folded char back to its original character index.
    let mut folded: Vec<char> = Vec::with_capacity(text.len());
    let mut src_idx: Vec<usize> = Vec::with_capacity(text.len());
    let mut last_sp = false;
    for (i, &ch) in text.iter().enumerate() {
        if ch.is_whitespace() {
            if !last_sp {
                folded.push(' ');
                src_idx.push(i);
                last_sp = true;
            }
        } else {
            last_sp = false;
            for lc in ch.to_lowercase() {
                folded.push(lc);
                src_idx.push(i);
            }
        }
    }
    if folded.len() < needle.len() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut pos = 0usize;
    let end_lim = folded.len() - needle.len();
    while pos <= end_lim && out.len() < limit {
        if folded[pos..pos + needle.len()] == *needle {
            let start = src_idx[pos];
            let end = src_idx[pos + needle.len() - 1];
            out.push(merge_line_places(&text[start..=end], &places[start..=end]));
            pos += needle.len().max(1);
        } else {
            pos += 1;
        }
    }
    out
}

pub fn merge_line_places(chars: &[char], places: &[Place]) -> Vec<Place> {
    let mut rects = Vec::new();
    let mut cur: Option<Place> = None;
    for (&ch, &p) in chars.iter().zip(places.iter()) {
        if ch == '\n' {
            if let Some(c) = cur.take() {
                rects.push(c);
            }
            continue;
        }
        if p.x1 <= p.x0 && p.y1 <= p.y0 {
            continue;
        }
        cur = match cur {
            None => Some(p),
            Some(c) => {
                let h = (c.y1 - c.y0).max(p.y1 - p.y0).max(1.0);
                let same_band = (p.y0 - c.y0).abs() <= h * 0.6 && (p.y1 - c.y1).abs() <= h * 0.6;
                if same_band {
                    Some(Place { x0: c.x0.min(p.x0), y0: c.y0.min(p.y0), x1: c.x1.max(p.x1), y1: c.y1.max(p.y1) })
                } else {
                    rects.push(c);
                    Some(p)
                }
            }
        };
    }
    if let Some(c) = cur {
        rects.push(c);
    }
    rects
}
