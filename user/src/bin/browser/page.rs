//! A page that is shown: what was loaded, and where everything is.

use alloc::borrow::Cow;
use alloc::boxed::Box;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

use vayra_user::files::Chosen;
use vayra_user::http::Url;
use vayra_user::{free_memory, time_ms};
use vayra_user::ui::Field;
use vayra_web::css::{address_ends, Sheet};
use vayra_web::policy::{Kind, Policy};
use vayra_web::select::PageText;
use vayra_web::style::{Display, Fit, Ground, Styles};
use vayra_web::{decode, encode_address, is_data, layout_with, style_sheets, Document, Entered, Item, Page, MAX_DATA};

use crate::letters::Letters;

const MAX_PICTURES: usize = 100;
const MAX_SHEETS: usize = 20;
/// Of all pictures of a page together.
const MAX_PIXELS: usize = 32_000_000;
/// Nothing changes under the mouse on pages that take longer to arrange.
const SLOW_MS: u64 = 200;
/// Of all drawings in the page itself.
const MAX_DRAWN: usize = 6_000_000;
/// Of all that scripts draw on, and how many they are.
const MAX_CANVAS: usize = 24_000_000;
const MAX_CANVASES: usize = 200;

pub struct Picture {
    pub pixels: Vec<u32>,
    pub w: i32,
    pub h: i32,
}

/// A drawing that is part of the page.
struct Drawn {
    /// Of what it was made.
    mark: u64,
    picture: Picture,
}

/// What is sent with a form.
pub struct Entries<'a>(pub &'a View);

impl Entered for Entries<'_> {
    fn text(&self, field: usize) -> Option<String> {
        self.0.fields.get(&field).map(|f| f.text.clone())
    }

    fn file(&self, field: usize) -> Option<String> {
        self.0.files.get(self.0.keys.get(field)?).map(|f| f.name().into())
    }
}

/// Where a picture comes from: the web, or a `data:` address.
#[derive(PartialEq, Eq)]
pub enum Source {
    Web(Url),
    Data(String),
}

/// Something that the page needs.
pub enum Need {
    Sheet(usize),
    /// For the elements with these numbers; the size on the page if that is known.
    Picture(Vec<u32>, (i32, i32)),
}

pub struct View {
    pub url: Option<Url>,
    pub doc: Document,
    pub page: Page,
    /// The text from which the page was made, for its scripts.
    pub html: String,
    /// The number of each element. It stays the same when scripts change the page.
    pub keys: Vec<u32>,
    /// Whether it is to be known where each element is.
    pub live: bool,
    /// What the page may load.
    pub policy: Policy,
    /// The same as it was said.
    pub said: String,
    /// The number of the element under the mouse, and how long it took to arrange the page.
    over: Option<u32>,
    took: u64,
    /// Those that have arrived: numbers of the elements, their addresses and texts.
    sheets: Vec<(u32, String, Option<String>)>,
    /// All of them, with a number that says of which texts.
    sheet: Option<(u64, Sheet)>,
    styles: Option<Styles>,
    /// Number of the picture for each address.
    shown: BTreeMap<String, usize>,
    pictures: Vec<Picture>,
    natural: Vec<(i32, i32)>,
    /// Drawings in the page, for the elements with these numbers.
    drawn: BTreeMap<u32, Drawn>,
    /// What scripts have drawn, for the elements with these numbers.
    canvases: BTreeMap<u32, Picture>,
    /// How large films are, as their files say it.
    films: BTreeMap<u32, (i32, i32)>,
    /// Addresses of pictures that were asked for.
    asked: BTreeSet<String>,
    /// What the user entered.
    pub fields: BTreeMap<usize, Field>,
    /// Files that the user has chosen, for the elements with these numbers.
    pub files: BTreeMap<u32, Rc<Chosen>>,
    /// Another number each time that everything gets its place.
    pub version: u64,
    /// Why a sound cannot be played, for the elements with these numbers.
    pub failed: BTreeMap<u32, String>,
    /// The text of the page, once it was needed.
    words: Option<PageText>,
    /// The size for which everything has its place.
    size: (i32, i32),
    /// Everything has got its place again.
    pub moved: bool,
}

/// Makes the addresses in a style sheet complete: they start from where the sheet is.
fn with_addresses(text: &str, base: &Url) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some((from, to)) = address_ends(rest) {
        let address = &rest[from..to];
        out.push_str(&rest[..from]);
        let kept = address.starts_with(['#', '\\']) || is_data(address) || address.len() > 2000;
        match base.join(&encode_address(address)).filter(|_| !kept) {
            Some(url) => out.push_str(&alloc::format!("{url}")),
            None => out.push_str(address),
        }
        rest = &rest[to..];
    }
    out + rest
}

pub fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('"', "&quot;")
}

impl View {
    pub fn new(url: Option<Url>, data: &[u8], kind: &str) -> Self {
        let text = decode(data, kind);
        let kind = kind.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
        let looks = text.trim_start().get(..1) == Some("<") && !kind.starts_with("text/plain");
        let html = if kind.contains("html") || looks {
            text
        } else {
            alloc::format!("<pre style='white-space:pre-wrap'>\n{}</pre>", escape(&text))
        };
        let doc = Document::parse(&html);
        Self {
            url,
            keys: (0..doc.nodes.len() as u32).collect(),
            doc,
            html,
            live: false,
            policy: Policy::default(),
            said: String::new(),
            over: None,
            took: 0,
            asked: BTreeSet::new(),
            page: Page::default(),
            sheets: Vec::new(),
            sheet: None,
            styles: None,
            shown: BTreeMap::new(),
            pictures: Vec::new(),
            natural: Vec::new(),
            drawn: BTreeMap::new(),
            canvases: BTreeMap::new(),
            films: BTreeMap::new(),
            fields: BTreeMap::new(),
            files: BTreeMap::new(),
            version: 0,
            failed: BTreeMap::new(),
            words: None,
            size: (0, 0),
            moved: false,
        }
    }

    /// A page with only a picture.
    pub fn of_picture(url: Option<Url>, picture: Picture, natural: (i32, i32)) -> Self {
        let mut view = Self::new(url, b"<body style='background:#f2f2f4;text-align:center'><img>", "text/html");
        let img = view.doc.find("img").unwrap_or(0);
        view.doc.nodes[img].attrs.push(("src".into(), "it".into()));
        view.shown.insert("it".into(), 0);
        view.pictures.push(picture);
        view.natural.push(natural);
        view
    }

    /// The page as it came, without what scripts made of it.
    pub fn restore(&mut self) {
        self.doc = Document::parse(&self.html);
        self.doc.with_scripts(false);
        self.keys = (0..self.doc.nodes.len() as u32).collect();
        self.fields.clear();
        self.over = None;
        self.canvases.clear();
        self.live = false;
        self.changed();
    }

    /// The full address of something that the page names. `None` if it is not on the web.
    pub fn resolve(&self, address: &str) -> Option<Url> {
        let address = encode_address(address);
        let address = address.split('#').next().unwrap_or("");
        let own = self.url.as_ref();
        let base = || {
            let base = self.doc.attr(self.doc.find("base")?, "href")?;
            own?.join(&encode_address(base)).filter(|b| self.policy.allows(Kind::Base, &alloc::format!("{b}"), "", false))
        };
        let scheme = address.split_once(':').map(|(s, _)| s).filter(|s| s.bytes().all(|b| b.is_ascii_alphanumeric() || b"+-.".contains(&b)));
        if scheme.is_some_and(|s| !s.is_empty()) {
            return address.contains("://").then(|| Url::parse(address))?;
        }
        match base() {
            Some(base) => base.join(address),
            None if address.is_empty() => own.cloned(),
            None => own?.join(address),
        }
    }

    /// For what is part of the page: never less secure than the page itself.
    pub fn resolve_part(&self, address: &str) -> Option<Url> {
        let mut url = self.resolve(address)?;
        if self.url.as_ref().is_some_and(|u| u.secure) && !url.secure && url.port == 80 {
            (url.secure, url.port) = (true, 443);
        }
        let exposed = self.url.as_ref().is_some_and(|u| u.secure) && !url.secure;
        (!exposed).then_some(url)
    }

    /// Style sheets that are needed and were not asked for yet.
    pub fn wanted_sheets(&mut self) -> Vec<(Url, Need)> {
        let mut out = Vec::new();
        for w in style_sheets(&self.doc) {
            let key = self.keys[w.node];
            if self.sheets.iter().any(|s| (s.0, &s.1) == (key, &w.address)) || self.sheets.len() >= MAX_SHEETS {
                continue;
            }
            let nonce = self.doc.attr(w.node, "nonce").unwrap_or("");
            if let Some(url) = self.resolve_part(&w.address).filter(|u| self.policy.allows(Kind::Style, &alloc::format!("{u}"), nonce, false)) {
                out.push((url, Need::Sheet(self.sheets.len())));
                self.sheets.push((key, w.address, None));
            }
        }
        out
    }

    pub fn add_sheet(&mut self, i: usize, data: &[u8], kind: &str) {
        if let Some(sheet) = self.sheets.get(i) {
            let mut text = decode(data, kind);
            let base = sheet.1.clone();
            if let Some(base) = self.resolve_part(&base) {
                text = with_addresses(&text, &base);
            }
            self.sheets[i].2 = Some(text);
            self.styles = None;
        }
    }

    /// Where the picture of an element is, as the page says it.
    fn picture_address(&self, n: usize) -> Option<&str> {
        let attr = |name| self.doc.attr(n, name).map(str::trim).filter(|a| !a.is_empty());
        let real = |name| attr(name).filter(|a| !is_data(a));
        fn first(set: &str) -> Option<&str> {
            set.split_ascii_whitespace().next()
        }
        if self.doc.tag(n) == "video" {
            return attr("poster");
        }
        // Many pages load pictures with scripts and keep the address elsewhere; prefer a real
        // address over a `data:` placeholder.
        ["data-src", "src", "data-original"]
            .into_iter()
            .find_map(real)
            .or_else(|| ["data-srcset", "srcset"].into_iter().find_map(real).and_then(first))
            .or_else(|| ["data-src", "src", "data-original"].into_iter().find_map(attr))
            .or_else(|| ["data-srcset", "srcset"].into_iter().find_map(attr).and_then(first))
    }

    /// The picture behind an element.
    pub fn ground(&self, n: usize) -> Option<&Ground> {
        self.styles.as_ref()?.of(&self.doc, n).ground.as_deref()
    }

    /// How a picture is fitted into its place.
    pub fn fit(&self, n: usize) -> Fit {
        self.styles.as_ref().map_or(Fit::None, |s| s.of(&self.doc, n).fit)
    }

    /// Of an image, or of the picture behind an element.
    fn address_of(&self, n: usize) -> Option<&str> {
        if matches!(self.doc.tag(n), "img" | "video") { self.picture_address(n) } else { self.ground(n).map(|g| g.address.as_ref()) }
    }

    fn shown_index(&self, address: &str) -> Option<usize> {
        if is_data(address) && address.len() > MAX_DATA {
            return None;
        }
        self.shown.get(address).copied()
    }

    /// The pictures that have a place on the page and were not asked for yet; the first
    /// ones first.
    pub fn wanted_pictures(&mut self) -> Vec<(Source, Need)> {
        let mut out: Vec<(Source, Need)> = Vec::new();
        let mut blocked: BTreeSet<String> = BTreeSet::new();
        // Elements share long addresses: each is compared once, not for every element. The place
        // in `out`, or none if it is not wanted.
        let mut met: BTreeMap<*const u8, Option<usize>> = BTreeMap::new();
        let shown = |n: &usize| matches!(self.doc.tag(*n), "img" | "video") && self.styles.as_ref().is_none_or(|s| s.of(&self.doc, *n).display != Display::None);
        let behind = self.page.items.iter().filter_map(|i| if let Item::Ground { node, .. } = i { Some(*node) } else { None });
        for n in (0..self.doc.nodes.len()).filter(shown).chain(behind.filter(|n| !matches!(self.doc.tag(*n), "img" | "video"))).collect::<Vec<_>>() {
            let Some(address) = self.address_of(n) else { continue };
            let data = is_data(address);
            if data && address.len() > MAX_DATA {
                continue;
            }
            let at = address.as_ptr();
            let before = met.get(&at).copied();
            if before == Some(None) {
                continue;
            }
            if before.is_none() && (self.asked.contains(address) || blocked.contains(address)) {
                met.insert(at, None);
                continue;
            }
            let (source, name) = if before.is_some() {
                (None, String::new())
            } else if data {
                if !self.policy.allows(Kind::Picture, address, "", false) {
                    blocked.insert(String::from(address));
                    continue;
                }
                (Some(Source::Data(String::from(address))), String::new())
            } else {
                let Some(url) = self.resolve_part(address) else { continue };
                if !self.policy.allows(Kind::Picture, &alloc::format!("{url}"), "", false) {
                    blocked.insert(String::from(address));
                    continue;
                }
                let name = url.path.split('?').next().unwrap_or("").to_ascii_lowercase();
                (Some(Source::Web(url)), name)
            };
            if [".avif", ".ico"].iter().any(|end| name.ends_with(end)) {
                continue; // These cannot be shown.
            }
            let size = self.page.items.iter().find_map(|i| match i {
                Item::Image { node, rect } if *node == n => Some((rect.w, rect.h)),
                Item::Ground { node, rect, .. } if *node == n && matches!(self.ground(n)?.fit, Fit::Cover | Fit::Contain) => Some((rect.w, rect.h)),
                _ => None,
            });
            let size = size.unwrap_or((0, 0));
            let known = before.flatten().or_else(|| out.iter().position(|o| Some(&o.0) == source.as_ref()));
            if let Some(i) = known {
                met.insert(at, Some(i));
            }
            if let Some(Need::Picture(nodes, largest)) = known.map(|i| &mut out[i].1) {
                nodes.push(self.keys[n]);
                // One without a size needs all of it.
                let any = *largest == (0, 0) || size == (0, 0);
                *largest = if any { (0, 0) } else { (largest.0.max(size.0), largest.1.max(size.1)) };
            } else if let (Some(source), true) = (source, self.asked.len() + blocked.len() + out.len() < MAX_PICTURES) {
                met.insert(at, Some(out.len()));
                out.push((source, Need::Picture(Vec::from([self.keys[n]]), size)));
            }
        }
        self.asked.extend(blocked);
        for (_, need) in &out {
            if let Need::Picture(keys, _) = need {
                let mut addresses: BTreeSet<String> = BTreeSet::new();
                for k in keys {
                    if let Some(a) = self.node(*k).and_then(|n| self.address_of(n)) {
                        if !self.asked.contains(a) && !addresses.contains(a) {
                            addresses.insert(String::from(a));
                        }
                    }
                }
                self.asked.extend(addresses);
            }
        }
        out
    }

    pub fn add_picture(&mut self, keys: &[u32], picture: Picture, natural: (i32, i32)) {
        let used: usize = self.pictures.iter().map(|p| p.pixels.len()).sum();
        if used.saturating_add(picture.pixels.len()) > MAX_PIXELS {
            return;
        }
        let index = self.pictures.len();
        let mut addresses: BTreeSet<String> = BTreeSet::new();
        for k in keys {
            if let Some(a) = self.node(*k).and_then(|n| self.address_of(n)) {
                if !self.shown.contains_key(a) && !addresses.contains(a) {
                    addresses.insert(String::from(a));
                }
            }
        }
        for address in addresses {
            self.shown.insert(address, index);
        }
        self.pictures.push(picture);
        self.natural.push(natural);
        self.size.1 = 0;
    }

    /// The size of a film is known now.
    pub fn add_film(&mut self, key: u32, size: (i32, i32)) {
        if self.films.insert(key, size) != Some(size) {
            self.size.1 = 0;
        }
    }

    pub fn picture(&self, node: usize) -> Option<&Picture> {
        if self.doc.tag(node) == "canvas" {
            return self.canvases.get(self.keys.get(node)?);
        }
        self.pictures.get(self.shown_index(self.address_of(node)?)?)
    }

    /// Takes over what a script has drawn (see `scripts::DRAWN`). Nothing in it is trusted.
    pub fn draw_on(&mut self, content: &[u8]) -> Option<()> {
        let (head, pixels) = content.split_first_chunk::<16>()?;
        let [key, w, h, from] = [0, 4, 8, 12].map(|i| u32::from_le_bytes(head[i..i + 4].try_into().unwrap()) as usize);
        let size = w.checked_mul(h).filter(|s| *s <= MAX_CANVAS)?;
        let end = from.checked_mul(w)?.checked_add(pixels.len() / 4).filter(|e| *e <= size)?;
        let key = key as u32;
        self.node(key).filter(|n| self.doc.tag(*n) == "canvas")?;
        if self.canvases.get(&key).is_none_or(|p| (p.w as usize, p.h as usize) != (w, h)) {
            self.canvases.remove(&key);
            // A new one comes as a whole.
            if (from, end) != (0, size) || free_memory() < size as u64 * 4 + crate::LEAST_FREE {
                return None;
            }
            if self.canvases.len() >= MAX_CANVASES || self.canvases.values().map(|p| p.pixels.len()).sum::<usize>() + size > MAX_CANVAS {
                return None;
            }
            self.canvases.insert(key, Picture { pixels: alloc::vec![0; size], w: w as i32, h: h as i32 });
        }
        let to = &mut self.canvases.get_mut(&key)?.pixels[from * w..end];
        to.iter_mut().zip(pixels.chunks_exact(4)).for_each(|(to, p)| *to = u32::from_le_bytes(p.try_into().unwrap()));
        Some(())
    }

    /// The size that this picture has by itself.
    pub fn natural(&self, node: usize) -> Option<(i32, i32)> {
        self.natural.get(self.shown_index(self.address_of(node)?)?).copied()
    }

    /// A drawing in the page itself, in this size.
    pub fn drawing(&mut self, node: usize, (w, h): (i32, i32)) -> Option<&Picture> {
        let size = (w as usize).checked_mul(h as usize).filter(|s| *s <= MAX_DRAWN / 2)?;
        let color = self.styles.as_ref()?.of(&self.doc, node).color;
        let key = *self.keys.get(node)?;
        // Scripts change pages often, but few of the drawings.
        let mut mark = 0xCBF2_9CE4_8422_2325u64 ^ self.sheet.as_ref()?.0;
        let mut add = |text: &str| text.bytes().chain([0]).for_each(|b| mark = (mark ^ b as u64).wrapping_mul(0x100_0000_01B3));
        add(&alloc::format!("{w} {h} {color} {}", self.doc.nodes.len()));
        let mut open = Vec::from([node]);
        while let Some(n) = open.pop() {
            let node = &self.doc.nodes[n];
            add(&node.tag);
            node.attrs.iter().for_each(|a| [&a.0, &a.1].into_iter().for_each(|t| add(t)));
            open.extend(&node.children);
        }
        if self.drawn.get(&key).is_none_or(|d| d.mark != mark) {
            self.drawn.remove(&key);
            if self.drawn.values().map(|d| d.picture.pixels.len()).sum::<usize>() + size > MAX_DRAWN {
                self.drawn.clear();
            }
            let p = vayra_picture::svg::draw(&self.doc, node, &self.sheet.as_ref()?.1, color, w as usize, h as usize);
            self.drawn.insert(key, Drawn { mark, picture: Picture { pixels: p.pixels, w, h } });
        }
        self.drawn.get(&key).map(|d| &d.picture)
    }

    pub fn wants_mouse(&self) -> bool {
        self.live || self.sheet.as_ref().is_some_and(|s| s.1.has_hover())
    }

    /// The mouse is over this element. Returns whether something looks different then.
    pub fn set_over(&mut self, n: Option<usize>) -> bool {
        let key = n.map(|n| self.keys[n]);
        if key == self.over {
            return false;
        }
        self.over = key;
        let new = n.map_or(Vec::new(), |n| self.doc.chain(n));
        let old = core::mem::take(&mut self.doc.over);
        let changed: Vec<usize> = new.iter().filter(|n| !old.contains(n)).chain(old.iter().filter(|n| !new.contains(n))).copied().collect();
        // On pages for which that takes long, the mouse would feel stuck.
        if self.took > SLOW_MS || !self.sheet.as_ref().is_some_and(|s| s.1.hover_matters(&self.doc, &changed)) {
            // As it looks now, also if it is arranged for another reason.
            self.doc.over = if self.took > SLOW_MS { old } else { new };
            return false;
        }
        self.doc.over = new;
        self.styles = None;
        true
    }

    /// The element with this number.
    pub fn node(&self, key: u32) -> Option<usize> {
        if self.keys.get(key as usize) == Some(&key) {
            return Some(key as usize);
        }
        self.keys.iter().position(|k| *k == key)
    }

    /// Takes over what scripts have made of the page. `values`: also what they say is in
    /// the fields; in `active` only if nothing was typed since.
    pub fn replace(&mut self, doc: Document, keys: Vec<u32>, values: bool, active: Option<u32>) {
        let mut old: BTreeMap<u32, Field> = core::mem::take(&mut self.fields).into_iter().filter_map(|(n, f)| Some((*self.keys.get(n)?, f))).collect();
        (self.doc, self.keys) = (doc, keys);
        let left: BTreeSet<u32> = (0..self.keys.len()).filter(|n| self.doc.tag(*n) == "canvas").map(|n| self.keys[n]).collect();
        self.canvases.retain(|k, _| left.contains(k));
        let keys: BTreeSet<u32> = self.keys.iter().copied().collect();
        self.films.retain(|k, _| keys.contains(k));
        if let Some(n) = self.over.and_then(|k| self.node(k)) {
            self.doc.over = self.doc.chain(n);
        }
        for n in 0..self.keys.len() {
            let key = self.keys[n];
            let field = old.remove(&key);
            let Some(value) = self.doc.attr(n, "vayra-value").filter(|_| values || active != Some(key)) else {
                self.fields.extend(field.map(|f| (n, f)));
                continue;
            };
            let secret = self.doc.field_kind(n) == "password";
            let field = field.filter(|f| f.text == value).unwrap_or_else(|| Field::holding(value, secret));
            self.fields.insert(n, field);
        }
        self.styles = None;
    }

    /// Where each element is, for scripts.
    pub fn boxes(&self) -> String {
        let all = self.page.boxes(&self.doc).into_iter();
        let all = all.map(|(n, r)| alloc::format!("{} {} {} {} {}", self.keys[n], r.x, r.y, r.w, r.h));
        all.collect::<Vec<_>>().join(";")
    }

    /// The text of the page, and the page.
    pub fn words(&mut self) -> (&PageText, &Page) {
        let words = self.words.get_or_insert_with(|| PageText::new(&self.page));
        (words, &self.page)
    }

    /// Something in the document changed.
    pub fn changed(&mut self) {
        self.styles = None;
    }

    /// Gives everything its place, if something changed since the last time.
    pub fn arrange(&mut self, letters: &Letters, size: (i32, i32)) {
        let start = time_ms();
        if self.styles.is_none() || self.size.0 != size.0 {
            // In the order of the page: what comes later counts more.
            let mut texts: Vec<Cow<str>> = Vec::new();
            for n in 0..self.doc.nodes.len() {
                if self.doc.tag(n) == "style" {
                    texts.push(self.doc.text(n).into());
                } else if let Some((_, _, Some(text))) = self.sheets.iter().rev().find(|s| s.0 == self.keys[n] && self.doc.tag(n) == "link") {
                    texts.push(text.as_str().into());
                }
            }
            // Scripts change the page often, but its styles seldom.
            let mark = texts.iter().flat_map(|t| t.bytes().chain([0])).fold(size.0 as u64, |h, b| (h ^ b as u64).wrapping_mul(0x100_0000_01B3));
            if self.sheet.as_ref().is_none_or(|s| s.0 != mark) {
                self.sheet = None; // Not two at once: they can be large.
                let mut sheet = Sheet::default();
                texts.iter().for_each(|t| sheet.add(t, size.0));
                self.sheet = Some((mark, sheet));
            }
            if let Some((_, sheet)) = &self.sheet {
                self.styles = Some(Styles::new(&self.doc, sheet, size.0, size.1));
            }
        } else if self.size == size {
            return;
        }
        self.size = size;
        self.moved = true;
        self.words = None;
        static VERSIONS: AtomicU64 = AtomicU64::new(1);
        self.version = VERSIONS.fetch_add(1, Ordering::Relaxed);
        let boxes = self.live || self.sheet.as_ref().is_some_and(|s| s.1.has_hover());
        if let Some(styles) = &self.styles {
            let size_of = |n: usize| match self.doc.tag(n) {
                "img" => self.natural.get(self.shown_index(self.picture_address(n)?)?).copied(),
                "video" => self.films.get(self.keys.get(n)?).copied().or_else(|| self.natural.get(self.shown_index(self.picture_address(n)?)?).copied()),
                "svg" => Some(vayra_picture::svg::size(&self.doc, n)).map(|(w, h)| (w as i32, h as i32)),
                _ => None,
            };
            let sizes = (0..self.doc.nodes.len()).filter_map(|n| Some((n, size_of(n)?))).collect();
            self.page = *Box::new(layout_with(&self.doc, styles, &sizes, letters, size, boxes));
            self.took = time_ms() - start;
        }
    }
}
