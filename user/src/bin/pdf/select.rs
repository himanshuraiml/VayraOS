//! Multi-page text selection (drag, double/triple click, Shift+click, Ctrl+A, Ctrl+C).

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;
use vayra_user::gfx::Rect;
use vayra_user::pdf::{LookData, Place};
use vayra_user::ui::Ui;

use crate::coords::place_to_rect;
use crate::find::merge_line_places;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct TextPos {
    pub page: usize,
    pub index: usize,
}

pub struct Selection {
    /// Character index where the current drag or Shift+click started (kept inclusive in both directions).
    start: TextPos,
    /// Last single click position so Shift+click without an active range starts there.
    last_click: Option<TextPos>,
    pub anchor: TextPos,
    pub focus: TextPos,
    pub dragging: bool,
    /// Snapshot of selected text from pages that have since been evicted from the cache.
    snapshot: BTreeMap<usize, Vec<char>>,
}

impl Default for Selection {
    fn default() -> Self {
        Self::new()
    }
}

impl Selection {
    pub fn new() -> Self {
        let zero = TextPos { page: 0, index: 0 };
        Self { start: zero, last_click: None, anchor: zero, focus: zero, dragging: false, snapshot: BTreeMap::new() }
    }

    pub fn has_range(&self) -> bool {
        self.anchor != self.focus || self.dragging
    }

    pub fn has_snapshot(&self, page: usize) -> bool {
        self.snapshot.contains_key(&page)
    }

    pub fn clear(&mut self) {
        let zero = TextPos { page: 0, index: 0 };
        self.start = zero;
        self.anchor = zero;
        self.focus = zero;
        self.dragging = false;
        self.snapshot.clear();
    }

    pub fn begin_drag(&mut self, page: usize, idx: usize) {
        self.snapshot.clear();
        let pos = TextPos { page, index: idx };
        self.start = pos;
        self.last_click = Some(pos);
        self.anchor = pos;
        self.focus = TextPos { page, index: idx.saturating_add(1) };
        self.dragging = true;
    }

    pub fn shift_click(&mut self, page: usize, idx: usize) {
        let pos = TextPos { page, index: idx };
        let base = if self.has_range() { self.start } else { self.last_click.unwrap_or(pos) };
        self.snapshot.clear();
        self.start = base;
        self.last_click = Some(base);
        self.dragging = true;
        self.extend_to(page, idx);
    }

    pub fn extend_to(&mut self, page: usize, idx: usize) {
        let cur = TextPos { page, index: idx };
        if cur >= self.start {
            self.anchor = self.start;
            self.focus = TextPos { page, index: idx.saturating_add(1) };
        } else {
            self.anchor = TextPos { page: self.start.page, index: self.start.index.saturating_add(1) };
            self.focus = cur;
        }
    }

    pub fn select_range(&mut self, page: usize, start: usize, end: usize) {
        self.snapshot.clear();
        let s = TextPos { page, index: start };
        self.start = s;
        self.last_click = Some(s);
        self.anchor = s;
        self.focus = TextPos { page, index: end };
        self.dragging = false;
    }

    pub fn ordered(&self) -> (TextPos, TextPos) {
        if self.anchor <= self.focus { (self.anchor, self.focus) } else { (self.focus, self.anchor) }
    }

    /// Saves a page's text before it leaves the look cache if it overlaps the active selection.
    pub fn keep_if_needed(&mut self, look: &LookData) {
        if !self.has_range() {
            return;
        }
        let (a, b) = self.ordered();
        if look.page >= a.page && look.page <= b.page && !self.snapshot.contains_key(&look.page) {
            let total: usize = self.snapshot.values().map(Vec::len).sum();
            if total.saturating_add(look.text.len()) <= 250_000 {
                self.snapshot.insert(look.page, look.text.clone());
            }
        }
    }

    pub fn select_all_page(&mut self, page: usize, text_len: usize) {
        if text_len == 0 {
            self.clear();
            return;
        }
        self.select_range(page, 0, text_len);
    }

    pub fn copy_text<'a>(&self, mut look: impl FnMut(usize) -> Option<&'a LookData>) -> Option<String> {
        let (a, b) = self.ordered();
        if a == b {
            return None;
        }
        let mut out = String::new();
        for p in a.page..=b.page {
            let chars: &[char] = if let Some(l) = look(p) {
                &l.text
            } else if let Some(s) = self.snapshot.get(&p) {
                s
            } else {
                continue;
            };
            let start = if p == a.page { a.index.min(chars.len()) } else { 0 };
            let end = if p == b.page { b.index.min(chars.len()) } else { chars.len() };
            if p > a.page && !out.is_empty() && !out.ends_with('\n') {
                out.push('\n');
            }
            for &ch in &chars[start..end] {
                out.push(ch);
            }
        }
        (!out.is_empty()).then_some(out)
    }

    pub fn draw(&self, ui: &mut Ui, look: &LookData, size: (f32, f32), page_r: Rect, scale: f32, turns: u8) {
        let (a, b) = self.ordered();
        if a == b || look.page < a.page || look.page > b.page || look.text.is_empty() {
            return;
        }
        let start = if look.page == a.page { a.index.min(look.text.len()) } else { 0 };
        let end = if look.page == b.page { b.index.min(look.text.len()) } else { look.text.len() };
        if start >= end {
            return;
        }
        let rects = merge_line_places(&look.text[start..end], &look.places[start..end]);
        for pl in rects {
            let r = place_to_rect(size, page_r, scale, turns, pl);
            ui.canvas.round_alpha(r, 2, ui.theme.accent, 85);
        }
    }
}

/// Finds the character index closest to unrotated page point `(px, py)` if inside or near text.
pub fn hit_char(places: &[Place], text: &[char], px: f32, py: f32, strict: bool) -> Option<usize> {
    let mut best: Option<(usize, f32)> = None;
    for (i, (&p, &ch)) in places.iter().zip(text.iter()).enumerate() {
        if ch == '\n' || (p.x1 <= p.x0 && p.y1 <= p.y0) {
            continue;
        }
        let pad = if strict { 2.0 } else { 10.0 };
        if px >= p.x0 - pad && px <= p.x1 + pad && py >= p.y0 - pad && py <= p.y1 + pad {
            let cx = (p.x0 + p.x1) * 0.5;
            let cy = (p.y0 + p.y1) * 0.5;
            let d = (px - cx) * (px - cx) + (py - cy) * (py - cy);
            if best.is_none_or(|(_, bd)| d < bd) {
                best = Some((i, d));
            }
        }
    }
    best.map(|(i, _)| i)
}

/// Expands an index to the enclosing word (`double click`).
pub fn word_bounds(text: &[char], idx: usize) -> (usize, usize) {
    if text.is_empty() {
        return (0, 0);
    }
    let idx = idx.min(text.len() - 1);
    let is_word = |c: char| !c.is_whitespace();
    if !is_word(text[idx]) {
        return (idx, idx + 1);
    }
    let mut start = idx;
    while start > 0 && is_word(text[start - 1]) {
        start -= 1;
    }
    let mut end = idx + 1;
    while end < text.len() && is_word(text[end]) {
        end += 1;
    }
    (start, end)
}

/// Expands an index to the enclosing line (`triple click`).
pub fn line_bounds(text: &[char], idx: usize) -> (usize, usize) {
    if text.is_empty() {
        return (0, 0);
    }
    let idx = idx.min(text.len() - 1);
    let mut start = idx;
    while start > 0 && text[start - 1] != '\n' {
        start -= 1;
    }
    let mut end = idx;
    while end < text.len() && text[end] != '\n' {
        end += 1;
    }
    (start, end)
}
