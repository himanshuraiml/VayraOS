//! Style sheets: which rules there are, and to which elements they apply.

use alloc::boxed::Box;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::cell::OnceCell;

use crate::html::Document;

const MAX_RULES: usize = 60_000;

/// Every `step`th child, beginning with the `start`th.
#[derive(Debug, Clone)]
struct Count {
    step: i32,
    start: i32,
    /// Only those with the same tag count.
    alike: bool,
    from_end: bool,
}

#[derive(Debug, Default, Clone)]
struct Simple {
    tag: String,
    id: String,
    classes: Vec<String>,
    attrs: Vec<(String, Option<(u8, String)>)>,
    first: bool,
    last: bool,
    counts: Vec<Count>,
    root: bool,
    /// Something that is never so here, such as having been visited.
    never: bool,
    /// The mouse is over it.
    hover: bool,
    not: Vec<Simple>,
    /// One of each of these.
    any: Vec<Vec<Simple>>,
    /// Not the element, but text before (`false`) or after what is in it.
    text: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Link {
    Inside,
    Child,
    /// Directly after.
    Next,
    After,
}

/// From right to left; each with its relation to the one before.
#[derive(Debug, Clone)]
struct Selector {
    parts: Vec<(Link, Simple)>,
    weight: u32,
    needed: Around,
}

/// Where the next address in `url(...)` starts and ends, without quotes.
pub fn address_ends(text: &str) -> Option<(usize, usize)> {
    let b = text.as_bytes();
    let at = b.windows(4).position(|w| w.eq_ignore_ascii_case(b"url("))? + 4;
    let at = at + text[at..].len() - text[at..].trim_start().len();
    let (from, end) = match b.get(at)? {
        q @ (b'"' | b'\'') => (at + 1, *q as char),
        _ => (at, ')'),
    };
    let to = from + text[from..].find(end).unwrap_or(text.len() - from);
    Some((from, from + text[from..to].trim_end().len()))
}

/// Property name, value (with `url(data:...)` bodies cleared for background properties),
/// whether `!important`, and the extracted `data:` picture address shared across elements.
pub type Declaration = (String, String, bool, Option<Rc<str>>);

/// Which tags, classes and ids there may be among the elements around one. If it says no,
/// there is none; if it says yes, one has to look.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Around([u64; 4]);

impl Around {
    fn add(&mut self, which: usize, name: &str) {
        let hash = name.bytes().fold(0x811C_9DC5 ^ which as u32, |h, b| (h ^ b as u32).wrapping_mul(0x0100_0193));
        let bit = (hash ^ hash >> 15) as usize % 256;
        self.0[bit / 64] |= 1 << (bit % 64);
    }

    /// For what is inside of an element.
    pub fn inside(mut self, doc: &Document, n: usize) -> Self {
        self.add(TAG, doc.tag(n));
        if let Some(id) = doc.attr(n, "id") {
            self.add(ID, id);
        }
        doc.attr(n, "class").unwrap_or("").split_ascii_whitespace().for_each(|c| self.add(CLASS, c));
        self
    }

    fn has(&self, needed: &Self) -> bool {
        self.0.iter().zip(needed.0).all(|(has, needs)| has & needs == needs)
    }
}

/// What must be around an element for a selector to apply.
fn needed(parts: &[(Link, Simple)]) -> Around {
    let mut out = Around::default();
    for pair in parts.windows(2) {
        if matches!(pair[0].0, Link::Inside | Link::Child) {
            let s = &pair[1].1;
            if !s.tag.is_empty() {
                out.add(TAG, &s.tag);
            }
            if !s.id.is_empty() {
                out.add(ID, &s.id);
            }
            s.classes.iter().for_each(|c| out.add(CLASS, c));
        }
    }
    out
}

const TAG: usize = 0;
const CLASS: usize = 1;
const ID: usize = 2;

/// A piece of the text of a sheet, and what it means once somebody asked. Large sites have
/// ten thousands of rules, of which a page uses a few hundred.
struct Lazy<T> {
    from: u32,
    to: u32,
    ready: OnceCell<T>,
}

impl<T> Lazy<T> {
    /// Keeps `piece` at the end of `all`.
    fn new(all: &mut String, piece: &str) -> Self {
        let from = all.len() as u32;
        all.push_str(piece);
        Self { from, to: all.len() as u32, ready: OnceCell::new() }
    }

    fn get(&self, all: &str, read: impl FnOnce(&str) -> T) -> &T {
        self.ready.get_or_init(|| read(&all[self.from as usize..self.to as usize]))
    }
}

#[derive(Default)]
pub struct Sheet {
    /// Of all rules that can apply.
    all: String,
    /// Each with its block.
    selectors: Vec<(Lazy<Option<Box<Selector>>>, u32)>,
    blocks: Vec<Lazy<Vec<Declaration>>>,
    /// Selectors by the id, class or tag that their last part needs.
    index: [BTreeMap<String, Vec<u32>>; 3],
    /// The same for those that add text.
    text_index: [BTreeMap<String, Vec<u32>>; 3],
    /// `--name: value`, as far as they are for the whole page. Elements may have others.
    pub variables: BTreeMap<String, String>,
    /// Tag, id and one class of what may look different under the mouse.
    hovers: BTreeSet<(String, String, String)>,
}

fn without_comments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some((before, after)) = rest.split_once("/*") {
        out.push_str(before);
        rest = after.split_once("*/").map_or("", |(_, r)| r);
    }
    out + rest
}

/// The position of the first of `wanted` that is not in a string or in brackets.
fn find_outside(text: &str, wanted: &[u8]) -> Option<usize> {
    let (mut quote, mut depth, mut escaped) = (0, 0, false);
    for (i, b) in text.bytes().enumerate() {
        if escaped {
            escaped = false;
        } else if b == b'\\' {
            escaped = true;
        } else if quote != 0 {
            if b == quote {
                quote = 0;
            }
        } else if depth == 0 && wanted.contains(&b) {
            return Some(i);
        } else {
            match b {
                b'"' | b'\'' => quote = b,
                b'(' | b'[' => depth += 1,
                b')' | b']' => depth = (depth - 1).max(0),
                _ => {}
            }
        }
    }
    None
}

/// Splits after `{` into the content of the block and the rest.
fn block(text: &str) -> (&str, &str) {
    let (mut depth, mut from) = (0, 0);
    while let Some(i) = find_outside(&text[from..], b"{}") {
        let at = from + i;
        match (text.as_bytes()[at], depth) {
            (b'{', _) => depth += 1,
            (_, 0) => return (&text[..at], &text[at + 1..]),
            _ => depth -= 1,
        }
        from = at + 1;
    }
    (text, "")
}

/// Whether a media query fits a light screen of this width.
pub fn media(query: &str, width: i32) -> bool {
    query.split(',').any(|q| {
        let q = q.split_ascii_whitespace().collect::<Vec<_>>().join(" ").to_ascii_lowercase();
        if let Some(q) = q.strip_prefix("not ") {
            return !media(q, width);
        }
        q.split(" and ").all(|part| {
            let part = part.trim().trim_start_matches("only ").trim();
            let Some(feature) = part.strip_prefix('(').and_then(|p| p.strip_suffix(')')) else {
                return matches!(part, "" | "all" | "screen");
            };
            let Some((name, value)) = feature.split_once(':') else {
                // `(width >= 600px)`
                let limit = |op: &str| feature.split_once(op).and_then(|(n, v)| (n.trim() == "width").then(|| pixels(v))?);
                return match (limit(">="), limit("<=")) {
                    (Some(min), _) => width >= min,
                    (_, Some(max)) => width <= max,
                    _ => matches!(feature.trim(), "color" | "hover"),
                };
            };
            match (name.trim(), value.trim()) {
                ("min-width", v) => pixels(v).is_some_and(|v| width >= v),
                ("max-width", v) => pixels(v).is_some_and(|v| width <= v),
                ("prefers-color-scheme", v) => v == "light",
                ("prefers-reduced-motion", v) => v == "reduce",
                _ => false,
            }
        })
    })
}

fn pixels(v: &str) -> Option<i32> {
    let v = v.trim();
    let end = v.find(|c: char| !c.is_ascii_digit() && c != '.' && c != '-').unwrap_or(v.len());
    let n: f32 = v[..end].parse().ok()?;
    match &v[end..] {
        "px" | "" => Some(n as i32),
        "em" | "rem" => Some((n * 16.0) as i32),
        _ => None,
    }
}

/// Finds `(addr_start, addr_end, url_end)` after `url(`, honoring quotes and escapes.
fn url_span(text: &str, body_start: usize) -> Option<(usize, usize, usize)> {
    let bytes = text.as_bytes();
    let at = body_start + text[body_start..].len() - text[body_start..].trim_start().len();
    match *bytes.get(at)? {
        quote @ (b'"' | b'\'') => {
            let addr_start = at + 1;
            let (mut i, mut escaped) = (addr_start, false);
            let addr_end = loop {
                let &b = bytes.get(i)?;
                if escaped {
                    escaped = false;
                } else if b == b'\\' {
                    escaped = true;
                } else if b == quote {
                    break i;
                }
                i += 1;
            };
            let after = i + 1;
            let after = after + text[after..].len() - text[after..].trim_start().len();
            (*bytes.get(after)? == b')').then_some((addr_start, addr_end, after + 1))
        }
        _ => {
            let rel = bytes[at..].iter().position(|&b| b == b')')?;
            Some((at, at + rel, at + rel + 1))
        }
    }
}

/// Replaces each `url(data:...)` body with empty `url()` and returns the last picture's
/// `data:` address out-of-band, so matching elements share one copy and never scan it.
fn extract_data(value: &str) -> Option<(String, Option<Rc<str>>)> {
    let bytes = value.as_bytes();
    let mut out = String::new();
    let mut last: Option<&str> = None;
    let mut i = 0;
    let mut has_data = false;
    while i < bytes.len() {
        let Some(rel) = bytes[i..].windows(4).position(|w| w.eq_ignore_ascii_case(b"url(")) else {
            out.push_str(&value[i..]);
            break;
        };
        let body_start = i + rel + 4;
        let Some((addr_start, addr_end, url_end)) = url_span(value, body_start) else {
            out.push_str(&value[i..]);
            break;
        };
        let addr = value[addr_start..addr_end].trim();
        if crate::is_data(addr) {
            has_data = true;
            out.push_str(&value[i..body_start]);
            out.push(')');
            last = (addr.len() <= crate::MAX_DATA).then_some(addr);
        } else {
            out.push_str(&value[i..url_end]);
            last = None;
        }
        i = url_end;
    }
    has_data.then(|| (out, last.map(Rc::from)))
}

pub fn declarations(text: &str) -> Vec<Declaration> {
    let mut out = Vec::new();
    let mut rest = text;
    while !rest.trim().is_empty() && out.len() < 5000 {
        let (one, after) = match find_outside(rest, b";") {
            Some(i) => (&rest[..i], &rest[i + 1..]),
            None => (rest, ""),
        };
        rest = after;
        let Some((name, value)) = one.split_once(':') else { continue };
        let (name, value) = (name.trim(), value.trim());
        let important = value.as_bytes().last_chunk::<9>().is_some_and(|t| t.eq_ignore_ascii_case(b"important"));
        let value = if important { value[..value.len() - 9].trim_end().trim_end_matches('!').trim_end() } else { value };
        if !name.is_ascii() {
            continue;
        }
        let is_ground = name.eq_ignore_ascii_case("background") || name.eq_ignore_ascii_case("background-image");
        let (value, data) = match is_ground.then(|| extract_data(value)).flatten() {
            Some((short, data)) => (short, data),
            None => {
                if value.len() >= 2000 {
                    continue;
                }
                (String::from(value), None)
            }
        };
        if value.len() < 2000 {
            let name = if name.starts_with("--") { name.into() } else { name.to_ascii_lowercase() };
            out.push((name, value, important, data));
        }
    }
    out
}

impl Sheet {
    /// Adds the rules of a style sheet, for a window of this width.
    pub fn add(&mut self, text: &str, width: i32) {
        self.add_rules(&without_comments(text), width, 0);
    }

    fn add_rules(&mut self, mut rest: &str, width: i32, depth: usize) {
        while let Some(at) = find_outside(rest, b"{;}") {
            let (head, after) = (rest[..at].trim(), &rest[at + 1..]);
            if rest.as_bytes()[at] != b'{' {
                rest = after; // `@import ...;` and the like, or a stray bracket.
                continue;
            }
            let (content, after) = block(after);
            rest = after;
            if self.selectors.len() > MAX_RULES {
                return;
            }
            if let Some(rule) = head.strip_prefix('@') {
                let (name, about) = rule.split_at(rule.find([' ', '(']).unwrap_or(rule.len()));
                let enter = match name {
                    "media" => media(about, width),
                    "supports" => !about.contains("not ") && !about.contains("subgrid"),
                    "layer" => true,
                    _ => false,
                };
                if enter && depth < 8 {
                    self.add_rules(content, width, depth + 1);
                }
                continue;
            }
            if head.split(',').any(|s| matches!(s.trim(), ":root" | "html" | "body" | ":host")) {
                let declared = declarations(content);
                for d in declared.iter().filter(|d| d.0.starts_with("--")) {
                    self.variables.insert(d.0.clone(), d.1.clone());
                }
            }
            self.blocks.push(Lazy::new(&mut self.all, content));
            let mut heads = head;
            while !heads.is_empty() {
                let end = find_outside(heads, b",").unwrap_or(heads.len());
                if let Some(s) = selector(&heads[..end]).filter(|s| !s.parts.iter().any(|p| p.1.never)) {
                    for (_, p) in s.parts.iter().filter(|p| p.1.has_hover()) {
                        self.hovers.insert((p.tag.clone(), p.id.clone(), p.classes.first().cloned().unwrap_or_default()));
                    }
                    let first = &s.parts[0].1;
                    let index = if first.text.is_some() { &mut self.text_index } else { &mut self.index };
                    let (which, name) = key(first);
                    match index[which].get_mut(name) {
                        Some(list) => list.push(self.selectors.len() as u32),
                        None => drop(index[which].insert(name.into(), Vec::from([self.selectors.len() as u32]))),
                    }
                    self.selectors.push((Lazy::new(&mut self.all, &heads[..end]), self.blocks.len() as u32 - 1));
                }
                heads = heads.get(end + 1..).unwrap_or("");
            }
        }
    }

    /// Whether any rule asks for the mouse.
    pub fn has_hover(&self) -> bool {
        !self.hovers.is_empty()
    }

    /// Whether something may look different because the mouse came to one of these or left it.
    pub fn hover_matters(&self, doc: &Document, nodes: &[usize]) -> bool {
        self.hovers.iter().any(|(tag, id, class)| {
            nodes.iter().any(|n| {
                let has = |name: &str, want: &str| doc.attr(*n, name).is_some_and(|v| v.split_ascii_whitespace().any(|w| w == want));
                (tag.is_empty() || doc.tag(*n) == tag) && (id.is_empty() || doc.attr(*n, "id") == Some(id)) && (class.is_empty() || has("class", class))
            })
        })
    }

    /// All declarations for an element, the strongest last. Important ones follow the rest.
    pub fn matching(&self, doc: &Document, n: usize, around: &Around) -> Vec<&Declaration> {
        self.matching_for(doc, n, around, None)
    }

    /// Whether an empty box after what is in an element goes below its floats. Pages make
    /// a box reach around its floats that way.
    pub fn clears_after(&self, doc: &Document, n: usize, around: &Around) -> bool {
        let all = self.matching_for(doc, n, around, Some(true));
        let last = |name: &str| all.iter().filter(|d| d.0 == name).max_by_key(|d| d.2).map(|d| d.1.as_str());
        last("content").is_some_and(|c| !matches!(c, "none" | "normal"))
            && matches!(last("clear"), Some("both" | "left" | "right"))
            && matches!(last("display"), Some("block" | "table" | "flex" | "grid"))
    }

    /// Text that rules add before or after what is in an element.
    pub fn text(&self, doc: &Document, n: usize, around: &Around, after: bool) -> Option<String> {
        let all = self.matching_for(doc, n, around, Some(after));
        let (_, value, _, _) = all.iter().filter(|d| d.0 == "content").max_by_key(|d| d.2)?;
        let hidden = |d: &&&Declaration| d.0 == "display" && d.1 == "none" || d.0 == "position" && d.1 != "relative";
        if all.iter().any(|d| hidden(&d)) {
            return None;
        }
        let quote = value.chars().next().filter(|q| "\"'".contains(*q))?;
        let inside = value[1..].split(quote).next()?;
        let mut out = String::new();
        let mut rest = inside.chars().peekable();
        while let Some(c) = rest.next() {
            if c != '\\' {
                out.push(c);
                continue;
            }
            let mut code = 0;
            let mut digits = 0;
            while let Some(d) = rest.peek().and_then(|c| c.to_digit(16)).filter(|_| digits < 6) {
                (code, digits) = (code * 16 + d, digits + 1);
                rest.next();
            }
            rest.next_if(|c| digits > 0 && *c == ' ');
            out.extend(if digits > 0 { char::from_u32(code) } else { rest.next() });
        }
        // Letters for private use are pictures of a font that is not there.
        let fine = |c: char| !('\u{E000}'..='\u{F8FF}').contains(&c) && !c.is_control();
        (!out.is_empty() && out.len() < 200 && out.chars().all(fine)).then_some(out)
    }

    fn matching_for(&self, doc: &Document, n: usize, around: &Around, text: Option<bool>) -> Vec<&Declaration> {
        let mut found: Vec<(u32, u32, u32)> = Vec::new();
        let index = if text.is_some() { &self.text_index } else { &self.index };
        let mut look = |which: usize, key: &str| {
            for i in index[which].get(key).into_iter().flatten() {
                let (s, block) = &self.selectors[*i as usize];
                let Some(s) = s.get(&self.all, |text| selector(text).map(Box::new)) else { continue };
                if s.parts[0].1.text != text {
                    continue;
                }
                if around.has(&s.needed) && matches(&s.parts, doc, n, &mut 5000) {
                    found.push((s.weight, *i, *block));
                }
            }
        };
        look(TAG, "*");
        look(TAG, doc.tag(n));
        if let Some(id) = doc.attr(n, "id") {
            look(ID, id);
        }
        for c in doc.attr(n, "class").unwrap_or("").split_ascii_whitespace() {
            look(CLASS, c);
        }
        found.sort_unstable();
        found.iter().flat_map(|f| self.blocks[f.2 as usize].get(&self.all, declarations)).collect()
    }
}

/// Which index has a selector, and under which name.
fn key(s: &Simple) -> (usize, &str) {
    if !s.id.is_empty() {
        return (ID, &s.id);
    }
    match s.classes.first() {
        Some(c) => (CLASS, c),
        None if s.root => (TAG, "html"),
        None if s.tag.is_empty() => (TAG, "*"),
        None => (TAG, &s.tag),
    }
}

/// `steps` ends the search for selectors that are made to take forever.
fn matches(parts: &[(Link, Simple)], doc: &Document, n: usize, steps: &mut u32) -> bool {
    if *steps == 0 {
        return false;
    }
    *steps -= 1;
    let Some(((link, simple), left)) = parts.split_first() else { return true };
    if !simple.matches(doc, n) {
        return false;
    }
    if left.is_empty() {
        return true;
    }
    let parent = doc.nodes[n].parent;
    match link {
        Link::Child => parent != 0 && matches(left, doc, parent, steps),
        Link::Inside => {
            let mut up = parent;
            while up != 0 {
                if matches(left, doc, up, steps) {
                    return true;
                }
                up = doc.nodes[up].parent;
            }
            false
        }
        Link::Next | Link::After => {
            let before = &doc.nodes[parent].children[..doc.nodes[n].place];
            let mut before = before.iter().rev().filter(|c| !doc.is_text(**c));
            match link {
                Link::Next => before.next().is_some_and(|b| matches(left, doc, *b, steps)),
                _ => before.take(50).any(|b| matches(left, doc, *b, steps)),
            }
        }
    }
}

impl Simple {
    fn has_hover(&self) -> bool {
        self.hover || self.not.iter().chain(self.any.iter().flatten()).any(Simple::has_hover)
    }

    fn matches(&self, doc: &Document, n: usize) -> bool {
        let tag = doc.tag(n);
        if !self.tag.is_empty() && self.tag != tag || self.root && tag != "html" {
            return false;
        }
        if self.hover && !doc.over.contains(&n) {
            return false;
        }
        if self.never || self.not.iter().any(|s| s.matches(doc, n)) {
            return false;
        }
        if !self.any.iter().all(|list| list.iter().any(|s| s.matches(doc, n))) {
            return false;
        }
        for Count { step, start, alike, from_end } in self.counts.iter().cloned() {
            let (all, place) = (&doc.nodes[doc.nodes[n].parent].children, doc.nodes[n].place);
            let before = if from_end { &all[place..] } else { &all[..=place] };
            if before.len() > 5000 {
                return false; // Counting for each of very many would take too long.
            }
            let at = before.iter().filter(|c| !doc.is_text(**c) && (!alike || doc.tag(**c) == doc.tag(n))).count() as i32 - start;
            if if step == 0 { at != 0 } else { at % step != 0 || at / step < 0 } {
                return false;
            }
        }
        if !self.id.is_empty() && doc.attr(n, "id") != Some(&self.id) {
            return false;
        }
        if !self.classes.is_empty() {
            let has = doc.attr(n, "class").unwrap_or("");
            if !self.classes.iter().all(|c| has.split_ascii_whitespace().any(|h| h == c)) {
                return false;
            }
        }
        for (name, test) in &self.attrs {
            let Some(value) = doc.attr(n, name) else { return false };
            let fits = match test {
                None => true,
                Some((b'=', v)) => value == v,
                Some((b'~', v)) => value.split_ascii_whitespace().any(|w| w == v),
                Some((b'^', v)) => value.starts_with(v.as_str()),
                Some((b'$', v)) => value.ends_with(v.as_str()),
                Some((b'|', v)) => value.strip_prefix(v.as_str()).is_some_and(|r| r.is_empty() || r.starts_with('-')),
                Some((_, v)) => value.contains(v.as_str()),
            };
            if !fits {
                return false;
            }
        }
        if self.first || self.last {
            let mut elements = doc.nodes[doc.nodes[n].parent].children.iter().filter(|c| !doc.is_text(**c));
            let end = if self.first { elements.next() } else { elements.next_back() };
            return end == Some(&n);
        }
        true
    }
}

/// `None` if it uses something not known; then it applies to nothing.
fn selector(text: &str) -> Option<Selector> {
    let mut parts: Vec<(Link, Simple)> = Vec::new();
    let mut weight = 0;
    let mut link = Link::Inside;
    let mut rest = text.trim();
    while !rest.is_empty() {
        let end = find_outside(rest, b" >+~\t\r\n").unwrap_or(rest.len());
        if end > 0 {
            let (s, w) = simple(&rest[..end], 0)?;
            weight += w;
            if let Some(last) = parts.last_mut() {
                last.0 = link; // How the next one is related to this.
            }
            parts.push((Link::Inside, s));
            link = Link::Inside;
        }
        rest = &rest[end..];
        while let Some(b) = rest.bytes().next().filter(|b| b" >+~\t\r\n".contains(b)) {
            match b {
                b'>' => link = Link::Child,
                b'+' => link = Link::Next,
                b'~' => link = Link::After,
                _ => {}
            }
            rest = &rest[1..];
        }
        if parts.len() > 20 {
            return None;
        }
    }
    // Stored so that each part knows the relation to the one on its left.
    let links: Vec<Link> = parts.iter().map(|p| p.0).collect();
    parts.reverse();
    for (i, p) in parts.iter_mut().enumerate() {
        let left = links.len().checked_sub(i + 2);
        p.0 = left.map_or(Link::Inside, |l| links[l]);
    }
    (!parts.is_empty()).then(|| Selector { needed: needed(&parts), parts, weight })
}

/// Splits after `(` into what is inside of the brackets and the rest.
fn brackets(text: &str) -> Option<(&str, &str)> {
    let text = text.strip_prefix('(')?;
    let mut depth = 0;
    for (i, b) in text.bytes().enumerate() {
        match b {
            b'(' => depth += 1,
            b')' if depth == 0 => return Some((&text[..i], &text[i + 1..])),
            b')' => depth -= 1,
            _ => {}
        }
    }
    None
}

/// `odd`, `3` or `2n+1`
fn nth(text: &str) -> Option<(i32, i32)> {
    let text: String = text.chars().filter(|c| !c.is_ascii_whitespace()).collect();
    let number = |t: &str| t.trim_start_matches('+').parse::<i32>().ok().filter(|n| n.abs() < 100_000);
    match text.as_str() {
        "odd" => Some((2, 1)),
        "even" => Some((2, 0)),
        t => match t.split_once('n') {
            None => Some((0, number(t)?)),
            Some((step, start)) => {
                let step = match step {
                    "" | "+" => 1,
                    "-" => -1,
                    s => number(s)?,
                };
                Some((step, if start.is_empty() { 0 } else { number(start)? }))
            }
        },
    }
}

fn simple(text: &str, depth: usize) -> Option<(Simple, u32)> {
    let mut s = Simple::default();
    let mut weight = 0;
    let mut rest = text;
    let name_end = |t: &str| {
        let mut escaped = false;
        t.char_indices()
            .find(|(_, c)| {
                let ends = !escaped && !(c.is_alphanumeric() || "-_\\".contains(*c) || !c.is_ascii());
                escaped = !escaped && *c == '\\';
                ends
            })
            .map_or(t.len(), |(i, _)| i)
    };
    while let Some(first) = rest.chars().next() {
        let skip = if ".#[:*".contains(first) { 1 } else { 0 };
        let after = &rest[skip..];
        let end = name_end(after);
        let name = after[..end].replace('\\', "");
        rest = &after[end..];
        match first {
            '*' => rest = after,
            '.' if end > 0 => {
                s.classes.push(name);
                weight += 1 << 10;
            }
            '#' if end > 0 => {
                s.id = name;
                weight += 1 << 20;
            }
            '[' => {
                let (inside, left) = after.split_once(']')?;
                rest = left;
                weight += 1 << 10;
                s.attrs.push(match inside.split_once('=') {
                    None => (inside.trim().to_ascii_lowercase(), None),
                    Some((name, value)) => {
                        let how = name.bytes().last().filter(|b| b"~^$*|".contains(b));
                        let name = name.trim_end_matches(['~', '^', '$', '*', '|']).trim();
                        let value = value.trim().trim_matches(['"', '\'']).to_string();
                        (name.to_ascii_lowercase(), Some((how.unwrap_or(b'='), value)))
                    }
                });
            }
            // `::after`, and `:after` as it was written before.
            ':' if name.is_empty() && matches!(rest, ":before" | ":after") || rest.is_empty() && matches!(name.as_str(), "before" | "after") => {
                s.text = Some(name == "after" || rest == ":after");
                rest = "";
            }
            ':' => {
                weight += 1 << 10;
                match name.as_str() {
                    "link" => s.attrs.push(("href".into(), None)),
                    "root" => s.root = true,
                    "first-child" => s.first = true,
                    "last-child" => s.last = true,
                    "only-child" => (s.first, s.last) = (true, true),
                    "first-of-type" | "last-of-type" | "only-of-type" => {
                        let ends = [false, true].into_iter().filter(|end| !name.starts_with(if *end { "first" } else { "last" }));
                        s.counts.extend(ends.map(|from_end| Count { step: 0, start: 1, alike: true, from_end }));
                    }
                    "nth-child" | "nth-last-child" | "nth-of-type" | "nth-last-of-type" | "not" | "is" | "where" => {
                        let (inside, left) = brackets(rest)?;
                        rest = left;
                        if depth > 2 {
                            return None;
                        }
                        if name.starts_with("nth-") {
                            let (step, start) = nth(inside)?;
                            s.counts.push(Count { step, start, alike: name.ends_with("type"), from_end: name.contains("last") });
                            continue;
                        }
                        let mut list = Vec::new();
                        let mut inside = inside;
                        while !inside.trim().is_empty() {
                            let end = find_outside(inside, b",").unwrap_or(inside.len());
                            let (one, w) = simple(inside[..end].trim(), depth + 1)?;
                            list.push(one);
                            weight += if name == "where" || !inside[end..].is_empty() { 0 } else { w };
                            inside = inside.get(end + 1..).unwrap_or("");
                        }
                        if name == "not" { s.not.append(&mut list) } else { s.any.push(list) }
                    }
                    "hover" => s.hover = true,
                    "focus" | "active" | "focus-visible" | "focus-within" | "target" | "visited" => s.never = true,
                    _ => return None,
                }
            }
            _ if end > 0 => {
                s.tag = name.to_ascii_lowercase();
                weight += 1;
            }
            _ => return None,
        }
    }
    Some((s, weight))
}
