//! Where everything on a page goes. For what a page places by hand (`position`), see `order`.
//! No size from a page is trusted: sums stay far below what overflows.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::mem;

use crate::html::Document;
use crate::order::{ordered, Layer, Mark, Stay, Stuck};
use crate::style::{is_field, Align, Display, Fit, Length, Marker, Position, Style, Styles, Track, Vertical};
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

/// A clip region in page coordinates. `None` on an axis means uncut there.
/// Only chained via `parent` across a sticky/fixed boundary so scrolling moves each clip alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Clip {
    pub x: Option<(i32, i32)>,
    pub y: Option<(i32, i32)>,
    /// Enclosing clip (1-based index into `Page::clips`, or 0 for none).
    pub parent: u32,
}

impl Clip {
    fn from_rect(r: Rect, cut: [bool; 2], parent: u32) -> Self {
        Self {
            x: cut[0].then_some((r.x, r.x.saturating_add(r.w))),
            y: cut[1].then_some((r.y, r.y.saturating_add(r.h))),
            parent,
        }
    }

    pub(crate) fn shift(&mut self, dx: i32, dy: i32) {
        if let Some((a, b)) = &mut self.x {
            *a = a.saturating_add(dx);
            *b = b.saturating_add(dx);
        }
        if let Some((a, b)) = &mut self.y {
            *a = a.saturating_add(dy);
            *b = b.saturating_add(dy);
        }
    }

    fn join(self, other: Self) -> Self {
        let axis = |a: Option<(i32, i32)>, b: Option<(i32, i32)>| match (a, b) {
            (None, v) | (v, None) => v,
            (Some((a0, a1)), Some((b0, b1))) => {
                let lo = a0.max(b0);
                Some((lo, a1.min(b1).max(lo)))
            }
        };
        Self { x: axis(self.x, other.x), y: axis(self.y, other.y), parent: self.parent }
    }

    pub fn contains(&self, x: i32, y: i32) -> bool {
        self.x.is_none_or(|(a, b)| x >= a && x < b) && self.y.is_none_or(|(a, b)| y >= a && y < b)
    }
}

fn padding_box(r: Rect, border: [i32; 4]) -> Rect {
    let [t, right, b, l] = border;
    Rect { x: r.x + l, y: r.y + t, w: (r.w - l - right).max(0), h: (r.h - t - b).max(0) }
}

/// Something to draw, in this order. Colours are `0xAARRGGBB`.
#[derive(Debug, Clone, PartialEq)]
pub enum Item {
    Fill { rect: Rect, color: u32, radius: i32 },
    Outline { rect: Rect, color: u32, width: i32, radius: i32 },
    /// `y` is where the letters stand. `line`: what is in the same line has the same number,
    /// signs of lists have 0. `breaks`: line ends before that line, 0 if a longer one goes on.
    Text { x: i32, y: i32, w: i32, text: String, font: Font, color: u32, underline: bool, strike: bool, line: u32, breaks: u8 },
    Image { node: usize, rect: Rect },
    /// The picture behind an element; see [`crate::style::Ground`].
    Ground { node: usize, rect: Rect, radius: i32 },
    /// An input, a list to choose from or a text area.
    Field { node: usize, rect: Rect, font: Font },
    /// Not drawn: pressing here follows or presses `node`.
    Link { node: usize, rect: Rect },
    /// Not drawn: the place of something with a name.
    Anchor { node: usize, y: i32 },
    /// Not drawn: where an element is, or a part of its text. Only for pages with scripts.
    Box { node: usize, rect: Rect },
    /// Only while a page is laid out.
    Mark(Mark),
}

#[derive(Debug, Default)]
pub struct Page {
    pub width: i32,
    pub height: i32,
    pub background: u32,
    pub items: Vec<Item>,
    /// Clip regions referenced by 1-based indices in `item_clips` (0 means unclipped).
    pub clips: Vec<Clip>,
    /// Parallel to `items` (empty when unclipped): 1-based index into `clips` for each item.
    /// Kept beside `items` so z-index reordering preserves every item's clip.
    item_clips: Vec<u32>,
    stuck: Vec<Stuck>,
    /// Elements that the mouse goes through.
    through: BTreeSet<usize>,
}

impl Page {
    /// Moves what stays in the window, for a page that is scrolled this far.
    pub fn scrolled(&mut self, to: i32) {
        self.stuck.iter_mut().for_each(|s| s.scrolled(&mut self.items, &mut self.clips, to));
    }

    pub fn clip_id(&self, i: usize) -> u32 {
        self.item_clips.get(i).copied().unwrap_or(0)
    }

    fn allows(&self, i: usize, x: i32, y: i32) -> bool {
        let mut id = self.clip_id(i);
        while let Some(c) = id.checked_sub(1).and_then(|j| self.clips.get(j as usize)) {
            if !c.contains(x, y) {
                return false;
            }
            if c.parent >= id {
                break;
            }
            id = c.parent;
        }
        true
    }

    /// Intersects `within` (in screen coordinates) with the clip of `items[i]`,
    /// where `(dx, dy)` turns page coordinates into screen coordinates.
    pub fn clip_rect(&self, i: usize, (dx, dy): (i32, i32), within: Rect) -> Rect {
        let mut id = self.clip_id(i);
        let (mut x0, mut x1) = (within.x, within.x.saturating_add(within.w));
        let (mut y0, mut y1) = (within.y, within.y.saturating_add(within.h));
        while let Some(c) = id.checked_sub(1).and_then(|j| self.clips.get(j as usize)) {
            if let Some((a, b)) = c.x {
                x0 = x0.max(a.saturating_add(dx));
                x1 = x1.min(b.saturating_add(dx));
            }
            if let Some((a, b)) = c.y {
                y0 = y0.max(a.saturating_add(dy));
                y1 = y1.min(b.saturating_add(dy));
            }
            if x1 <= x0 || y1 <= y0 || c.parent >= id {
                break;
            }
            id = c.parent;
        }
        Rect { x: x0, y: y0, w: x1.saturating_sub(x0).max(0), h: y1.saturating_sub(y0).max(0) }
    }

    pub fn link_at(&self, x: i32, y: i32) -> Option<usize> {
        self.items.iter().enumerate().rev().find_map(|(i, item)| match item {
            Item::Link { node, rect } | Item::Field { node, rect, .. }
                if rect.contains(x, y) && !self.through.contains(node) && self.allows(i, x, y) => Some(*node),
            _ => None,
        })
    }

    /// The uppermost element there, if the page was laid out with boxes.
    pub fn node_at(&self, x: i32, y: i32) -> Option<usize> {
        self.items.iter().enumerate().rev().find_map(|(i, item)| match item {
            Item::Box { node, rect } | Item::Image { node, rect } | Item::Field { node, rect, .. }
                if rect.contains(x, y) && !self.through.contains(node) && self.allows(i, x, y) => Some(*node),
            _ => None,
        })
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
    /// Only a background, such as that of a row.
    bare: bool,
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
    /// Of the last line with text, and the line ends since then.
    lines: u32,
    breaks: u8,
    /// The height of the window.
    window: i32,
    /// The height of what the next element is in, less its edges, if that is known.
    tall: Option<i32>,
    /// The next block has at least this height, edges included.
    least: i32,
    /// These have something in them that stays in the window for a while.
    holders: BTreeSet<usize>,
    /// Where elements are that others can be placed in.
    frames: BTreeMap<usize, Rect>,
    /// Clip regions collected while settling elements.
    clips: Vec<Clip>,
    /// The stay frame each clip belongs to (0 = document flow).
    clip_stay: Vec<u32>,
    /// Content `(clip, stay)` of settled elements, for `position: absolute` inside them.
    node_clip: BTreeMap<usize, (u32, u32)>,
    next_stay: u32,
    /// Those placed by hand do not make a page wider, and those in the window not longer.
    reach: (i32, i32),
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
    layout_with(doc, styles, images, measure, (width, 600), false)
}

/// `boxes`: also says where each element is.
pub fn layout_with(doc: &Document, styles: &Styles, images: &BTreeMap<usize, (i32, i32)>, measure: &dyn Measure, (width, window): (i32, i32), boxes: bool) -> Page {
    let flow = Flow::new(0, 0, width, 0);
    let sticks = |n: &usize| !doc.is_text(*n) && styles.of(doc, *n).position == Position::Sticky;
    let mut l = Layout {
        doc,
        styles,
        images,
        measure,
        items: Vec::new(),
        flow,
        link: None,
        forced: None,
        page_width: width,
        extents: BTreeMap::new(),
        boxes,
        lines: 0,
        breaks: 1,
        window,
        tall: Some(window),
        least: 0,
        holders: (1..doc.nodes.len()).filter(sticks).map(|n| doc.nodes[n].parent).collect(),
        frames: BTreeMap::new(),
        clips: Vec::new(),
        clip_stay: Vec::new(),
        node_clip: BTreeMap::new(),
        next_stay: 1,
        reach: (width, 0),
    };
    l.children(0);
    l.finish();
    l.reach.1 = l.flow.y;
    let items = mem::take(&mut l.items);
    let (items, item_clips) = l.settle(items, 0, 0, 0);
    let (items, item_clips, stuck) = ordered(items, item_clips);
    let background = l.ground_of_page().map_or(0, |n| styles.of(doc, n).background);
    let is_through = |n: &usize| !doc.is_text(*n) && (styles.of(doc, *n).through || styles.of(doc, *n).hidden);
    let through = (1..doc.nodes.len()).filter(is_through).collect();
    Page { width: l.reach.0.min(20_000), height: l.reach.1, background, items, clips: l.clips, item_clips, stuck, through }
}

fn is_replaced(doc: &Document, n: usize) -> bool {
    match doc.tag(n) {
        "img" | "svg" | "canvas" | "audio" | "video" | "iframe" | "textarea" | "select" | "meter" | "progress" => true,
        "input" => is_field(doc, n),
        _ => false,
    }
}

pub(crate) fn shift(items: &mut [Item], dx: i32, dy: i32) {
    for item in items {
        match item {
            Item::Fill { rect, .. }
            | Item::Outline { rect, .. }
            | Item::Image { rect, .. }
            | Item::Ground { rect, .. }
            | Item::Mark(Mark::Open { rect, .. })
            | Item::Field { rect, .. }
            | Item::Link { rect, .. }
            | Item::Box { rect, .. } => (rect.x, rect.y) = (rect.x + dx, rect.y + dy),
            Item::Mark(Mark::Close) => {}
            Item::Text { x, y, .. } | Item::Mark(Mark::Hole { x, y, .. }) => (*x, *y) = (*x + dx, *y + dy),
            Item::Anchor { y, .. } => *y += dy,
        }
    }
}

/// Background and borders. How many items it gives depends only on the element. `plain`: the
/// page has its background.
fn decoration(n: usize, s: &Style, r: Rect, plain: bool) -> Vec<Item> {
    let mut out = Vec::new();
    if s.hidden {
        return out;
    }
    let radius = s.radius.min(r.w / 2).min(r.h / 2).max(0);
    if s.background >> 24 != 0 && !plain {
        out.push(Item::Fill { rect: r, color: s.background, radius });
    }
    if s.ground.is_some() {
        out.push(Item::Ground { node: n, rect: r, radius });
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
        let has_place = move |c: usize| {
            let s = styles.of(doc, c);
            s.display != Display::None && !s.is_placed()
        };
        doc.nodes[n].children.iter().copied().filter(move |c| doc.is_text(*c) || has_place(*c))
    }

    /// The element whose background is that of the page.
    fn ground_of_page(&self) -> Option<usize> {
        let mut both = ["html", "body"].into_iter().filter_map(|t| self.doc.find(t));
        both.find(|n| self.style(*n).background >> 24 != 0)
    }

    fn decoration(&self, n: usize, r: Rect) -> Vec<Item> {
        decoration(n, self.style(n), r, self.ground_of_page() == Some(n))
    }

    /// Leaves marks for children that are placed by hand.
    fn holes(&mut self, n: usize) {
        for c in &self.doc.nodes[n].children {
            self.hole(*c, self.flow.x, self.flow.y);
        }
    }

    fn hole(&mut self, n: usize, x: i32, y: i32) {
        if !self.doc.is_text(n) && self.style(n).is_placed() && self.style(n).display != Display::None {
            let room = self.flow.width;
            self.items.push(Item::Mark(Mark::Hole { node: n, x, y, room }));
        }
    }

    /// How an element is drawn, if it is more than a part of what is around it.
    fn layer(&self, n: usize, s: &Style) -> Option<Layer> {
        let z = s.z.unwrap_or(0);
        Some(match s.position {
            Position::Fixed => Layer::Own(z, Some(Stay::Window)),
            Position::Sticky => {
                let top = s.inset[0].of(self.window).map(|t| Stay::Until(t, i32::MAX));
                Layer::Own(z, top)
            }
            _ if s.moved != [Length::px(0); 2] => Layer::Own(z, None),
            Position::Static if self.holders.contains(&n) || s.clips => Layer::None,
            Position::Static => return None,
            _ => s.z.map_or(Layer::Auto, |z| Layer::Own(z, None)),
        })
    }

    /// Whether `n` cuts off overflowing content on `[x, y]`.
    fn cut(&self, n: usize) -> [bool; 2] {
        let s = self.style(n);
        if s.display == Display::Inline || matches!(self.doc.tag(n), "html" | "body") {
            [false; 2]
        } else {
            s.cut
        }
    }

    fn push_clip(&mut self, cur_clip: u32, cur_stay: u32, rect: Rect, cut: [bool; 2]) -> (u32, u32) {
        if self.clips.len() >= MAX_ITEMS {
            return (cur_clip, 0);
        }
        let new = Clip::from_rect(rect, cut, 0);
        let clip = match cur_clip.checked_sub(1).and_then(|i| self.clips.get(i as usize).copied()) {
            Some(old) if self.clip_stay[cur_clip as usize - 1] == cur_stay => old.join(new),
            Some(_) => Clip { parent: cur_clip, ..new },
            None => new,
        };
        self.clips.push(clip);
        self.clip_stay.push(cur_stay);
        let id = self.clips.len() as u32;
        (id, id)
    }

    fn clamp_reach(&self, mut id: u32, mut right: i32, mut bottom: i32) -> (i32, i32) {
        while let Some(c) = id.checked_sub(1).and_then(|i| self.clips.get(i as usize)) {
            if let Some((_, x1)) = c.x {
                right = right.min(x1);
            }
            if let Some((_, y1)) = c.y {
                bottom = bottom.min(y1);
            }
            if c.parent >= id {
                break;
            }
            id = c.parent;
        }
        (right, bottom)
    }

    /// Moves what is moved from its place, resolves clips, and gives a place to what is in none.
    /// Returns the items and their parallel 1-based clip indices.
    fn settle(&mut self, mut items: Vec<Item>, outer_clip: u32, outer_stay: u32, depth: usize) -> (Vec<Item>, Vec<u32>) {
        let mut open: Vec<(usize, usize)> = Vec::new();
        let mut moves: Vec<(core::ops::Range<usize>, i32, i32)> = Vec::new();
        for i in 0..items.len() {
            match items[i] {
                Item::Mark(Mark::Open { node, .. }) => open.push((i, node)),
                Item::Mark(Mark::Close) => {
                    let Some((from, node)) = open.pop() else { continue };
                    let Item::Mark(Mark::Open { rect, .. }) = items[from] else { continue };
                    let s = self.style(node);
                    let [mut dx, mut dy] = [s.moved[0].of(rect.w).unwrap_or(0), s.moved[1].of(rect.h).unwrap_or(0)];
                    if s.position == Position::Relative {
                        let of = |i: usize| s.inset[i].of(if i % 2 == 0 { 0 } else { self.flow.width });
                        dx += of(3).or(of(1).map(|r| -r)).unwrap_or(0);
                        dy += of(0).or(of(2).map(|b| -b)).unwrap_or(0);
                    }
                    if (dx, dy) != (0, 0) {
                        moves.push((from..i + 1, dx.clamp(-20_000, 20_000), dy.clamp(-20_000, 20_000)));
                    }
                }
                _ => {}
            }
        }
        for (range, dx, dy) in moves {
            shift(&mut items[range], dx, dy);
        }
        for item in &items {
            if let Item::Mark(Mark::Open { node, rect, .. }) = item {
                self.frames.entry(*node).or_insert(*rect);
            }
        }
        for item in &mut items {
            // Only now it is known how far they go.
            if let Item::Mark(Mark::Open { node, layer: Layer::Own(_, Some(Stay::Until(_, end))), .. }) = item {
                let around = self.frames.get(&self.doc.nodes[*node].parent);
                *end = around.map_or(self.flow.y, |r| r.y + r.h);
            }
        }
        struct OpenClip {
            prev_clip: u32,
            content_clip: u32,
            content_stay: u32,
            own_left: u8,
            fixed: bool,
        }
        let mut stack: Vec<OpenClip> = Vec::new();
        let mut fixed = 0usize;
        let mut out = Vec::with_capacity(items.len());
        let mut out_clips: Vec<u32> = Vec::new();
        let push = |out: &mut Vec<Item>, out_clips: &mut Vec<u32>, item: Item, clip: u32| {
            out.push(item);
            if !out_clips.is_empty() || clip != 0 {
                out_clips.resize(out.len() - 1, 0);
                out_clips.push(clip);
            }
        };
        for item in items {
            match item {
                Item::Mark(Mark::Open { node, rect, layer, own, .. }) => {
                    let prev_clip = stack.last().map_or(outer_clip, |o| o.content_clip);
                    let prev_stay = stack.last().map_or(outer_stay, |o| o.content_stay);
                    let content_stay = if matches!(layer, Layer::Own(_, Some(_))) {
                        let s = self.next_stay;
                        self.next_stay = self.next_stay.saturating_add(1);
                        s
                    } else {
                        prev_stay
                    };
                    let cut = self.cut(node);
                    let (content_clip, own_clip) = if cut != [false; 2] {
                        let border = self.style(node).border;
                        self.push_clip(prev_clip, content_stay, padding_box(rect, border), cut)
                    } else {
                        (prev_clip, 0)
                    };
                    self.node_clip.entry(node).or_insert((content_clip, content_stay));
                    let is_fixed = matches!(layer, Layer::Own(_, Some(Stay::Window)));
                    fixed += is_fixed as usize;
                    stack.push(OpenClip { prev_clip, content_clip, content_stay, own_left: own, fixed: is_fixed });
                    push(&mut out, &mut out_clips, Item::Mark(Mark::Open { node, rect, layer, own, clip: own_clip }), 0);
                }
                Item::Mark(Mark::Close) => {
                    if let Some(o) = stack.pop() {
                        fixed = fixed.saturating_sub(o.fixed as usize);
                    }
                    push(&mut out, &mut out_clips, Item::Mark(Mark::Close), 0);
                }
                Item::Mark(Mark::Hole { node, x, y, room }) => {
                    if depth < 30 && self.lines < MAX_ITEMS as u32 {
                        let (inside, holder) = self.fill_hole(node, x, y, room);
                        let (hole_clip, hole_stay) = match holder {
                            None => (0, 0),
                            Some(h) => {
                                let mut chain = core::iter::successors(Some(h), |a| Some(self.doc.nodes[*a].parent)).take_while(|a| *a != 0);
                                chain.find_map(|a| self.node_clip.get(&a).copied()).unwrap_or((0, 0))
                            }
                        };
                        let (sub, sub_clips) = self.settle(inside, hole_clip, hole_stay, depth + 1);
                        let by = out.len();
                        out.extend(sub);
                        if !out_clips.is_empty() || !sub_clips.is_empty() {
                            out_clips.resize(by, 0);
                            out_clips.extend(sub_clips);
                            out_clips.resize(out.len(), 0);
                        }
                    }
                }
                item => {
                    let clip = match stack.last_mut() {
                        Some(o) if o.own_left > 0 => {
                            o.own_left -= 1;
                            o.prev_clip
                        }
                        Some(o) => o.content_clip,
                        None => outer_clip,
                    };
                    if fixed == 0 {
                        let span = match &item {
                            Item::Fill { rect, .. } | Item::Outline { rect, .. } | Item::Image { rect, .. } | Item::Field { rect, .. } => {
                                Some((rect.x.saturating_add(rect.w), rect.y.saturating_add(rect.h)))
                            }
                            Item::Text { x, y, w, .. } => Some((x.saturating_add(*w), *y)),
                            _ => None,
                        };
                        if let Some((right, bottom)) = span {
                            let (right, bottom) = self.clamp_reach(clip, right, bottom);
                            self.reach.0 = self.reach.0.max(if depth == 0 { right } else { 0 });
                            self.reach.1 = self.reach.1.max(bottom);
                        }
                    }
                    push(&mut out, &mut out_clips, item, clip);
                }
            }
        }
        (out, out_clips)
    }

    /// Lays out an element that is placed by hand, which would be at `x`, `y`.
    fn fill_hole(&mut self, n: usize, x: i32, y: i32, room: i32) -> (Vec<Item>, Option<usize>) {
        let (doc, s) = (self.doc, self.style(n));
        let fixed = s.position == Position::Fixed;
        let above = |n: usize| core::iter::successors(Some(doc.nodes[n].parent), |n| Some(doc.nodes[*n].parent)).take_while(|n| *n != 0);
        let holds = |n: &usize| {
            let s = self.style(*n);
            s.position != Position::Static || s.moved != [Length::px(0); 2]
        };
        let window = Rect { x: 0, y: 0, w: self.page_width, h: self.window };
        let holder = if fixed { None } else { above(n).find(holds) };
        let around = match holder {
            None => window,
            Some(h) => match self.frames.get(&h) {
                Some(r) => padding_box(*r, self.style(h).border),
                // Within a line, which has no frame: where it would be.
                None => Rect { x, y, w: room, h: 0 },
            },
        };
        let [top, right, bottom, left] = [0, 1, 2, 3].map(|i| s.inset[i].of(if i % 2 == 0 { around.h } else { around.w }));
        let margin = [0, 1, 2, 3].map(|i| s.margin[i].of(around.w));
        let sum = |i: usize| margin[i].unwrap_or(0) + margin[i + 2].unwrap_or(0);
        let (w_free, h_free) = (around.w - left.unwrap_or(0) - right.unwrap_or(0), around.h - top.unwrap_or(0) - bottom.unwrap_or(0));
        let replaced = is_replaced(doc, n);
        let edges = self.edges(s, around.w);

        let (tall, link) = (self.tall.replace(around.h), self.link.take());
        self.link = above(n).find(|a| match doc.tag(*a) {
            "a" => doc.attr(*a, "href").is_some(),
            tag => matches!(tag, "button" | "summary"),
        });
        match doc.tag(n) {
            "a" if doc.attr(n, "href").is_some() => self.link = Some(n),
            "button" => self.link = Some(n),
            _ => {}
        }
        let w = self.own_width(n, around.w).unwrap_or_else(|| {
            if left.is_some() && right.is_some() && !replaced {
                return w_free;
            }
            if replaced {
                return self.replaced_size(n, around.w).0 + edges[1] + edges[3] + sum(1);
            }
            let (min, max) = self.extent(n);
            // Next to where it would be there is as much room as there.
            let free = if left.is_none() && right.is_none() { room.max(around.w - (x - around.x)) } else { w_free };
            let widest = s.max_width.of(around.w).map_or(i32::MAX, |m| m + edges[1] + edges[3] + sum(1));
            max.min(free).max(min).min(widest)
        });
        if let (Some(_), Some(_), Length::Auto, false) = (top, bottom, s.height, replaced) {
            self.least = (h_free - sum(0)).max(0);
        }
        if doc.attr(n, "id").is_some() {
            self.items.push(Item::Anchor { node: n, y: 0 });
        }
        let outer = mem::replace(&mut self.flow, Flow::new(0, 0, around.w, n));
        self.forced = Some((w - sum(1)).max(0));
        let placed = self.block(n);
        self.finish();
        self.flow = outer;
        (self.tall, self.link, self.least) = (tall, link, 0);
        let mut items = mem::take(&mut self.items);

        let r = placed.rect;
        let place = |start: Option<i32>, end: Option<i32>, own: i32, from: i32, whole: i32, size: i32, margin: [Option<i32>; 2]| {
            let [before, after] = margin.map(|m| m.unwrap_or(0));
            match (start, end) {
                (Some(a), Some(b)) if margin == [None; 2] => from + a + (whole - a - b - size).max(0) / 2,
                (Some(a), _) => from + a + before,
                (_, Some(b)) => from + whole - b - after - size,
                _ => own + before,
            }
        };
        let to_x = place(left, right, x, around.x, around.w, r.w, [margin[3], margin[1]]);
        let to_y = place(top, bottom, y, around.y, around.h, r.h, [margin[0], margin[2]]);
        shift(&mut items, to_x - r.x, to_y - r.y);

        let r = Rect { x: to_x, y: to_y, ..r };
        // Not seen in an element that shows only what is within it.
        let mut holders = holder.into_iter().chain(holder.into_iter().flat_map(above));
        let apart = |h: usize, f: &Rect| {
            let cut = self.cut(h);
            cut[0] && (r.x >= f.x + f.w || r.x + r.w <= f.x) || cut[1] && (r.y >= f.y + f.h || r.y + r.h <= f.y)
        };
        let hidden = holders.any(|h| self.frames.get(&h).is_some_and(|f| apart(h, f)));
        let moves = s.moved != [Length::px(0); 2];
        // Without scripts nothing closes what covers the window.
        let covers = fixed && !self.boxes && r.w as i64 * r.h as i64 > window.w as i64 * window.h as i64 * 3 / 4;
        if covers || !moves && r.h > 0 && hidden {
            items.clear();
        }
        (items, holder)
    }

    fn children(&mut self, n: usize) {
        if let Some(text) = self.styles.text(n, false) {
            self.text(n, text);
        }
        let (doc, styles) = (self.doc, self.styles);
        for c in &doc.nodes[n].children {
            if doc.is_text(*c) || styles.of(doc, *c).display != Display::None {
                self.child(*c);
            }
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
        if self.style(n).is_placed() {
            let after = self.flow.line.place.map_or(0, |p| p.0 - self.flow.x + self.flow.line.w);
            let below = self.flow.margin.0 + self.flow.margin.1;
            return self.hole(n, self.flow.x + after, self.flow.y + if after == 0 { below } else { 0 });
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
                    self.wrap_line();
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
            self.wrap_line();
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
            self.wrap_line();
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
        let marked = left != 0 || right != 0 || s.position != Position::Static || !self.decoration(n, Rect::default()).is_empty();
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
        self.breaks = (self.breaks + 1).min(10);
        self.flow.commit();
        self.flow.y += self.style(self.flow.node).line();
    }

    /// Ends a line because there is no more room in it.
    fn wrap_line(&mut self) {
        self.finish_line();
        self.breaks = 0;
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
                    self.items.push(Item::Text { x: x - w - 8, y: stand, w, text, font, color, underline: false, strike: false, line: 0, breaks: 0 });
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
            if let Some(layer) = self.layer(*n, self.style(*n)) {
                // Only for what is placed in it.
                let layer = if matches!(layer, Layer::Own(..)) { Layer::Auto } else { layer };
                self.items.extend([Item::Mark(Mark::Open { node: *n, rect: *rect, layer, own: 0, clip: 0 }), Item::Mark(Mark::Close)]);
            }
            self.items.extend(self.decoration(*n, *rect));
        }

        // What is in boxes within the line has lines of its own and is there already.
        let has_text = line.pieces.iter().any(|p| matches!(&p.kind, Kind::Text { text, .. } if !text.is_empty()));
        let mut breaks = 0;
        if has_text {
            self.lines += 1;
            breaks = mem::replace(&mut self.breaks, 1);
        }
        let number = self.lines;
        // Scripts want to know where these are, too.
        let is_empty = |w: &[Piece]| matches!((&w[0].kind, &w[1].kind), (Kind::Open(a), Kind::Close(b)) if a == b);
        let empty: Vec<usize> = line.pieces.windows(2).filter(|w| self.boxes && is_empty(w)).map(|w| w[0].node).collect();
        for (p, up) in line.pieces.into_iter().zip(places) {
            let s = self.style(p.node);
            let mut area = Rect { x, y: stand - up - ascent(s.font), w: p.w, h: ascent(s.font) + descent(s.font) };
            if let (true, Kind::Text { .. }) = (self.boxes, &p.kind) {
                let node = if self.doc.is_text(p.node) { self.doc.nodes[p.node].parent } else { p.node };
                self.items.push(Item::Box { node, rect: area });
            }
            match p.kind {
                Kind::Open(node) if empty.contains(&node) => self.items.push(Item::Box { node, rect: area }),
                Kind::Text { text, .. } if !s.hidden && !text.is_empty() => {
                    let (underline, strike) = (s.underline, s.strike);
                    self.items.push(Item::Text { x, y: stand - up, w: p.w, text, font: s.font, color: s.color, underline, strike, line: number, breaks });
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
        let mut placed = Placed { rect: Rect { x, y, w: width, h: 0 }, at: self.items.len(), node: 0, pressed: false, bare: false };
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
        let least_whole = mem::take(&mut self.least);
        let around_tall = self.tall;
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
        let layer = self.layer(n, s);
        let decoration = self.decoration(n, Rect::default());
        if let Some(layer) = layer {
            let own = decoration.len() as u8 + self.link.is_some() as u8 + self.boxes as u8;
            self.items.push(Item::Mark(Mark::Open { node: n, rect: Rect::default(), layer, own, clip: 0 }));
        }
        self.items.extend(decoration);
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
        // The margins of what is in a separate box stay in it.
        let separate = !replaced && (forced.is_some() || s.clips);
        if separate {
            self.flow.commit();
        }
        let inside_top = self.flow.y;
        // Percents are of the height of the outer box, if that is known.
        let height = |l: Length| match around_tall {
            _ if replaced => 0,
            None if l.has_percent() => 0,
            whole => l.of(whole.unwrap_or(0)).unwrap_or(0),
        };
        let upright = edges[0] + edges[2];
        let least = height(s.height).max(height(s.min_height)) - if s.border_box { upright } else { 0 };
        let least = least.max(least_whole - upright);
        let known = s.height != Length::Auto && (around_tall.is_some() || !s.height.has_percent());
        if !replaced {
            self.tall = (known || least_whole > 0).then_some(least.max(0));
        }
        self.contents(n, s, least);
        self.finish_line();
        if separate {
            self.flow.commit();
        }
        self.tall = around_tall;
        (self.flow.x, self.flow.width, self.flow.node) = around;

        if s.holds_floats {
            let ends = self.flow.floats.iter().filter(|f| f.0.y >= inside_top && f.0.x >= x && f.0.x < x + w);
            if let Some(end) = ends.map(|f| f.0.y + f.0.h).max().filter(|e| *e > self.flow.y) {
                self.flow.commit();
                self.flow.y = self.flow.y.max(end);
            }
        }
        if edges[2] > 0 || least > 0 {
            self.flow.commit();
            let top = self.flow.first.unwrap_or(self.flow.y) + edges[0];
            self.flow.y = self.flow.y.max(top + least) + edges[2];
        }
        let top = self.flow.first.unwrap_or(self.flow.y);
        if self.cut(n)[1] && !replaced {
            let max_h = (s.max_height != Length::Auto && (around_tall.is_some() || !s.max_height.has_percent()))
                .then(|| height(s.max_height) - if s.border_box { upright } else { 0 });
            let own_h = if known {
                Some(height(s.height) - if s.border_box { upright } else { 0 })
            } else if least_whole > 0 {
                Some(least_whole - upright)
            } else {
                None
            };
            let min_h = (height(s.min_height) - if s.border_box { upright } else { 0 }).max(0);
            let cap = match (own_h, max_h) {
                (Some(h), Some(m)) => Some(h.min(m).max(min_h)),
                (Some(h), None) => Some(h.max(min_h)),
                (None, Some(m)) => Some(m.max(min_h)),
                (None, None) => None,
            };
            if let Some(c) = cap {
                self.flow.y = self.flow.y.min(top + (edges[0] + c + edges[2]).max(0));
            }
        }
        self.flow.first = outer_first.or(self.flow.first);
        self.flow.margin.add(s.margin[2].of(whole).unwrap_or(0));
        self.flow.y = self.flow.y.min(1_000_000_000);
        let placed = Placed { rect: Rect { x, y: top, w, h: self.flow.y.max(top) - top }, at, node: n, pressed: pressed.is_some(), bare: false };
        self.decorate(placed);
        if layer.is_some() {
            self.items.push(Item::Mark(Mark::Close));
        }
        placed
    }

    fn decorate(&mut self, p: Placed) {
        if p.node != 0 {
            let mut at = p.at;
            if let Some(Item::Mark(Mark::Open { node, rect, .. })) = self.items.get_mut(at).filter(|_| !p.bare) {
                if *node == p.node {
                    *rect = p.rect;
                    at += 1;
                }
            }
            for item in self.decoration(p.node, p.rect) {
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

    /// `least`: the height that this fills at least.
    fn contents(&mut self, n: usize, s: &'a Style, least: i32) {
        if is_replaced(self.doc, n) {
            return self.replaced(n);
        }
        if self.doc.tag(n) == "input" {
            let usual = if self.doc.field_kind(n).eq_ignore_ascii_case("reset") { "Reset" } else { "Submit" };
            return self.text(n, self.doc.attr(n, "value").or(self.doc.attr(n, "alt")).unwrap_or(usual));
        }
        if matches!(s.display, Display::Flex | Display::Grid | Display::Table) {
            self.holes(n);
        }
        match s.display {
            Display::ListItem => {
                let number = self.number(n);
                self.flow.marker = Some(marker(s.marker, number));
                self.children(n);
                self.finish_line();
                self.flow.marker = None;
            }
            Display::Flex if !s.column => self.flex(n, s, least),
            Display::Flex => self.column(n, s, least),
            Display::Grid if s.tracks.len() > 1 || matches!(s.tracks[..], [Track::Fill(_)]) || !s.areas.is_empty() => self.grid(n, s, least),
            Display::Grid if self.shown(n).any(|c| !self.doc.is_text(c) && self.style(c).place.iter().any(|p| p.from.is_some())) => self.grid(n, s, least),
            Display::Grid => self.column(n, s, least),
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
            "svg" => Some(self.images.get(&n).copied().unwrap_or((24, 24))),
            "audio" => Some((300, 40)),
            "iframe" => Some((300, 150)),
            "video" => {
                let side = |name| doc.attr(n, name).and_then(|v| v.trim().parse::<i32>().ok()).filter(|v| (0..=16_000).contains(v));
                let own = self.images.get(&n).copied().filter(|own| own.0 > 0 && own.1 > 0);
                let (w, h) = own.unwrap_or((300, 150));
                Some(match (side("width"), side("height")) {
                    (Some(w), Some(h)) => (w, h),
                    (Some(to), None) => (to, own.map_or(150, |_| (to as i64 * h as i64 / w as i64) as i32)),
                    (None, Some(to)) => (own.map_or(300, |_| (to as i64 * w as i64 / h as i64) as i32), to),
                    (None, None) => (w, h),
                })
            }
            "canvas" => {
                let side = |name, usual| doc.attr(n, name).and_then(|v| v.trim().parse::<i32>().ok()).filter(|v| (0..=16_000).contains(v)).unwrap_or(usual);
                Some((side("width", 300), side("height", 150)))
            }
            "textarea" => Some((count("cols", 30) * 8 + 16, count("rows", 3) * (s.font.size as i32 * 5 / 4) + 12)),
            "select" => {
                let widest = doc.nodes[n].children.iter().map(|o| self.measure.width(doc.text(*o).trim(), s.font)).max();
                Some((widest.unwrap_or(0).clamp(30, 400) + 34, line))
            }
            "input" if matches!(doc.field_kind(n), "checkbox" | "radio") => return (16, 16),
            "input" => Some((count("size", 20) * 8 + 16, line)),
            _ => Some((120, 14)),
        };
        let field = !matches!(doc.tag(n), "img" | "svg" | "canvas" | "video");
        let (nw, nh) = natural.unwrap_or((0, 0));
        let width = s.width.of(whole);
        let height = match self.tall {
            Some(tall) => s.height.of(tall),
            None => s.height.of(0).filter(|_| !s.height.has_percent()),
        };
        let (mut w, mut h) = match (width, height) {
            (Some(w), Some(h)) => (w, h),
            (Some(w), None) if field => (w, nh),
            (None, Some(h)) if field => (nw, if doc.tag(n) == "iframe" { h } else { h.max(line) }),
            (Some(w), None) => (w, if nw > 0 { (w as i64 * nh as i64 / nw as i64) as i32 } else { 0 }),
            (None, Some(h)) => (if nh > 0 { (h as i64 * nw as i64 / nh as i64) as i32 } else { h }, h),
            (None, None) => (nw, nh),
        };
        // Pictures are never wider than what they are in: nothing is cut off on a phone.
        let most = s.max_width.of(whole).unwrap_or(whole).min(whole).max(0);
        if w > most {
            // What is cut to its place keeps its height.
            let cut = height.is_some() && s.fit != Fit::None;
            h = if field || w == 0 || cut { h } else { (h as i64 * most as i64 / w as i64) as i32 };
            w = most;
        }
        if field && doc.tag(n) != "iframe" {
            h = h.max(line.min(nh));
        }
        if doc.tag(n) == "img" {
            let least = |l: Length, whole| if l.has_percent() { 0 } else { l.of(whole).unwrap_or(0) };
            (w, h) = (w.max(least(s.min_width, 0)), h.max(least(s.min_height, 0)));
        }
        (w.clamp(0, 10_000), h.clamp(0, 20_000))
    }

    fn replaced(&mut self, n: usize) {
        let s = self.style(n);
        let edges = self.edges(s, self.flow.width);
        let whole = self.flow.width + if s.border_box { edges[1] + edges[3] } else { 0 };
        let (mut w, h) = self.replaced_size(n, whole);
        if !matches!(self.doc.tag(n), "img" | "svg" | "canvas" | "audio" | "video" | "iframe") && !(w == 16 && h == 16) {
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
                "img" | "svg" | "canvas" => self.items.push(Item::Image { node: n, rect }),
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
    /// `least`: how high the row is at least.
    fn row(&mut self, members: &[(usize, i32, i32)], y: i32, items: Align, least: i32) -> i32 {
        let mut done = Vec::new();
        for (n, x, w) in members {
            let from = self.items.len();
            let (h, placed) = self.member(*n, *x, y, *w);
            done.push((*n, from..self.items.len(), h, placed));
        }
        let tallest = done.iter().map(|d| d.2).max().unwrap_or(0).max(least);
        for (n, range, h, placed) in done {
            self.align(n, range, tallest - h, placed, items);
        }
        tallest
    }

    /// Uses the free height below a box.
    fn align(&mut self, n: usize, range: core::ops::Range<usize>, free: i32, mut placed: Placed, items: Align) {
        let own = if self.doc.is_text(n) { None } else { self.style(n).align_self };
        match own.unwrap_or(items) {
            _ if free <= 0 => {}
            Align::Center => shift(&mut self.items[range], 0, free / 2),
            Align::End => shift(&mut self.items[range], 0, free),
            Align::Stretch if placed.node != 0 && self.style(placed.node).height == Length::Auto && !is_replaced(self.doc, n) => {
                placed.rect.h += free;
                self.decorate(placed);
            }
            _ => {}
        }
    }

    fn flex(&mut self, n: usize, s: &'a Style, least: i32) {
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
                if let Some(said) = c.min_width.of(whole) {
                    least = said;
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
            // One row uses all of the height.
            let least = if rest.is_empty() && count as usize == sizes.len() { least } else { 0 };
            y += self.row(&places, y, s.items, least);
            if !rest.is_empty() {
                y += s.gap[0];
            }
        }
        self.flow.y = y;
    }

    fn column(&mut self, n: usize, s: &'a Style, least: i32) {
        let members = self.members(n);
        self.flow.commit();
        let (top, mut starts) = (self.flow.y, Vec::new());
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
            starts.push(self.items.len());
            let (h, _) = self.member(m, left + x, self.flow.y, w);
            self.flow.y += h;
        }
        // Room that is left goes between them, or above.
        let free = top + least - self.flow.y;
        if free > 0 && s.display == Display::Flex && !starts.is_empty() {
            let count = starts.len() as i32;
            let (first, each) = match s.justify {
                Align::Center => (free / 2, 0),
                Align::End => (free, 0),
                Align::Between if count > 1 => (0, free / (count - 1)),
                Align::Around => (free / count / 2, free / count),
                _ => (0, 0),
            };
            starts.push(self.items.len());
            for (i, range) in starts.windows(2).enumerate() {
                shift(&mut self.items[range[0]..range[1]], 0, first + each * i as i32);
            }
            self.flow.y += first + each * (count - 1);
        }
    }

    /// The columns of a grid, how many rows it has, and where each member goes: first row
    /// and column, and how many of these.
    fn cells(&mut self, n: usize, s: &'a Style, whole: i32) -> (Vec<Track>, usize, Vec<(usize, [usize; 4])>) {
        let members = self.members(n);
        let gap = s.gap[1];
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
        let named = s.areas.iter().map(Vec::len).max().unwrap_or(0);
        let wanted = |c: &usize| if self.doc.is_text(*c) { 1 } else {
            let p = self.style(*c).place[1];
            p.from.map_or(1, |f| f as usize - 1 + p.span.max(1)).min(24)
        };
        let count = members.iter().map(wanted).max().unwrap_or(1).max(named).max(tracks.len()).max(1);
        tracks.resize(count, Track::Auto);

        let mut taken: Vec<Vec<bool>> = Vec::new();
        let mut cells: Vec<(usize, [usize; 4])> = Vec::new();
        let is_free = |taken: &Vec<Vec<bool>>, [row, column, down, span]: [usize; 4]| {
            (row..row + down).all(|r| taken.get(r).is_none_or(|t| !t[column..column + span].contains(&true)))
        };
        let (mut row, mut column) = (0, 0);
        for m in members {
            let c = self.style(m);
            let text = self.doc.is_text(m);
            let mut place = None;
            if !text && !c.area.is_empty() {
                let has = |r: &Vec<String>| r.contains(&c.area);
                if let (Some(top), Some(end)) = (s.areas.iter().position(has), s.areas.iter().rposition(has)) {
                    let cells = &s.areas[top];
                    let from = cells.iter().position(|a| *a == c.area).unwrap_or(0);
                    let to = cells.iter().rposition(|a| *a == c.area).unwrap_or(0);
                    place = Some([top, from, end + 1 - top, to + 1 - from]);
                }
            }
            let place = place.unwrap_or_else(|| {
                let [down, across] = if text { [crate::style::Place { from: None, span: 1 }; 2] } else { c.place };
                let from = across.from.map(|f| (f as usize - 1).min(count - 1));
                let span = if across.span == 0 { count - from.unwrap_or(0) } else { across.span.min(count - from.unwrap_or(0)) };
                let rows = if down.span == 0 { s.areas.len().max(s.rows.len()).max(1) } else { down.span };
                if let Some(top) = down.from.map(|f| f as usize - 1) {
                    let at = from.or_else(|| (0..=count - span).find(|c| is_free(&taken, [top, *c, rows, span]))).unwrap_or(0);
                    return [top, at, rows, span];
                }
                // The next free place, row after row.
                loop {
                    if let Some(from) = from {
                        row += (column > from) as usize;
                        column = from;
                    }
                    if column + span > count {
                        (row, column) = (row + 1, 0);
                        continue;
                    }
                    if is_free(&taken, [row, column, rows, span]) {
                        return [row, column, rows, span];
                    }
                    if from.is_some() { row += 1 } else { column += 1 }
                }
            });
            let end = place[0] + place[2];
            if taken.len() < end {
                taken.resize(end, alloc::vec![false; count]);
            }
            for t in &mut taken[place[0]..end] {
                t[place[1]..place[1] + place[3]].fill(true);
            }
            cells.push((m, place));
        }
        (tracks, taken.len(), cells)
    }

    /// The least and the wanted width of what is in a grid.
    fn grid_extent(&mut self, n: usize, s: &'a Style) -> (i32, i32) {
        let (tracks, _, cells) = self.cells(n, s, 0);
        let gap = s.gap[1];
        let mut sizes: Vec<(i32, i32)> = tracks.iter().map(|t| match t {
            Track::Px(l) if !l.has_percent() => l.of(0).map_or((0, 0), |w| (w.max(0), w.max(0))),
            _ => (0, 0),
        }).collect();
        let mut wide = Vec::new();
        for (m, [_, c, _, span]) in cells {
            let size = self.extent(m);
            match tracks[c] {
                _ if span > 1 => wide.push((c, span, size)),
                Track::Px(l) if !l.has_percent() => {}
                _ => sizes[c] = (sizes[c].0.max(size.0), sizes[c].1.max(size.1)),
            }
        }
        // Shares keep their proportions.
        let part = tracks.iter().zip(&sizes).fold(0.0f32, |most, (t, size)| if let Track::Share(n) = t { most.max(size.1 as f32 / n.max(1.0)) } else { most });
        for (t, size) in tracks.iter().zip(&mut sizes) {
            if let Track::Share(n) = t {
                size.1 = size.1.max((part * n) as i32);
            }
        }
        for (c, span, (min, max)) in wide {
            let gaps = gap * (span as i32 - 1);
            let have = sizes[c..c + span].iter().fold((gaps, gaps), |sum, size| (sum.0 + size.0, sum.1 + size.1));
            let last = &mut sizes[c + span - 1];
            (last.0, last.1) = (last.0 + (min - have.0).max(0), last.1 + (max - have.1).max(0));
        }
        let gaps = gap * (sizes.len() as i32 - 1);
        let sum = sizes.iter().fold((gaps, gaps), |sum, size| ((sum.0 + size.0).min(100_000), (sum.1 + size.1).min(100_000)));
        (sum.0, sum.1.max(sum.0))
    }

    fn grid(&mut self, n: usize, s: &'a Style, least: i32) {
        self.flow.commit();
        let (left, whole, gap) = (self.flow.x, self.flow.width, s.gap[1]);
        let (tracks, rows, cells) = self.cells(n, s, whole);
        let count = tracks.len();
        let mut widths: Vec<i32> = tracks.iter().map(|t| if let Track::Px(l) = t { l.of(whole).unwrap_or(0).max(0) } else { 0 }).collect();
        let shares: Vec<f32> = tracks.iter().map(|t| if let Track::Share(n) = t { *n } else { 0.0 }).collect();
        let gaps = gap * (count as i32 - 1);
        let mut narrowest = alloc::vec![0; count];
        for (m, [_, c, _, span]) in &cells {
            if *span == 1 && tracks[*c] == Track::Auto {
                let (min, max) = self.extent(*m);
                (widths[*c], narrowest[*c]) = (widths[*c].max(max), narrowest[*c].max(min));
            }
        }
        let free = whole - gaps - widths.iter().sum::<i32>();
        if free < 0 {
            let give: Vec<f32> = widths.iter().zip(&narrowest).zip(&tracks).map(|((w, n), t)| if *t == Track::Auto { (w - n).max(0) as f32 } else { 0.0 }).collect();
            let most = give.iter().sum::<f32>() as i32;
            widths.iter_mut().zip(share((-free).min(most), &give)).for_each(|(w, less)| *w -= less);
        } else if shares.iter().any(|s| *s > 0.0) {
            widths.iter_mut().zip(share(free, &shares)).for_each(|(w, more)| *w += more);
        } else if matches!(s.justify, Align::Start | Align::Stretch) {
            let open: Vec<f32> = tracks.iter().map(|t| (*t == Track::Auto) as u8 as f32).collect();
            widths.iter_mut().zip(share(free, &open)).for_each(|(w, more)| *w += more);
        }
        let used = gaps + widths.iter().sum::<i32>();
        let mut lefts = Vec::from([left + if s.justify == Align::Center { (whole - used).max(0) / 2 } else { 0 }]);
        for w in &widths {
            lefts.push(lefts[lefts.len() - 1] + w + gap);
        }

        // Each at the top first; then it is known how high the rows are.
        let y = self.flow.y;
        let mut heights: Vec<i32> = (0..rows).map(|r| match s.rows.get(r) {
            Some(Track::Px(l)) if !l.has_percent() => l.of(0).unwrap_or(0).max(0),
            _ => 0,
        }).collect();
        let mut done = Vec::new();
        for (m, [r, c, down, span]) in cells {
            let from = self.items.len();
            let (h, placed) = self.member(m, lefts[c], y, lefts[c + span] - gap - lefts[c]);
            done.push((m, from..self.items.len(), h, placed, r, down));
        }
        done.sort_by_key(|d| d.5);
        for (_, _, h, _, r, down) in &done {
            let missing = h - s.gap[0] * (*down as i32 - 1) - heights[*r..r + down].iter().sum::<i32>();
            if missing > 0 {
                heights[r + down - 1] += missing;
            }
        }
        let spare = least - heights.iter().sum::<i32>() - s.gap[0] * (heights.len() as i32 - 1);
        if spare > 0 && !heights.is_empty() {
            let of = |r: usize| match s.rows.get(r) {
                Some(Track::Share(n)) => *n,
                Some(Track::Px(_)) => 0.0,
                _ => 0.001,
            };
            let weights: Vec<f32> = (0..heights.len()).map(of).collect();
            heights.iter_mut().zip(share(spare, &weights)).for_each(|(h, more)| *h += more);
        }
        let mut tops = Vec::from([0]);
        for h in &heights {
            tops.push(tops[tops.len() - 1] + h + s.gap[0]);
        }
        for (m, range, h, mut placed, r, down) in done {
            shift(&mut self.items[range.clone()], 0, tops[r]);
            placed.rect.y += tops[r];
            self.align(m, range, tops[r + down] - s.gap[0] - tops[r] - h, placed, s.items);
        }
        self.flow.y = y + (tops[tops.len() - 1] - s.gap[0]).max(0);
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
                self.items.extend(self.decoration(ground, Rect::default()));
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
            grounds.push(Placed { rect: Rect { x: left, y, w: lefts[widths.len()] - left, h }, at, node: ground, pressed: false, bare: true });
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
                Display::Grid => self.grid_extent(n, s),
                Display::Flex => {
                    let members = self.members(n);
                    let gaps = s.gap[1] * (members.len() as i32 - 1).max(0);
                    let (mut least, mut widest, mut sum_least, mut sum) = (0, 0, gaps, gaps);
                    for m in members {
                        let (min, max) = self.extent(m);
                        (least, widest) = (least.max(min), widest.max(max));
                        (sum_least, sum) = ((sum_least + min).min(100_000), (sum + max).min(100_000));
                    }
                    match () {
                        _ if s.column => (least, widest),
                        _ if s.wraps => (least, sum),
                        _ => (sum_least, sum),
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
