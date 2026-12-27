//! Where everything on a page goes. Elements that a page places by hand (`position`) stay in
//! the normal flow. No size from a page is trusted: sums stay far below what overflows.

use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::mem;

use crate::html::Document;
use crate::style::{is_field, Align, Display, Length, Marker, Style, Styles, Track, Vertical};
use crate::{Font, Measure};

const MAX_ITEMS: usize = 200_000;
const MAX_COLUMNS: usize = 200;
const MAX_FLOATS: usize = 100;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }

    /// The smallest one around both.
    pub fn around(&self, o: Self) -> Self {
        let (x, y) = (self.x.min(o.x), self.y.min(o.y));
        Self { x, y, w: (self.x + self.w).max(o.x + o.w) - x, h: (self.y + self.h).max(o.y + o.h) - y }
    }
}

/// Something to draw, in this order. Colours are `0xAARRGGBB`.
#[derive(Debug, Clone, PartialEq)]
pub enum Item {
    Fill { rect: Rect, color: u32, radius: i32 },
    Outline { rect: Rect, color: u32, width: i32, radius: i32 },
    /// `y` is where the letters stand.
    Text { x: i32, y: i32, w: i32, text: String, font: Font, color: u32, underline: bool, strike: bool },
    Image { node: usize, rect: Rect },
    /// An input, a list to choose from or a text area.
    Field { node: usize, rect: Rect, font: Font },
    /// Not drawn: pressing here follows or presses `node`.
    Link { node: usize, rect: Rect },
    /// Not drawn: the place of something with a name.
    Anchor { node: usize, y: i32 },
    /// Not drawn: where an element is, or a part of its text. Only for pages with scripts.
    Box { node: usize, rect: Rect },
}

#[derive(Debug, Default)]
pub struct Page {
    pub width: i32,
    pub height: i32,
    pub background: u32,
    pub items: Vec<Item>,
}

impl Page {
    pub fn link_at(&self, x: i32, y: i32) -> Option<usize> {
        self.items.iter().rev().find_map(|i| match i {
            Item::Link { node, rect } | Item::Field { node, rect, .. } if rect.contains(x, y) => Some(*node),
            _ => None,
        })
    }

    /// The innermost element there, if the page was laid out with boxes.
    pub fn node_at(&self, x: i32, y: i32) -> Option<usize> {
        let mut best: Option<(i64, usize)> = None;
        for item in &self.items {
            let (Item::Box { node, rect } | Item::Image { node, rect } | Item::Field { node, rect, .. }) = item else { continue };
            let size = rect.w as i64 * rect.h as i64;
            if rect.contains(x, y) && best.is_none_or(|b| size <= b.0) {
                best = Some((size, *node));
            }
        }
        best.map(|b| b.1)
    }

    /// The place of each element that has one: around all its parts.
    pub fn boxes(&self, doc: &Document) -> BTreeMap<usize, Rect> {
        let mut out: BTreeMap<usize, Rect> = BTreeMap::new();
        for item in &self.items {
            if let Item::Box { node, rect } | Item::Image { node, rect } | Item::Field { node, rect, .. } = item {
                out.entry(*node).and_modify(|r| *r = r.around(*rect)).or_insert(*rect);
            }
        }
        // Those within a line have no box of their own around what is in them.
        let own: Vec<bool> = (0..doc.nodes.len()).map(|n| n == 0 || out.contains_key(&n)).collect();
        for n in (1..doc.nodes.len()).rev() {
            let above = doc.nodes[n].parent;
            if let Some(r) = out.get(&n).copied().filter(|_| !own[above]) {
                out.entry(above).and_modify(|o| *o = o.around(r)).or_insert(r);
            }
        }
        out
    }

    /// Where `#name` is.
    pub fn anchor(&self, doc: &Document, name: &str) -> Option<i32> {
        self.items.iter().find_map(|i| match i {
            Item::Anchor { node, y } if doc.attr(*node, "id") == Some(name) || doc.attr(*node, "name") == Some(name) => Some(*y),
            _ => None,
        })
    }
}

/// Margins that meet become one: the largest, less the most negative.
#[derive(Clone, Copy, Default)]
struct Margin(i32, i32);

impl Margin {
    fn add(&mut self, m: i32) {
        *self = Self(self.0.max(m), self.1.min(m));
    }

    fn take(&mut self) -> i32 {
        let m = mem::take(self);
        m.0 + m.1
    }
}

enum Kind {
    Text { node: usize, text: String },
    Items(Vec<Item>),
    Open(usize),
    Close(usize),
}

struct Piece {
    kind: Kind,
    w: i32,
    h: i32,
    /// From the top to where the line stands; only for `Items`.
    ascent: i32,
    /// Whose style counts.
    node: usize,
    link: Option<usize>,
}

/// The line being filled.
#[derive(Default)]
struct Line {
    pieces: Vec<Piece>,
    w: i32,
    /// Where it starts and how much fits, once there is something in it.
    place: Option<(i32, i32)>,
    /// The last one was a space.
    spaced: bool,
    /// There was a space that is not in a piece yet.
    pending: bool,
    /// The last place to break: pieces before it, and bytes in the last of these.
    split: Option<(usize, usize)>,
    /// What was open when it started.
    open: Vec<usize>,
}

/// Where the next thing goes. A new one starts in each box that is separate from its
/// surroundings, such as a table cell.
struct Flow {
    x: i32,
    width: i32,
    y: i32,
    margin: Margin,
    /// The first place where something was put.
    first: Option<i32>,
    floats: Vec<(Rect, bool)>,
    line: Line,
    /// The block whose lines these are.
    node: usize,
    /// Where the last line stands.
    baseline: Option<i32>,
    marker: Option<String>,
}

impl Flow {
    fn new(x: i32, y: i32, width: i32, node: usize) -> Self {
        Self {
            x,
            width,
            y,
            margin: Margin::default(),
            first: None,
            floats: Vec::new(),
            line: Line::default(),
            node,
            baseline: None,
            marker: None,
        }
    }

    fn commit(&mut self) {
        self.y += self.margin.take();
        self.first.get_or_insert(self.y);
    }

    /// The free part between floats at a height.
    fn band(&self, y: i32) -> (i32, i32) {
        let (mut from, mut to) = (self.x, self.x + self.width);
        for (r, right) in self.floats.iter().filter(|f| y >= f.0.y && y < f.0.y + f.0.h) {
            if *right {
                to = to.min(r.x);
            } else {
                from = from.max(r.x + r.w);
            }
        }
        (from, (to - from).max(0))
    }

    /// The next end of a float below `y`.
    fn below(&self, y: i32) -> Option<i32> {
        self.floats.iter().map(|f| f.0.y + f.0.h).filter(|end| *end > y).min()
    }

    /// The first height from `y` on with this much room.
    fn room(&self, mut y: i32, w: i32) -> i32 {
        while self.band(y).1 < w {
            let Some(next) = self.below(y) else { break };
            y = next;
        }
        y
    }
}

/// A box that has been laid out.
#[derive(Clone, Copy, Default)]
struct Placed {
    rect: Rect,
    /// Its background and borders are the items from here on.
    at: usize,
    node: usize,
    /// After these comes the area of the link that it is in.
    pressed: bool,
}

struct Layout<'a> {
    doc: &'a Document,
    styles: &'a Styles,
    images: &'a BTreeMap<usize, (i32, i32)>,
    measure: &'a dyn Measure,
    items: Vec<Item>,
    flow: Flow,
    link: Option<usize>,
    /// The outer width that the next block must have.
    forced: Option<i32>,
    page_width: i32,
    /// Least and best outer width of elements, once known.
    extents: BTreeMap<usize, (i32, i32)>,
    boxes: bool,
}

/// Widths of content while adding it up.
#[derive(Default)]
struct Run {
    min: i32,
    max: i32,
    word: i32,
    line: i32,
    space: i32,
}

impl Run {
    fn end_word(&mut self) {
        self.min = self.min.max(self.word);
        self.word = 0;
    }

    fn end_line(&mut self) {
        self.end_word();
        self.max = self.max.max(self.line);
        (self.line, self.space) = (0, 0);
    }

    fn add(&mut self, w: i32) {
        self.word += w;
        self.line = (self.line + self.space + w).min(1_000_000);
        self.space = 0;
    }
}

/// `images` has the sizes of those that have arrived.
pub fn layout(doc: &Document, styles: &Styles, images: &BTreeMap<usize, (i32, i32)>, measure: &dyn Measure, width: i32) -> Page {
    layout_with(doc, styles, images, measure, width, false)
}

/// `boxes`: also says where each element is.
pub fn layout_with(doc: &Document, styles: &Styles, images: &BTreeMap<usize, (i32, i32)>, measure: &dyn Measure, width: i32, boxes: bool) -> Page {
    let flow = Flow::new(0, 0, width, 0);
    let (items, extents) = (Vec::new(), BTreeMap::new());
    let mut l = Layout { doc, styles, images, measure, items, flow, link: None, forced: None, page_width: width, extents, boxes };
    l.children(0);
    l.finish();
    let mut page = Page { width, height: l.flow.y, background: 0, items: l.items };
    let grounds = ["html", "body"].map(|t| doc.find(t).map_or(0, |n| styles.of(doc, n).background));
    page.background = if grounds[0] >> 24 != 0 { grounds[0] } else { grounds[1] };
    for item in &page.items {
        let (right, bottom) = match item {
            Item::Fill { rect, .. } | Item::Outline { rect, .. } | Item::Image { rect, .. } | Item::Field { rect, .. } => {
                (rect.x + rect.w, rect.y + rect.h)
            }
            Item::Text { x, y, w, .. } => (x + w, *y),
            _ => continue,
        };
        page.width = page.width.max(right).min(20_000);
        page.height = page.height.max(bottom);
    }
    page
}

fn is_replaced(doc: &Document, n: usize) -> bool {
    match doc.tag(n) {
        "img" | "svg" | "textarea" | "select" | "meter" | "progress" => true,
        "input" => is_field(doc, n),
        _ => false,
    }
}

fn shift(items: &mut [Item], dx: i32, dy: i32) {
    for item in items {
        match item {
            Item::Fill { rect, .. }
            | Item::Outline { rect, .. }
            | Item::Image { rect, .. }
            | Item::Field { rect, .. }
            | Item::Link { rect, .. }
            | Item::Box { rect, .. } => (rect.x, rect.y) = (rect.x + dx, rect.y + dy),
            Item::Text { x, y, .. } => (*x, *y) = (*x + dx, *y + dy),
            Item::Anchor { y, .. } => *y += dy,
        }
    }
}

/// Background and borders. How many items it gives depends only on the style.
fn decoration(s: &Style, r: Rect) -> Vec<Item> {
    let mut out = Vec::new();
    if s.hidden {
        return out;
    }
    let radius = s.radius.min(r.w / 2).min(r.h / 2).max(0);
    if s.background >> 24 != 0 {
        out.push(Item::Fill { rect: r, color: s.background, radius });
    }
    let [t, right, b, l] = s.border;
    let same = s.border == [t; 4] && s.border_color == [s.border_color[0]; 4];
    if same {
        if t > 0 && s.border_color[0] >> 24 != 0 {
            out.push(Item::Outline { rect: r, color: s.border_color[0], width: t, radius });
        }
        return out;
    }
    let sides = [
        Rect { h: t, ..r },
        Rect { x: r.x + r.w - right, w: right, ..r },
        Rect { y: r.y + r.h - b, h: b, ..r },
        Rect { w: l, ..r },
    ];
    for i in 0..4 {
        if s.border[i] > 0 && s.border_color[i] >> 24 != 0 {
            out.push(Item::Fill { rect: sides[i], color: s.border_color[i], radius: 0 });
        }
    }
    out
}

fn ascent(font: Font) -> i32 {
    (font.size as i32 * 905 + 500) / 1000
}

fn descent(font: Font) -> i32 {
    (font.size as i32 * 212 + 500) / 1000
}

fn marker(kind: Marker, number: i32) -> String {
    match kind {
        Marker::None => String::new(),
        Marker::Disc => "\u{2022}".into(),
        Marker::Circle => "\u{25E6}".into(),
        Marker::Square => "\u{25AA}".into(),
        Marker::Letter(upper) if (1..=26).contains(&number) => {
            let first = if upper { b'A' } else { b'a' };
            alloc::format!("{}.", (first + number as u8 - 1) as char)
        }
        Marker::Roman(upper) if (1..4000).contains(&number) => {
            let signs = [
                (1000, "m"), (900, "cm"), (500, "d"), (400, "cd"), (100, "c"), (90, "xc"), (50, "l"), (40, "xl"),
                (10, "x"), (9, "ix"), (5, "v"), (4, "iv"), (1, "i"),
            ];
            let (mut n, mut out) = (number, String::new());
            for (value, sign) in signs {
                while n >= value {
                    out.push_str(sign);
                    n -= value;
                }
            }
            out.push('.');
            if upper { out.to_ascii_uppercase() } else { out }
        }
        _ => alloc::format!("{number}."),
    }
}

/// Shares `free` out by weight; the last with a weight gets what rounding leaves.
fn share(free: i32, weights: &[f32]) -> Vec<i32> {
    let sum: f32 = weights.iter().sum();
    let mut left = free;
    let last = weights.iter().rposition(|w| *w > 0.0);
    let part = |(i, w): (usize, &f32)| {
        let n = if Some(i) == last { left } else { (free as f32 * w / sum.max(0.0001)) as i32 };
        let n = if *w > 0.0 { n } else { 0 };
        left -= n;
        n
    };
    weights.iter().enumerate().map(part).collect()
}

impl<'a> Layout<'a> {
    fn style(&self, n: usize) -> &'a Style {
        self.styles.of(self.doc, n)
    }

    fn shown(&self, n: usize) -> impl Iterator<Item = usize> + 'a {
        let (doc, styles) = (self.doc, self.styles);
        doc.nodes[n].children.iter().copied().filter(move |c| doc.is_text(*c) || styles.of(doc, *c).display != Display::None)
    }

    fn children(&mut self, n: usize) {
        if let Some(text) = self.styles.text(n, false) {
            self.text(n, text);
        }
        for c in self.shown(n) {
            self.child(c);
        }
        if let Some(text) = self.styles.text(n, true) {
            self.text(n, text);
        }
    }

    fn child(&mut self, n: usize) {
        if self.items.len() > MAX_ITEMS {
            return;
        }
        if self.doc.is_text(n) {
            return self.text(n, &self.doc.nodes[n].text);
        }
        let outer = self.link;
        let doc = self.doc;
        match doc.tag(n) {
            "a" if doc.attr(n, "href").is_some() => self.link = Some(n),
            "button" | "summary" => self.link = Some(n),
            "input" if !is_field(doc, n) => self.link = Some(n),
            _ => {}
        }
        let s = self.style(n);
        if !matches!(s.display, Display::Inline | Display::InlineBlock) && s.float.is_none() {
            self.finish_line();
        }
        if doc.attr(n, "id").is_some() || doc.tag(n) == "a" && doc.attr(n, "name").is_some() {
            self.items.push(Item::Anchor { node: n, y: self.flow.y });
        }
        match (s.display, s.float) {
            (Display::None, _) => {}
            (_, Some(right)) if self.flow.floats.len() < MAX_FLOATS => self.float(n, right),
            (Display::Inline, _) => self.inline(n),
            (Display::InlineBlock, _) => self.inline_block(n),
            _ => drop(self.block(n)),
        }
        self.link = outer;
    }

    // Lines.

    fn text(&mut self, n: usize, text: &str) {
        let s = self.style(n);
        let text = match s.upper {
            Some(true) => &text.to_uppercase(),
            Some(false) => &text.to_lowercase(),
            None => text,
        };
        for (i, line) in text.split('\n').enumerate() {
            if i > 0 {
                if s.keep_lines { self.end_line() } else { self.space(n) }
            }
            if s.keep_spaces {
                for word in line.split_inclusive(' ') {
                    let word = word.trim_end_matches('\r').replace('\t', "        ");
                    if !word.is_empty() {
                        self.word(n, &word);
                        self.flow.line.spaced = false;
                    }
                    if s.wrap && word.ends_with(' ') {
                        self.mark_split();
                    }
                }
                continue;
            }
            for (i, word) in line.split(|c: char| c.is_ascii_whitespace()).enumerate() {
                if i > 0 {
                    self.space(n);
                }
                if !word.is_empty() {
                    self.word(n, word);
                }
            }
        }
    }

    /// The line may end here.
    fn mark_split(&mut self) {
        let line = &mut self.flow.line;
        let bytes = match line.pieces.last() {
            Some(Piece { kind: Kind::Text { text, .. }, .. }) => text.len(),
            _ => 0,
        };
        line.split = Some((line.pieces.len(), bytes));
    }

    fn space(&mut self, n: usize) {
        let s = self.style(n);
        if self.flow.line.place.is_none() || self.flow.line.spaced {
            return;
        }
        let last = self.flow.line.pieces.last_mut().filter(|p| p.node == n);
        if let Some(Piece { kind: Kind::Text { text, .. }, w, .. }) = last {
            let width = self.measure.width(" ", s.font);
            text.push(' ');
            *w += width;
            self.flow.line.w += width;
        } else {
            self.flow.line.pending = true;
        }
        self.flow.line.spaced = true;
        if s.wrap {
            self.mark_split();
        }
    }

    /// Opens a line if none is open: how much fits in it.
    fn open_line(&mut self) -> i32 {
        if let Some((_, room)) = self.flow.line.place {
            return room;
        }
        self.flow.commit();
        let place = self.flow.band(self.flow.y);
        self.flow.line.place = Some(place);
        place.1
    }

    /// Makes room for a piece of this width.
    fn make_room(&mut self, w: i32, may_break: bool) {
        let room = self.open_line();
        let has_content = |l: &Line| l.pieces.iter().any(|p| matches!(p.kind, Kind::Text { .. } | Kind::Items(_)));
        if self.flow.line.w + w <= room {
            return;
        }
        if has_content(&self.flow.line) {
            let Some((pieces, bytes)) = self.flow.line.split.take() else {
                if may_break {
                    self.finish_line();
                    self.make_room(w, may_break);
                }
                return;
            };
            // What follows the last space moves to the next line.
            let line = &mut self.flow.line;
            let mut rest = line.pieces.split_off(pieces);
            if let Some(Piece { kind: Kind::Text { text, node }, w, link, h, .. }) = line.pieces.last_mut() {
                if bytes < text.len() {
                    let (node, tail) = (*node, text.split_off(bytes));
                    let width = self.measure.width(&tail, self.styles.of(self.doc, node).font);
                    *w -= width;
                    let kind = Kind::Text { node, text: tail };
                    rest.insert(0, Piece { kind, w: width, h: *h, ascent: 0, node, link: *link });
                }
            }
            let (pending, moved) = (mem::take(&mut line.pending), !rest.is_empty());
            self.finish_line();
            self.open_line();
            let line = &mut self.flow.line;
            line.w += rest.iter().map(|p| p.w).sum::<i32>();
            line.pieces.extend(rest);
            line.pending = pending && moved && has_content(line);
            return self.make_room(w, may_break);
        }
        // Nothing in it yet: perhaps there is more room below a float.
        let y = self.flow.room(self.flow.y, w.min(self.flow.width));
        if y > self.flow.y {
            self.flow.y = y;
            self.flow.line.place = Some(self.flow.band(y));
        }
    }

    fn word(&mut self, n: usize, word: &str) {
        let s = self.style(n);
        let mut word = word;
        let mut w = self.measure.width(word, s.font);
        self.make_room(w, s.wrap);
        // Longer than most of the page: broken anywhere, so that nothing is lost on narrow
        // screens. In narrow columns words stay whole.
        while s.wrap && w > self.page_width * 3 / 4 {
            let room = self.open_line() - self.flow.line.w;
            if w <= room || word.chars().nth(1).is_none() {
                break;
            }
            let (mut end, mut used) = (0, 0);
            for c in word.chars() {
                used += self.measure.width(c.encode_utf8(&mut [0; 4]), s.font);
                if used > room && end > 0 {
                    break;
                }
                end += c.len_utf8();
            }
            if end >= word.len() {
                break;
            }
            self.add_text(n, &word[..end], self.measure.width(&word[..end], s.font));
            self.finish_line();
            word = &word[end..];
            w = self.measure.width(word, s.font);
        }
        self.open_line();
        self.add_text(n, word, w);
    }

    fn add_text(&mut self, n: usize, word: &str, mut w: i32) {
        let s = self.style(n);
        let line = &mut self.flow.line;
        line.spaced = false;
        let pending = mem::take(&mut line.pending);
        let mut text = String::new();
        if pending {
            text.push(' ');
            w += self.measure.width(" ", s.font);
        }
        line.w += w;
        match line.pieces.last_mut() {
            Some(Piece { kind: Kind::Text { node, text }, w: whole, .. }) if *node == n && !pending => {
                text.push_str(word);
                *whole += w;
            }
            _ => {
                text.push_str(word);
                let kind = Kind::Text { node: n, text };
                line.pieces.push(Piece { kind, w, h: 0, ascent: 0, node: n, link: self.link });
            }
        }
    }

    fn mark(&mut self, kind: Kind, node: usize, w: i32) {
        self.flow.line.w += w;
        self.flow.line.pieces.push(Piece { kind, w, h: 0, ascent: 0, node, link: None });
    }

    fn inline(&mut self, n: usize) {
        if self.doc.tag(n) == "br" {
            return self.end_line();
        }
        if self.doc.tag(n) == "wbr" {
            return self.mark_split();
        }
        let s = self.style(n);
        let side = |i: usize| s.margin[i].of(self.flow.width).unwrap_or(0) + s.border[i] + s.padding[i].of(self.flow.width).unwrap_or(0);
        let (left, right) = (side(3), side(1));
        let marked = left != 0 || right != 0 || !decoration(s, Rect::default()).is_empty();
        if marked {
            self.mark(Kind::Open(n), n, left);
        }
        self.children(n);
        if marked {
            self.mark(Kind::Close(n), n, right);
        }
    }

    fn inline_block(&mut self, n: usize) {
        let (min, max) = self.extent(n);
        let s = self.style(n);
        let whole = self.flow.width;
        let wide = s.width.has_percent() || s.max_width.has_percent();
        let from = self.items.len();
        let margins = s.margin[1].of(whole).unwrap_or(0) + s.margin[3].of(whole).unwrap_or(0);
        let own = self.own_width(n, whole).filter(|_| wide);
        let outer = own.unwrap_or(max.min(whole).max(min)).max(margins);
        let (h, baseline) = self.boxed(n, 0, 0, whole.max(outer), Some(outer - margins));
        let items = self.items.split_off(from);
        let bottom = h - s.margin[2].of(whole).unwrap_or(0).min(h);
        let ascent = if is_replaced(self.doc, n) { bottom } else { baseline.unwrap_or(bottom) };
        let wrap = self.style(self.doc.nodes[n].parent).wrap;
        if wrap && self.flow.line.place.is_some() {
            self.mark_split();
        }
        let space = if self.flow.line.pending { self.measure.width(" ", s.font) } else { 0 };
        self.make_room(outer + space, wrap);
        let line = &mut self.flow.line;
        if mem::take(&mut line.pending) {
            line.w += space;
            line.pieces.push(Piece { kind: Kind::Items(Vec::new()), w: space, h: 0, ascent: 0, node: n, link: None });
        }
        line.w += outer;
        line.spaced = false;
        line.pieces.push(Piece { kind: Kind::Items(items), w: outer, h, ascent, node: n, link: self.link });
        if wrap {
            self.mark_split();
        }
    }

    /// A line end that the page asks for: also gives empty lines.
    fn end_line(&mut self) {
        if self.flow.line.place.is_some() {
            return self.finish_line();
        }
        self.finish_line();
        self.flow.commit();
        self.flow.y += self.style(self.flow.node).line();
    }

    /// Puts what is in the line at its place.
    fn finish_line(&mut self) {
        let next = Line { open: self.flow.line.open.clone(), ..Line::default() };
        let mut line = mem::replace(&mut self.flow.line, next);
        let has_content = line.pieces.iter().any(|p| matches!(p.kind, Kind::Text { .. } | Kind::Items(_)));
        let last = line.pieces.iter_mut().rev().find(|p| !matches!(p.kind, Kind::Open(_) | Kind::Close(_)));
        if let Some(Piece { kind: Kind::Text { text, node }, w, .. }) = last {
            let s = self.styles.of(self.doc, *node);
            if text.ends_with(' ') && !s.keep_spaces {
                text.pop();
                let width = self.measure.width(" ", s.font);
                *w -= width;
                line.w -= width;
            }
        }
        // Words were measured one by one: what is drawn together counts now.
        for p in &mut line.pieces {
            if let Kind::Text { node, text } = &p.kind {
                let w = self.measure.width(text, self.styles.of(self.doc, *node).font);
                line.w += w - p.w;
                p.w = w;
            }
        }
        let (left, room) = line.place.unwrap_or((self.flow.x, self.flow.width));
        let block = self.style(self.flow.node);

        // How far the line reaches above and below where the letters stand.
        let reach = |s: &Style| {
            let extra = s.line() - ascent(s.font) - descent(s.font);
            (ascent(s.font) + extra.div_euclid(2), descent(s.font) + extra - extra.div_euclid(2))
        };
        let raise = |n: usize| {
            let s = self.style(n);
            let size = s.font.size as i32;
            match s.vertical {
                Vertical::Super => size * 2 / 5,
                Vertical::Sub => -size / 5,
                _ => 0,
            }
        };
        let (mut above, mut below) = reach(block);
        let mut tall = 0;
        let places: Vec<i32> = line
            .pieces
            .iter()
            .map(|p| {
                let s = self.style(p.node);
                let up = match &p.kind {
                    Kind::Items(items) if items.is_empty() && p.h == 0 => return 0,
                    Kind::Items(_) => match s.vertical {
                        Vertical::Middle => p.h / 2 + block.font.size as i32 / 4,
                        Vertical::Top | Vertical::Bottom => {
                            tall = tall.max(p.h);
                            return 0;
                        }
                        _ => p.ascent + raise(p.node),
                    },
                    Kind::Text { .. } => {
                        // Text in `<sup>` has the style of that.
                        let up = raise(p.node);
                        let (a, b) = reach(s);
                        (above, below) = (above.max(a + up), below.max(b - up));
                        return up;
                    }
                    _ => return 0,
                };
                (above, below) = (above.max(up), below.max(p.h - up));
                up
            })
            .collect();
        below = below.max(tall - above);

        let top = self.flow.y;
        let stand = top + above;
        let free = (room - line.w).max(0);
        let mut x = left
            + match block.align {
                Align::Center => free / 2,
                Align::End => free,
                _ => 0,
            };
        if has_content {
            if let Some(text) = self.flow.marker.take() {
                let w = self.measure.width(&text, block.font);
                let (font, color) = (block.font, block.color);
                if !text.is_empty() && !block.hidden {
                    self.items.push(Item::Text { x: x - w - 8, y: stand, w, text, font, color, underline: false, strike: false });
                }
            }
        }

        // First the backgrounds of what is inline, then the content.
        let mut open: Vec<(usize, i32)> = line.open.iter().map(|n| (*n, x)).collect();
        let mut fills = Vec::new();
        let mut fill = |n: usize, from: i32, to: i32| {
            let s = self.style(n);
            let pad = |i: usize| s.padding[i].of(0).unwrap_or(0) + s.border[i];
            let y = stand - ascent(s.font) - pad(0) - 1;
            let h = ascent(s.font) + descent(s.font) + pad(0) + pad(2) + 2;
            if to > from && has_content {
                fills.push((n, Rect { x: from, y, w: to - from, h }));
            }
        };
        let mut at = x;
        for p in &line.pieces {
            match p.kind {
                Kind::Open(n) => open.push((n, at + self.style(n).margin[3].of(0).unwrap_or(0))),
                Kind::Close(n) => {
                    if let Some(i) = open.iter().rposition(|o| o.0 == n) {
                        let (_, from) = open.remove(i);
                        fill(n, from, at + p.w - self.style(n).margin[1].of(0).unwrap_or(0));
                    }
                }
                _ => {}
            }
            at += p.w;
        }
        open.iter().for_each(|(n, from)| fill(*n, *from, at));
        self.flow.line.open = open.iter().map(|o| o.0).collect();
        // Outer ones close later but are drawn first.
        for (n, rect) in fills.iter().rev() {
            self.items.extend(decoration(self.style(*n), *rect));
        }

        for (p, up) in line.pieces.into_iter().zip(places) {
            let s = self.style(p.node);
            let mut area = Rect { x, y: stand - up - ascent(s.font), w: p.w, h: ascent(s.font) + descent(s.font) };
            if let (true, Kind::Text { .. }) = (self.boxes, &p.kind) {
                let node = if self.doc.is_text(p.node) { self.doc.nodes[p.node].parent } else { p.node };
                self.items.push(Item::Box { node, rect: area });
            }
            match p.kind {
                Kind::Text { text, .. } if !s.hidden && !text.is_empty() => {
                    let (underline, strike) = (s.underline, s.strike);
                    self.items.push(Item::Text { x, y: stand - up, w: p.w, text, font: s.font, color: s.color, underline, strike });
                }
                Kind::Items(mut items) if !items.is_empty() => {
                    let y = match s.vertical {
                        Vertical::Top => top,
                        Vertical::Bottom => top + above + below - p.h,
                        _ => stand - up,
                    };
                    shift(&mut items, x, y);
                    self.items.append(&mut items);
                    area = Rect { x, y, w: p.w, h: p.h };
                }
                _ => {
                    x += p.w;
                    continue;
                }
            }
            if let Some(node) = p.link.filter(|_| !s.hidden) {
                self.items.push(Item::Link { node, rect: area });
            }
            x += p.w;
        }
        if has_content {
            self.flow.y += above + below;
            self.flow.baseline = Some(stand);
        }
    }

    /// Ends the flow: its last margin, and floats that reach further down.
    fn finish(&mut self) {
        self.finish_line();
        self.flow.y += self.flow.margin.take();
        for (r, _) in &self.flow.floats {
            self.flow.y = self.flow.y.max(r.y + r.h);
        }
    }

    // Boxes.

    /// Lays a box or a text out by itself with its outer corner at `x`, `y`. Returns its
    /// outer height and where its last line stands, from its top.
    fn boxed(&mut self, n: usize, x: i32, y: i32, width: i32, forced: Option<i32>) -> (i32, Option<i32>) {
        self.boxed_at(n, x, y, width, forced).0
    }

    fn boxed_at(&mut self, n: usize, x: i32, y: i32, width: i32, forced: Option<i32>) -> ((i32, Option<i32>), Placed) {
        let around = if self.doc.is_text(n) { self.doc.nodes[n].parent } else { n };
        let outer = mem::replace(&mut self.flow, Flow::new(x, y, width, around));
        let mut placed = Placed { rect: Rect { x, y, w: width, h: 0 }, at: self.items.len(), node: 0, pressed: false };
        if self.doc.is_text(n) {
            self.text(n, &self.doc.nodes[n].text);
        } else {
            self.forced = forced;
            placed = self.block(n);
        }
        self.finish();
        let inner = mem::replace(&mut self.flow, outer);
        ((inner.y - y, inner.baseline.map(|b| b - y)), placed)
    }

    fn float(&mut self, n: usize, right: bool) {
        let whole = self.flow.width;
        let (min, max) = self.extent(n);
        let w = self.own_width(n, whole).unwrap_or(max.min(whole).max(min));
        // A line that has begun stays above it, unless it fits beside that.
        let mut y = self.flow.y + self.flow.margin.0 + self.flow.margin.1;
        let started = self.flow.line.place.is_some();
        if started && (self.flow.line.w + w > self.flow.band(y).1 || right) {
            if self.flow.line.w + w > self.flow.band(y).1 {
                y += self.style(self.flow.node).line();
            }
        }
        let s = self.style(n);
        for (r, side) in &self.flow.floats {
            if s.clear[*side as usize] {
                y = y.max(r.y + r.h);
            }
        }
        // Never above an earlier one.
        y = self.flow.floats.last().map_or(y, |f| y.max(f.0.y));
        y = self.flow.room(y, w);
        let (left, room) = self.flow.band(y);
        let x = if right { left + (room - w).max(0) } else { left };
        let margins = s.margin[1].of(whole).unwrap_or(0) + s.margin[3].of(whole).unwrap_or(0);
        let (h, _) = self.boxed(n, x, y, w, Some((w - margins).max(0)));
        self.flow.floats.push((Rect { x, y, w, h }, right));
        if started && y <= self.flow.y {
            // What is in the line already moves over.
            self.flow.line.place = Some(self.flow.band(self.flow.y));
        }
    }

    /// The outer width that a style sets, limits included.
    fn own_width(&self, n: usize, whole: i32) -> Option<i32> {
        if self.doc.is_text(n) {
            return None;
        }
        let s = self.style(n);
        let edges = self.edges(s, whole);
        let margins = s.margin[1].of(whole).unwrap_or(0) + s.margin[3].of(whole).unwrap_or(0);
        let extra = if s.border_box { 0 } else { edges[1] + edges[3] };
        let w = s.width.of(whole)?;
        let w = s.max_width.of(whole).map_or(w, |m| w.min(m)).max(s.min_width.of(whole).unwrap_or(0));
        Some((w + extra).max(edges[1] + edges[3]) + margins)
    }

    /// Border and padding together.
    fn edges(&self, s: &Style, whole: i32) -> [i32; 4] {
        [0, 1, 2, 3].map(|i| s.border[i] + s.padding[i].of(whole).unwrap_or(0).max(0))
    }

    fn block(&mut self, n: usize) -> Placed {
        let forced = self.forced.take();
        self.finish_line();
        let s = self.style(n);
        let whole = self.flow.width;
        let edges = self.edges(s, whole);
        let sides = edges[1] + edges[3];
        let mut margin = [3, 1].map(|i| s.margin[i].of(whole));

        if s.clear != [false; 2] {
            let y = self.flow.y + self.flow.margin.0 + self.flow.margin.1;
            let ends = self.flow.floats.iter().filter(|f| s.clear[f.1 as usize]).map(|f| f.0.y + f.0.h);
            if let Some(end) = ends.max().filter(|end| *end > y) {
                self.flow.margin = Margin::default();
                self.flow.y = end;
            }
        }

        let replaced = is_replaced(self.doc, n);
        let apart = replaced || s.clips || matches!(s.display, Display::Table | Display::Flex | Display::Grid);
        let shrinks = matches!(s.display, Display::Table) || self.doc.tag(n) == "button";
        let (mut left, mut room) = (self.flow.x, whole);
        if apart && !self.flow.floats.is_empty() {
            // Beside floats if there is enough room for it.
            let y = self.flow.y + self.flow.margin.0 + self.flow.margin.1;
            let least = self.extent(n).0.max(whole / 4).min(whole);
            let free = self.flow.room(y, least);
            if free > y {
                self.flow.margin = Margin::default();
                self.flow.y = free;
            }
            (left, room) = self.flow.band(free);
        }

        let margins = margin[0].unwrap_or(0) + margin[1].unwrap_or(0);
        let w = match forced {
            Some(w) => w,
            None => {
                let own = self.own_width(n, whole).map(|w| w - margins);
                let auto = match (replaced, shrinks) {
                    (true, _) => self.replaced_size(n, room - margins).0,
                    (_, true) => {
                        let (min, max) = self.extent(n);
                        (max - margins).min(room - margins).max(min - margins)
                    }
                    _ => room - margins,
                };
                let extra = if s.border_box { 0 } else { sides };
                let auto = s.max_width.of(whole).map_or(auto, |m| auto.min(m + extra));
                own.unwrap_or(auto.max(s.min_width.of(whole).unwrap_or(0)))
            }
        }
        .max(sides)
        .min(100_000);
        let free = (room - w - margins).max(0);
        match margin {
            [None, None] => margin = [Some(free / 2), Some(0)],
            [None, _] => margin[0] = Some(free),
            [Some(m), Some(_)] if free > 0 && self.style(self.doc.nodes[n].parent).center_blocks => margin[0] = Some(m + free / 2),
            _ => {}
        }
        let x = left + margin[0].unwrap_or(0);

        self.flow.margin.add(s.margin[0].of(whole).unwrap_or(0));
        let at = self.items.len();
        self.items.extend(decoration(s, Rect::default()));
        let pressed = self.link;
        if let Some(node) = pressed {
            // All of the box can be pressed, not only the text; see `decorate`.
            self.items.push(Item::Link { node, rect: Rect::default() });
        }
        if self.boxes {
            self.items.push(Item::Box { node: n, rect: Rect::default() });
        }
        let outer_first = self.flow.first.take();
        if edges[0] > 0 {
            self.flow.commit();
            self.flow.y += edges[0];
        }
        let around = (self.flow.x, self.flow.width, self.flow.node);
        (self.flow.x, self.flow.width, self.flow.node) = (x + edges[3], w - sides, n);
        let inside_top = self.flow.y;
        self.contents(n, s);
        self.finish_line();
        (self.flow.x, self.flow.width, self.flow.node) = around;

        if s.holds_floats {
            let ends = self.flow.floats.iter().filter(|f| f.0.y >= inside_top && f.0.x >= x && f.0.x < x + w);
            if let Some(end) = ends.map(|f| f.0.y + f.0.h).max().filter(|e| *e > self.flow.y) {
                self.flow.commit();
                self.flow.y = self.flow.y.max(end);
            }
        }
        // Heights in percent would need the height of the outer box, which is not known.
        let height = |l: Length| if l.has_percent() || replaced { 0 } else { l.of(0).unwrap_or(0) };
        let least = height(s.height).max(height(s.min_height)) - if s.border_box { edges[0] + edges[2] } else { 0 };
        if edges[2] > 0 || least > 0 {
            self.flow.commit();
            let top = self.flow.first.unwrap_or(self.flow.y) + edges[0];
            self.flow.y = self.flow.y.max(top + least) + edges[2];
        }
        let top = self.flow.first.unwrap_or(self.flow.y);
        self.flow.first = outer_first.or(self.flow.first);
        self.flow.margin.add(s.margin[2].of(whole).unwrap_or(0));
        self.flow.y = self.flow.y.min(1_000_000_000);
        let placed = Placed { rect: Rect { x, y: top, w, h: self.flow.y.max(top) - top }, at, node: n, pressed: pressed.is_some() };
        self.decorate(placed);
        placed
    }

    fn decorate(&mut self, p: Placed) {
        if p.node != 0 {
            let mut at = p.at;
            for item in decoration(self.style(p.node), p.rect) {
                self.items[at] = item;
                at += 1;
            }
            if let Some(Item::Link { rect, .. }) = self.items.get_mut(at).filter(|_| p.pressed) {
                *rect = p.rect;
                at += 1;
            }
            if let Some(Item::Box { rect, .. }) = self.items.get_mut(at).filter(|_| self.boxes) {
                *rect = p.rect;
            }
        }
    }

    fn contents(&mut self, n: usize, s: &'a Style) {
        if is_replaced(self.doc, n) {
            return self.replaced(n);
        }
        if self.doc.tag(n) == "input" {
            let usual = if self.doc.field_kind(n).eq_ignore_ascii_case("reset") { "Reset" } else { "Submit" };
            return self.text(n, self.doc.attr(n, "value").or(self.doc.attr(n, "alt")).unwrap_or(usual));
        }
        match s.display {
            Display::ListItem => {
                let number = self.number(n);
                self.flow.marker = Some(marker(s.marker, number));
                self.children(n);
                self.finish_line();
                self.flow.marker = None;
            }
            Display::Flex if !s.column => self.flex(n, s),
            Display::Flex => self.column(n, s),
            Display::Grid if s.tracks.len() > 1 || matches!(s.tracks[..], [Track::Fill(_)]) => self.grid(n, s),
            Display::Grid => self.column(n, s),
            Display::Table => self.table(n, s),
            _ => {
                if self.doc.tag(n) == "summary" {
                    let open = self.doc.attr(self.doc.nodes[n].parent, "open").is_some();
                    self.text(n, if open { "\u{25BE} " } else { "\u{25B8} " });
                }
                self.children(n)
            }
        }
    }

    /// Of a list item.
    fn number(&self, n: usize) -> i32 {
        let list = self.doc.nodes[n].parent;
        let value = |n: usize, name| self.doc.attr(n, name).and_then(|v| v.trim().parse::<i32>().ok());
        let limit = |n: i64| n.clamp(-1_000_000, 1_000_000) as i32;
        let mut back = 0;
        // Bounded: lists of strangers may be endless.
        for c in self.doc.nodes[list].children[..=self.doc.nodes[n].place].iter().rev().take(10_000) {
            if self.doc.tag(*c) == "li" {
                if let Some(v) = value(*c, "value") {
                    return limit(v as i64 + back);
                }
                back += 1;
            }
        }
        limit(value(list, "start").unwrap_or(1) as i64 + back - 1)
    }

    /// Outer size of an image or field, without borders.
    fn replaced_size(&self, n: usize, whole: i32) -> (i32, i32) {
        let s = self.style(n);
        let doc = self.doc;
        let line = s.font.size as i32 + 14;
        let count = |name, usual: i32| doc.attr(n, name).and_then(|v| v.trim().parse::<i32>().ok()).unwrap_or(usual).clamp(1, 200);
        let natural = match doc.tag(n) {
            "img" => self.images.get(&n).copied().or_else(|| {
                let of = |name| doc.attr(n, name)?.trim().trim_end_matches("px").parse::<i32>().ok().filter(|v| (1..10_000).contains(v));
                Some((of("width")?, of("height")?))
            }),
            "svg" => Some((24, 24)),
            "textarea" => Some((count("cols", 30) * 8 + 16, count("rows", 3) * (s.font.size as i32 * 5 / 4) + 12)),
            "select" => {
                let widest = doc.nodes[n].children.iter().map(|o| self.measure.width(doc.text(*o).trim(), s.font)).max();
                Some((widest.unwrap_or(0).clamp(30, 400) + 34, line))
            }
            "input" if matches!(doc.field_kind(n), "checkbox" | "radio") => return (16, 16),
            "input" => Some((count("size", 20) * 8 + 16, line)),
            _ => Some((120, 14)),
        };
        let field = !matches!(doc.tag(n), "img" | "svg");
        let (nw, nh) = natural.unwrap_or((0, 0));
        let width = s.width.of(whole);
        let height = s.height.of(0).filter(|_| !s.height.has_percent());
        let (mut w, mut h) = match (width, height) {
            (Some(w), Some(h)) => (w, h),
            (Some(w), None) if field => (w, nh),
            (None, Some(h)) if field => (nw, h.max(line)),
            (Some(w), None) => (w, if nw > 0 { (w as i64 * nh as i64 / nw as i64) as i32 } else { 0 }),
            (None, Some(h)) => (if nh > 0 { (h as i64 * nw as i64 / nh as i64) as i32 } else { h }, h),
            (None, None) => (nw, nh),
        };
        // Pictures are never wider than what they are in: nothing is cut off on a phone.
        let most = s.max_width.of(whole).unwrap_or(whole).min(whole).max(0);
        if w > most {
            h = if field || w == 0 { h } else { (h as i64 * most as i64 / w as i64) as i32 };
            w = most;
        }
        if field {
            h = h.max(line.min(nh));
        }
        (w.clamp(0, 10_000), h.clamp(0, 20_000))
    }

    fn replaced(&mut self, n: usize) {
        let s = self.style(n);
        let edges = self.edges(s, self.flow.width);
        let whole = self.flow.width + if s.border_box { edges[1] + edges[3] } else { 0 };
        let (mut w, h) = self.replaced_size(n, whole);
        if !matches!(self.doc.tag(n), "img" | "svg") && !(w == 16 && h == 16) {
            w = self.flow.width;
        }
        let tag = self.doc.tag(n);
        if tag == "img" && !self.images.contains_key(&n) && (w == 0 || h == 0) {
            // Not there (yet): what it shows, in words.
            return match self.doc.attr(n, "alt") {
                Some(alt) if !alt.trim().is_empty() => self.text(n, alt),
                _ => {}
            };
        }
        self.flow.commit();
        let rect = Rect { x: self.flow.x, y: self.flow.y, w, h };
        if !s.hidden && w > 0 && h > 0 {
            match tag {
                "img" => self.items.push(Item::Image { node: n, rect }),
                "svg" => {}
                "meter" | "progress" => self.items.push(Item::Fill { rect, color: 0xFFD8D8DE, radius: 4 }),
                _ => self.items.push(Item::Field { node: n, rect, font: s.font }),
            }
        }
        self.flow.y += h;
    }

    // Rows of boxes.

    /// What a flex box or grid arranges.
    fn members(&mut self, n: usize) -> Vec<usize> {
        self.shown(n).filter(|c| !self.doc.is_text(*c) || !self.doc.nodes[*c].text.trim().is_empty()).take(5000).collect()
    }

    fn member(&mut self, n: usize, x: i32, y: i32, w: i32) -> (i32, Placed) {
        let link = self.link;
        if self.doc.tag(n) == "a" && self.doc.attr(n, "href").is_some() || self.doc.tag(n) == "button" {
            self.link = Some(n);
        }
        if self.doc.attr(n, "id").is_some() {
            self.items.push(Item::Anchor { node: n, y });
        }
        let s = self.style(n);
        let margins = if self.doc.is_text(n) { 0 } else { s.margin[1].of(w).unwrap_or(0) + s.margin[3].of(w).unwrap_or(0) };
        let ((h, _), placed) = self.boxed_at(n, x, y, w, Some((w - margins).max(0)));
        self.link = link;
        (h, placed)
    }

    /// Puts boxes beside each other: element, left edge, outer width. Returns the height.
    fn row(&mut self, members: &[(usize, i32, i32)], y: i32, items: Align) -> i32 {
        let mut done = Vec::new();
        for (n, x, w) in members {
            let from = self.items.len();
            let (h, placed) = self.member(*n, *x, y, *w);
            done.push((*n, from..self.items.len(), h, placed));
        }
        let tallest = done.iter().map(|d| d.2).max().unwrap_or(0);
        for (n, range, h, mut placed) in done {
            let own = if self.doc.is_text(n) { None } else { self.style(n).align_self };
            let free = tallest - h;
            match own.unwrap_or(items) {
                Align::Center => shift(&mut self.items[range], 0, free / 2),
                Align::End => shift(&mut self.items[range], 0, free),
                Align::Stretch if free > 0 => {
                    placed.rect.h += free;
                    self.decorate(placed);
                }
                _ => {}
            }
        }
        tallest
    }

    fn flex(&mut self, n: usize, s: &'a Style) {
        let members = self.members(n);
        self.flow.commit();
        let (left, whole, gap) = (self.flow.x, self.flow.width, s.gap[1]);
        // Element, wanted width, least width.
        let mut sizes: Vec<(usize, i32, i32)> = Vec::new();
        for m in members {
            let (min, max) = self.extent(m);
            let mut want = self.own_width(m, whole).unwrap_or(max);
            let mut least = min;
            if !self.doc.is_text(m) {
                let c = self.style(m);
                if let Some(basis) = c.basis.of(whole) {
                    let edges = self.edges(c, whole);
                    let extra = if c.border_box { 0 } else { edges[1] + edges[3] };
                    want = (basis + extra).max(edges[1] + edges[3]);
                    want += c.margin[1].of(whole).unwrap_or(0) + c.margin[3].of(whole).unwrap_or(0);
                    if basis == 0 && !s.wraps {
                        want = want.max(least.min(whole));
                    }
                }
                if c.clips || c.width != Length::Auto {
                    least = least.min(want);
                }
            }
            sizes.push((m, want.max(if s.wraps { least.min(whole) } else { 0 }), least));
        }
        let mut rest = &sizes[..];
        let mut y = self.flow.y;
        while !rest.is_empty() {
            let mut count = rest.len();
            if s.wraps {
                let mut used = 0;
                count = rest.iter().take_while(|m| {
                    used += m.1 + gap;
                    used - gap <= whole
                }).count().max(1);
            }
            let (line, more) = rest.split_at(count);
            rest = more;
            let gaps = gap * (count as i32 - 1);
            let of = |m: &(usize, i32, i32), get: fn(&Style) -> f32, text: f32| if self.doc.is_text(m.0) { text } else { get(self.style(m.0)) };
            let mut widths: Vec<i32> = line.iter().map(|m| m.1).collect();
            let free = whole - gaps - widths.iter().sum::<i32>();
            if free > 0 {
                let grow: Vec<f32> = line.iter().map(|m| of(m, |s| s.grow, 0.0)).collect();
                if grow.iter().any(|g| *g > 0.0) {
                    for ((w, more), m) in widths.iter_mut().zip(share(free, &grow)).zip(line) {
                        let most = if self.doc.is_text(m.0) { None } else { self.style(m.0).max_width.of(whole) };
                        *w = (*w + more).min(most.unwrap_or(i32::MAX)).max(*w);
                    }
                }
            }
            for _ in 0..4 {
                // What reached its least width leaves the rest to the others.
                let over = widths.iter().sum::<i32>() + gaps - whole;
                if over <= 0 {
                    break;
                }
                let weights: Vec<f32> = line
                    .iter()
                    .zip(&widths)
                    .map(|(m, w)| if *w > m.2 { of(m, |s| s.shrink, 1.0) * m.1 as f32 } else { 0.0 })
                    .collect();
                for ((w, less), m) in widths.iter_mut().zip(share(over, &weights)).zip(line) {
                    *w = (*w - less).max(m.2.min(*w));
                }
            }
            let mut free = (whole - gaps - widths.iter().sum::<i32>()).max(0);
            let autos = |m: usize, i: usize| !self.doc.is_text(m) && self.style(m).margin[i] == Length::Auto;
            let auto = line.iter().map(|m| autos(m.0, 1) as i32 + autos(m.0, 3) as i32).sum::<i32>();
            let each = if auto > 0 { free / auto } else { 0 };
            if auto > 0 {
                free = 0;
            }
            let count = count as i32;
            let (mut x, between) = match s.justify {
                Align::Center => (free / 2, 0),
                Align::End => (free, 0),
                Align::Between if count > 1 => (0, free / (count - 1)),
                Align::Around => (free / count / 2, free / count),
                _ => (0, 0),
            };
            x += left;
            let mut places = Vec::new();
            for (m, w) in line.iter().zip(widths) {
                x += each * autos(m.0, 3) as i32;
                places.push((m.0, x, w));
                x += w + gap + between + each * autos(m.0, 1) as i32;
            }
            y += self.row(&places, y, s.items);
            if !rest.is_empty() {
                y += s.gap[0];
            }
        }
        self.flow.y = y;
    }

    fn column(&mut self, n: usize, s: &'a Style) {
        let members = self.members(n);
        self.flow.commit();
        let (left, whole) = (self.flow.x, self.flow.width);
        for (i, m) in members.into_iter().enumerate() {
            if i > 0 {
                self.flow.y += s.gap[0];
            }
            let (min, max) = self.extent(m);
            let text = self.doc.is_text(m);
            let own = if text { None } else { self.style(m).align_self };
            let auto = !text && self.style(m).margin[3] == Length::Auto && self.style(m).margin[1] == Length::Auto;
            let align = if auto { Align::Center } else { own.unwrap_or(s.items) };
            let mut w = self.own_width(m, whole);
            if w.is_none() && matches!(align, Align::Center | Align::End | Align::Start) {
                w = Some(max.min(whole).max(min));
            }
            let mut w = w.unwrap_or(whole);
            if !text {
                let c = self.style(m);
                w = c.max_width.of(whole).map_or(w, |m| w.min(m)).max(0);
            }
            let x = match align {
                Align::Center => (whole - w).max(0) / 2,
                Align::End => (whole - w).max(0),
                _ => 0,
            };
            let (h, _) = self.member(m, left + x, self.flow.y, w);
            self.flow.y += h;
        }
    }

    fn grid(&mut self, n: usize, s: &'a Style) {
        let members = self.members(n);
        self.flow.commit();
        let (left, whole, gap) = (self.flow.x, self.flow.width, s.gap[1]);
        let mut tracks = Vec::new();
        for t in &s.tracks {
            match t {
                Track::Fill(least) => {
                    let count = ((whole + gap) / (least + gap).max(1)).clamp(1, 24);
                    tracks.extend((0..count).map(|_| Track::Share(1.0)));
                }
                t => tracks.push(*t),
            }
        }
        let fixed: Vec<i32> = tracks.iter().map(|t| if let Track::Px(l) = t { l.of(whole).unwrap_or(0).max(0) } else { 0 }).collect();
        let shares: Vec<f32> = tracks.iter().map(|t| if let Track::Share(n) = t { *n } else { 0.0 }).collect();
        let free = (whole - gap * (tracks.len() as i32 - 1) - fixed.iter().sum::<i32>()).max(0);
        let widths: Vec<i32> = fixed.iter().zip(share(free, &shares)).map(|(a, b)| a + b).collect();
        let mut y = self.flow.y;
        let (mut row, mut column, mut x) = (Vec::new(), 0, left);
        for m in members {
            let span = if self.doc.is_text(m) { 1 } else { self.style(m).span };
            let span = if span == 0 { widths.len() } else { span.min(widths.len()) };
            if column + span > widths.len() {
                y += self.row(&mem::take(&mut row), y, s.items) + s.gap[0];
                (column, x) = (0, left);
            }
            let w = widths[column..column + span].iter().sum::<i32>() + gap * (span as i32 - 1);
            row.push((m, x, w));
            x += w + gap;
            column += span;
        }
        self.flow.y = y + self.row(&row, y, s.items);
    }

    // Tables.

    fn rows(&self, n: usize, depth: usize, out: &mut Vec<Vec<usize>>, captions: &mut Vec<usize>) {
        let mut loose = Vec::new();
        for c in self.shown(n) {
            if self.doc.is_text(c) {
                continue;
            }
            match self.style(c).display {
                Display::Row => {
                    let cells = self.shown(c).filter(|c| !self.doc.is_text(*c));
                    let mut row = Vec::from([c]);
                    row.extend(cells);
                    out.push(row);
                }
                Display::Cell => loose.push(c),
                _ if self.doc.tag(c) == "caption" => captions.push(c),
                _ if depth < 3 && matches!(self.doc.tag(c), "form" | "tbody" | "thead" | "tfoot") => self.rows(c, depth + 1, out, captions),
                Display::RowGroup if depth < 3 => self.rows(c, depth + 1, out, captions),
                _ => captions.push(c),
            }
        }
        if !loose.is_empty() {
            loose.insert(0, 0);
            out.push(loose);
        }
    }

    /// Which columns the cells are in, and how wide these can be.
    fn table_columns(&mut self, n: usize) -> Table {
        let mut t = Table::default();
        let mut rows = Vec::new();
        self.rows(n, 0, &mut rows, &mut t.captions);
        let mut taken: Vec<usize> = Vec::new();
        let mut wide: Vec<(usize, usize, i32, i32)> = Vec::new();
        for (r, row) in rows.iter().enumerate() {
            t.rows.push(row[0]);
            let mut column = 0;
            for cell in &row[1..] {
                let count = |name, most| self.doc.attr(*cell, name).and_then(|v| v.trim().parse::<usize>().ok()).unwrap_or(1).clamp(1, most);
                while taken.get(column).is_some_and(|until| *until > r) {
                    column += 1;
                }
                if column >= MAX_COLUMNS {
                    break;
                }
                let span = count("colspan", MAX_COLUMNS - column);
                let down = count("rowspan", 1000).min(rows.len() - r);
                if taken.len() < column + span {
                    taken.resize(column + span, 0);
                    t.min.resize(column + span, 0);
                    t.max.resize(column + span, 0);
                    t.percent.resize(column + span, 0.0);
                }
                taken[column..column + span].fill(r + down);
                let (min, max) = self.extent(*cell);
                if span == 1 {
                    t.min[column] = t.min[column].max(min);
                    t.max[column] = t.max[column].max(max);
                    if let Length::Is { percent, .. } = self.style(*cell).width {
                        t.percent[column] = t.percent[column].max(percent);
                    }
                } else {
                    wide.push((column, span, min, max));
                }
                t.cells.push(Cell { node: *cell, row: r, down, column, span });
                column += span;
            }
        }
        for (column, span, min, max) in wide {
            for (widths, want) in [(&mut t.min, min), (&mut t.max, max)] {
                let widths = &mut widths[column..column + span];
                let missing = want - widths.iter().sum::<i32>();
                if missing > 0 {
                    let weights: Vec<f32> = widths.iter().map(|w| *w as f32 + 1.0).collect();
                    widths.iter_mut().zip(share(missing, &weights)).for_each(|(w, more)| *w += more);
                }
            }
        }
        for (min, max) in t.min.iter().zip(&mut t.max) {
            *max = (*max).max(*min);
        }
        let s = self.style(n);
        let lined = t.cells.first().is_some_and(|c| self.style(c.node).border[3] > 0);
        t.spacing = if s.collapse { -(lined as i32) } else { s.spacing };
        t
    }

    fn table(&mut self, n: usize, s: &'a Style) {
        let t = self.table_columns(n);
        for c in &t.captions {
            self.child(*c);
        }
        self.finish_line();
        self.flow.commit();
        let (left, whole) = (self.flow.x, self.flow.width);
        let count = t.min.len() as i32;
        let edge = t.spacing.max(0);
        let room = (whole - edge * 2 - t.spacing * (count - 1).max(0)).max(0);

        let mut most = t.max.clone();
        let mut known = 0.0;
        for (i, p) in t.percent.iter().enumerate().filter(|p| *p.1 > 0.0) {
            let p = p.min(100.0 - known);
            known += p;
            most[i] = ((room as f32 * p / 100.0) as i32).max(t.min[i]);
        }
        let (least, best) = (t.min.iter().sum::<i32>(), most.iter().sum::<i32>());
        let widths: Vec<i32> = if best <= room {
            // What is left goes to those without a wish, or to all.
            let open = |i: usize| t.percent[i] == 0.0;
            let any = (0..most.len()).any(open);
            let weights: Vec<f32> = (0..most.len()).map(|i| if open(i) || !any { most[i] as f32 + 1.0 } else { 0.0 }).collect();
            most.iter().zip(share(room - best, &weights)).map(|(w, more)| w + more).collect()
        } else if least >= room {
            t.min.clone()
        } else {
            let weights: Vec<f32> = most.iter().zip(&t.min).map(|(a, b)| (a - b) as f32).collect();
            t.min.iter().zip(share(room - least, &weights)).map(|(w, more)| w + more).collect()
        };
        let mut lefts = Vec::from([left + edge]);
        for w in &widths {
            lefts.push(lefts[lefts.len() - 1] + w + t.spacing);
        }

        let mut y = self.flow.y + edge;
        let mut tops = Vec::new();
        let mut done: Vec<(usize, core::ops::Range<usize>, i32, Placed)> = Vec::new();
        let mut grounds = Vec::new();
        // Cells that end in each row: looked up once per row, not for each cell.
        let mut ending: Vec<Vec<usize>> = (0..t.rows.len()).map(|_| Vec::new()).collect();
        t.cells.iter().enumerate().for_each(|(i, c)| ending[c.row + c.down - 1].push(i));
        let mut cells = t.cells.iter().peekable();
        for (r, row) in t.rows.iter().enumerate() {
            tops.push(y);
            let at = self.items.len();
            let mut ground = *row;
            if ground != 0 {
                let above = self.doc.nodes[ground].parent;
                if self.style(ground).background == 0 && self.style(above).display == Display::RowGroup {
                    ground = above;
                }
                self.items.extend(decoration(self.style(ground), Rect::default()));
            }
            while let Some(c) = cells.next_if(|c| c.row == r) {
                let w = lefts[c.column + c.span] - t.spacing - lefts[c.column];
                let from = self.items.len();
                let (h, placed) = self.member(c.node, lefts[c.column], y, w);
                done.push((c.node, from..self.items.len(), h, placed));
            }
            let mut h = if *row == 0 { 0 } else { self.style(*row).height.of(0).unwrap_or(0) };
            for i in &ending[r] {
                h = h.max(done[*i].2 - (y - tops[t.cells[*i].row]));
            }
            grounds.push(Placed { rect: Rect { x: left, y, w: lefts[widths.len()] - left, h }, at, node: ground, pressed: false });
            y += h.max(0) + t.spacing;
        }
        for g in grounds {
            self.decorate(g);
        }
        tops.push(y);
        for (c, (node, range, h, mut placed)) in t.cells.iter().zip(done) {
            let free = (tops[c.row + c.down] - t.spacing - tops[c.row] - h).max(0);
            let down = match self.style(node).vertical {
                Vertical::Middle => free / 2,
                Vertical::Bottom => free,
                _ => 0,
            };
            shift(&mut self.items[range], 0, down);
            placed.rect.h += free;
            self.decorate(placed);
        }
        self.flow.y = y - t.spacing + edge;
        if t.rows.is_empty() {
            self.flow.y = self.flow.y.min(tops[0]);
        }
        let _ = s;
    }

    // How wide things want to be.

    /// Least and best outer width.
    fn extent(&mut self, n: usize) -> (i32, i32) {
        if let Some(known) = self.extents.get(&n) {
            return *known;
        }
        let mut run = Run::default();
        if self.doc.is_text(n) {
            self.gather(n, &mut run);
            run.end_line();
            self.extents.insert(n, (run.min, run.max));
            return (run.min, run.max);
        }
        let s = self.style(n);
        let edges = self.edges(s, 0);
        let sides = edges[1] + edges[3] + s.margin[1].of(0).unwrap_or(0) + s.margin[3].of(0).unwrap_or(0);
        let fixed = |l: Length| l.of(0).filter(|_| !l.has_percent());
        let own = fixed(s.width).map(|w| if s.border_box { (w - edges[1] - edges[3]).max(0) } else { w });
        let (min, max) = if is_replaced(self.doc, n) {
            let (w, h) = self.replaced_size(n, 10_000);
            if self.doc.tag(n) == "img" && !self.images.contains_key(&n) && (w == 0 || h == 0) {
                self.words(n, self.doc.attr(n, "alt").unwrap_or(""), &mut run);
                run.end_line();
                (run.min, run.max)
            } else {
                // Pictures can always be smaller.
                (if w > 100 { 0 } else { w }, w)
            }
        } else if let Some(w) = own {
            (w, w)
        } else {
            match s.display {
                Display::Table => {
                    let t = self.table_columns(n);
                    let extra = t.spacing.max(0) * 2 + t.spacing * (t.min.len() as i32 - 1).max(0);
                    let sum = |w: &[i32]| w.iter().sum::<i32>().min(100_000) + extra;
                    let wide = t.percent.iter().any(|p| *p > 0.0);
                    let mut size = (sum(&t.min), if wide { 10_000 } else { sum(&t.max) });
                    for c in &t.captions {
                        size.0 = size.0.max(self.extent(*c).0);
                    }
                    size
                }
                Display::Flex | Display::Grid => {
                    let members = self.members(n);
                    let gaps = s.gap[1] * (members.len() as i32 - 1).max(0);
                    let (mut least, mut widest, mut sum_least, mut sum) = (0, 0, gaps, gaps);
                    for m in members {
                        let (min, max) = self.extent(m);
                        (least, widest) = (least.max(min), widest.max(max));
                        (sum_least, sum) = ((sum_least + min).min(100_000), (sum + max).min(100_000));
                    }
                    let columns = s.tracks.len() as i32;
                    match s.display {
                        Display::Flex if s.column => (least, widest),
                        Display::Flex if s.wraps => (least, sum),
                        Display::Flex => (sum_least, sum),
                        _ if columns > 1 => (least, (widest * columns + s.gap[1] * (columns - 1)).min(100_000)),
                        _ => (least, widest),
                    }
                }
                _ => {
                    if self.doc.tag(n) == "input" {
                        self.words(n, self.doc.attr(n, "value").unwrap_or("Submit"), &mut run);
                    }
                    self.gather_children(n, &mut run);
                    run.end_line();
                    (run.min, run.max)
                }
            }
        };
        let limited = |w: i32| {
            let w = fixed(s.max_width).map_or(w, |m| w.min(m));
            (w.max(fixed(s.min_width).unwrap_or(0)) + sides).clamp(0, 100_000)
        };
        let result = (limited(min), limited(max));
        self.extents.insert(n, result);
        result
    }

    fn words(&self, n: usize, text: &str, run: &mut Run) {
        let s = self.style(n);
        let text = match s.upper {
            Some(true) => &text.to_uppercase(),
            _ => text,
        };
        let space = self.measure.width(" ", s.font);
        for (i, line) in text.split('\n').enumerate() {
            if i > 0 && s.keep_lines {
                run.end_line();
            }
            if s.keep_spaces {
                run.add(self.measure.width(&line.replace('\t', "        "), s.font));
                continue;
            }
            for (j, word) in line.split(|c: char| c.is_ascii_whitespace()).enumerate() {
                if j > 0 || i > 0 {
                    if s.wrap {
                        run.end_word();
                    }
                    if run.line > 0 {
                        run.space = space;
                    }
                }
                if !word.is_empty() {
                    run.add(self.measure.width(word, s.font));
                }
            }
        }
    }

    fn gather_children(&mut self, n: usize, run: &mut Run) {
        if let Some(text) = self.styles.text(n, false) {
            self.words(n, text, run);
        }
        for c in self.shown(n) {
            self.gather(c, run);
        }
        if let Some(text) = self.styles.text(n, true) {
            self.words(n, text, run);
        }
    }

    fn gather(&mut self, n: usize, run: &mut Run) {
        if self.doc.is_text(n) {
            return self.words(n, &self.doc.nodes[n].text, run);
        }
        let s = self.style(n);
        match (s.display, s.float) {
            (Display::None, _) => {}
            (Display::Inline, None) => {
                if self.doc.tag(n) == "br" {
                    return run.end_line();
                }
                let edges = self.edges(s, 0);
                run.add(edges[3] + s.margin[3].of(0).unwrap_or(0));
                self.gather_children(n, run);
                run.add(edges[1] + s.margin[1].of(0).unwrap_or(0));
            }
            (Display::InlineBlock, None) | (_, Some(_)) => {
                let (min, max) = self.extent(n);
                run.end_word();
                run.min = run.min.max(min);
                run.line = (run.line + run.space + max).min(1_000_000);
                run.space = 0;
            }
            _ => {
                let (min, max) = self.extent(n);
                run.end_line();
                (run.min, run.max) = (run.min.max(min), run.max.max(max));
            }
        }
    }
}

#[derive(Default)]
struct Table {
    /// The elements of the rows; 0 for rows without one.
    rows: Vec<usize>,
    cells: Vec<Cell>,
    captions: Vec<usize>,
    min: Vec<i32>,
    max: Vec<i32>,
    percent: Vec<f32>,
    spacing: i32,
}

struct Cell {
    node: usize,
    row: usize,
    down: usize,
    column: usize,
    span: usize,
}

/// All text in the order in which it is drawn, a line for each height: for tests and for
/// copying.
pub fn plain(page: &Page) -> String {
    let mut out = String::new();
    let mut last = None;
    for item in &page.items {
        if let Item::Text { y, text, .. } = item {
            if last.is_some_and(|l| l != *y) {
                out.push('\n');
            }
            last = Some(*y);
            out.push_str(text);
        }
    }
    out.trim_end().to_string()
}
