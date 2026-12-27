//! A page that is shown: what was loaded, and where everything is.

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;

use vayra_user::http::Url;
use vayra_user::ui::Field;
use vayra_web::css::Sheet;
use vayra_web::style::Styles;
use vayra_web::{decode, encode_address, layout, style_sheets, Document, Item, Page};

use crate::letters::Letters;

const MAX_PICTURES: usize = 100;
const MAX_SHEETS: usize = 20;
/// Of all pictures of a page together.
const MAX_PIXELS: usize = 12_000_000;

pub struct Picture {
    pub pixels: Vec<u32>,
    pub w: i32,
    pub h: i32,
}

/// Something that the page needs.
pub enum Need {
    Sheet(usize),
    /// For these elements; the size on the page if that is known.
    Picture(Vec<usize>, (i32, i32)),
}

pub struct View {
    pub url: Option<Url>,
    pub doc: Document,
    pub page: Page,
    /// Those that have arrived, in the order of the page: elements and texts.
    sheets: Vec<(usize, Option<String>)>,
    styles: Option<Styles>,
    /// Number of the picture for each element.
    shown: BTreeMap<usize, usize>,
    pictures: Vec<Picture>,
    natural: BTreeMap<usize, (i32, i32)>,
    /// What the user entered.
    pub fields: BTreeMap<usize, Field>,
    /// The size for which everything has its place.
    size: (i32, i32),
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
        Self {
            url,
            doc: Document::parse(&html),
            page: Page::default(),
            sheets: Vec::new(),
            styles: None,
            shown: BTreeMap::new(),
            pictures: Vec::new(),
            natural: BTreeMap::new(),
            fields: BTreeMap::new(),
            size: (0, 0),
        }
    }

    /// A page with only a picture.
    pub fn of_picture(url: Option<Url>, picture: Picture, natural: (i32, i32)) -> Self {
        let mut view = Self::new(url, b"<body style='background:#f2f2f4;text-align:center'><img>", "text/html");
        let img = view.doc.find("img").unwrap_or(0);
        view.add_picture(&[img], picture, natural);
        view
    }

    /// The full address of something that the page names. `None` if it is not on the web.
    pub fn resolve(&self, address: &str) -> Option<Url> {
        let address = encode_address(address);
        let address = address.split('#').next().unwrap_or("");
        let own = self.url.as_ref();
        let base = || {
            let base = self.doc.attr(self.doc.find("base")?, "href")?;
            own?.join(&encode_address(base))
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
    fn resolve_part(&self, address: &str) -> Option<Url> {
        let mut url = self.resolve(address)?;
        if self.url.as_ref().is_some_and(|u| u.secure) && !url.secure && url.port == 80 {
            (url.secure, url.port) = (true, 443);
        }
        Some(url)
    }

    pub fn wanted_sheets(&mut self) -> Vec<(Url, Need)> {
        let mut out = Vec::new();
        for w in style_sheets(&self.doc).into_iter().take(MAX_SHEETS) {
            if let Some(url) = self.resolve_part(&w.address) {
                out.push((url, Need::Sheet(self.sheets.len())));
                self.sheets.push((w.node, None));
            }
        }
        out
    }

    pub fn add_sheet(&mut self, i: usize, data: &[u8], kind: &str) {
        if let Some(sheet) = self.sheets.get_mut(i) {
            sheet.1 = Some(decode(data, kind));
            self.styles = None;
        }
    }

    /// The pictures that have a place on the page; the first ones first.
    pub fn wanted_pictures(&self) -> Vec<(Url, Need)> {
        let mut out: Vec<(Url, Need)> = Vec::new();
        for n in 0..self.doc.nodes.len() {
            if self.doc.tag(n) != "img" || self.styles.as_ref().is_some_and(|s| s.of(&self.doc, n).display == vayra_web::style::Display::None) {
                continue;
            }
            let attr = |name| self.doc.attr(n, name).map(str::trim).filter(|a| !a.is_empty() && !a.starts_with("data:"));
            let first = |set: &str| set.split_ascii_whitespace().next().map(String::from);
            // Many pages load pictures with scripts and keep the address elsewhere.
            let address = ["data-src", "src", "data-original"].into_iter().find_map(attr).map(String::from);
            let address = address.or_else(|| ["data-srcset", "srcset"].into_iter().find_map(attr).and_then(first));
            let Some(url) = address.and_then(|a| self.resolve_part(&a)) else { continue };
            let name = url.path.split('?').next().unwrap_or("").to_ascii_lowercase();
            if [".svg", ".webp", ".gif", ".avif", ".ico"].iter().any(|end| name.ends_with(end)) {
                continue; // These cannot be shown.
            }
            let size = self.page.items.iter().find_map(|i| match i {
                Item::Image { node, rect } if *node == n => Some((rect.w, rect.h)),
                _ => None,
            });
            let size = size.unwrap_or((0, 0));
            let known = out.iter().position(|o| o.0 == url);
            if let Some(Need::Picture(nodes, largest)) = known.map(|i| &mut out[i].1) {
                nodes.push(n);
                // One without a size needs all of it.
                let any = *largest == (0, 0) || size == (0, 0);
                *largest = if any { (0, 0) } else { (largest.0.max(size.0), largest.1.max(size.1)) };
            } else if out.len() < MAX_PICTURES {
                out.push((url, Need::Picture(Vec::from([n]), size)));
            }
        }
        out
    }

    pub fn add_picture(&mut self, nodes: &[usize], picture: Picture, natural: (i32, i32)) {
        let used: usize = self.pictures.iter().map(|p| p.pixels.len()).sum();
        if used + picture.pixels.len() > MAX_PIXELS {
            return;
        }
        for n in nodes {
            self.shown.insert(*n, self.pictures.len());
            self.natural.insert(*n, natural);
        }
        self.pictures.push(picture);
        self.size.1 = 0;
    }

    pub fn picture(&self, node: usize) -> Option<&Picture> {
        self.pictures.get(*self.shown.get(&node)?)
    }

    /// Something in the document changed.
    pub fn changed(&mut self) {
        self.styles = None;
    }

    /// Gives everything its place, if something changed since the last time.
    pub fn arrange(&mut self, letters: &Letters, size: (i32, i32)) {
        if self.styles.is_none() || self.size.0 != size.0 {
            let mut sheet = Sheet::default();
            // In the order of the page: what comes later counts more.
            for n in 0..self.doc.nodes.len() {
                if self.doc.tag(n) == "style" {
                    sheet.add(&self.doc.text(n), size.0);
                } else if let Some((_, Some(text))) = self.sheets.iter().find(|s| s.0 == n && self.doc.tag(n) == "link") {
                    sheet.add(text, size.0);
                }
            }
            self.styles = Some(Styles::new(&self.doc, &sheet, size.0, size.1));
        } else if self.size == size {
            return;
        }
        self.size = size;
        if let Some(styles) = &self.styles {
            self.page = *Box::new(layout(&self.doc, styles, &self.natural, letters, size.0));
        }
    }
}
