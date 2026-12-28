//! The text of a page in one piece: for searching in it, and for selecting and copying.

use alloc::string::String;
use alloc::vec::Vec;
use core::ops::Range;

use crate::{Item, Measure, Page};

/// So many are found at most.
const MAX_FOUND: usize = 5000;

/// Where the text of an item begins in [`PageText::text`].
struct Part {
    at: usize,
    len: usize,
    item: usize,
}

#[derive(Default)]
pub struct PageText {
    text: String,
    parts: Vec<Part>,
}

fn same(a: char, b: char) -> bool {
    let fold = |c: char| if c.is_whitespace() { ' ' } else { c.to_lowercase().next().unwrap_or(c) };
    a == b || fold(a) == fold(b)
}

impl PageText {
    pub fn new(page: &Page) -> Self {
        let mut out = Self::default();
        let mut last: Option<(u32, i32)> = None;
        for (item, i) in page.items.iter().enumerate() {
            // Signs in front of the points of a list have no line.
            let Item::Text { text, y, line, breaks, .. } = i else { continue };
            if *line == 0 {
                continue;
            }
            match last {
                None => {}
                Some((l, _)) if l == *line => {}
                Some((_, above)) if above == *y => out.text.push('\t'),
                Some(_) if *breaks == 0 => {
                    if !out.text.ends_with(' ') {
                        out.text.push(' ');
                    }
                }
                Some(_) => (0..*breaks).for_each(|_| out.text.push('\n')),
            }
            last = Some((*line, *y));
            out.parts.push(Part { at: out.text.len(), len: text.len(), item });
            out.text.push_str(text);
        }
        out
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    /// Everywhere that it is, no matter in which case or how the words are separated.
    pub fn find(&self, what: &str) -> Vec<Range<usize>> {
        let what: Vec<char> = what.trim().chars().collect();
        let mut found: Vec<Range<usize>> = Vec::new();
        let Some((first, rest)) = what.split_first() else { return found };
        let mut from = 0;
        while let Some((at, c)) = self.text[from..].char_indices().find(|(_, c)| same(*c, *first)) {
            let start = from + at;
            let mut left = self.text[start..].char_indices().skip(1);
            let end = rest.iter().try_fold(start + c.len_utf8(), |_, w| {
                left.next().filter(|(_, c)| same(*c, *w)).map(|(i, c)| start + i + c.len_utf8())
            });
            from = end.unwrap_or(start + c.len_utf8());
            if let Some(end) = end {
                found.push(start..end);
                if found.len() >= MAX_FOUND {
                    break;
                }
            }
        }
        found
    }

    /// The items in a range, and which bytes of the text of each.
    pub fn pieces(&self, range: Range<usize>) -> Vec<(usize, Range<usize>)> {
        let first = self.parts.partition_point(|p| p.at <= range.start).saturating_sub(1);
        let mut out = Vec::new();
        for p in self.parts[first.min(self.parts.len())..].iter().take_while(|p| p.at < range.end) {
            let (from, to) = (range.start.max(p.at) - p.at, range.end.min(p.at + p.len) - p.at);
            if from < to {
                out.push((p.item, from..to));
            }
        }
        out
    }

    /// The place in the text that is nearest to a point of the page.
    pub fn at(&self, page: &Page, measure: &dyn Measure, x: i32, y: i32) -> Option<usize> {
        let far = |v: i32, from: i32, to: i32| (from - v).max(v - to).max(0);
        let nearest = self.parts.iter().min_by_key(|p| match &page.items[p.item] {
            Item::Text { x: left, y: stand, w, font, .. } => {
                let size = font.size as i32;
                (far(y, stand - size, stand + size * 3 / 10), far(x, *left, left + w))
            }
            _ => (i32::MAX, 0),
        })?;
        let Item::Text { x: left, text, font, .. } = &page.items[nearest.item] else { return None };
        let mut before = 0;
        for (i, c) in text.char_indices() {
            let after = measure.width(&text[..i + c.len_utf8()], *font);
            if x - left < (before + after) / 2 {
                return Some(nearest.at + i);
            }
            before = after;
        }
        Some(nearest.at + text.len())
    }

    /// Whether there is text at a point, and not only near it.
    pub fn is_on(&self, page: &Page, x: i32, y: i32) -> bool {
        self.parts.iter().any(|p| match &page.items[p.item] {
            Item::Text { x: left, y: stand, w, font, .. } => {
                let size = font.size as i32;
                (*left..left + w).contains(&x) && (stand - size..stand + size * 3 / 10).contains(&y)
            }
            _ => false,
        })
    }

    /// The word around a place.
    pub fn word(&self, at: usize) -> Range<usize> {
        let is_part = |c: char| c.is_alphanumeric() || c == '_' || c == '\'' || ('\u{900}'..='\u{97F}').contains(&c);
        self.around(at, &|c| !is_part(c))
    }

    /// The paragraph around a place.
    pub fn paragraph(&self, at: usize) -> Range<usize> {
        self.around(at, &|c| c == '\n' || c == '\t')
    }

    fn around(&self, at: usize, ends: &dyn Fn(char) -> bool) -> Range<usize> {
        let at = at.min(self.text.len());
        let start = self.text[..at].char_indices().rev().find(|(_, c)| ends(*c)).map_or(0, |(i, c)| i + c.len_utf8());
        let end = self.text[at..].find(ends).map_or(self.text.len(), |i| at + i);
        start..end
    }
}
