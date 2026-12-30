//! SVG drawings: shapes, lines, gradients, groups, `use`, cut-outs and style sheets. Text,
//! filters, masks and patterns are left out, and so is everything that moves.

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use libm::{floorf, sqrtf};
use vayra_web::css::{declarations, Around, Sheet};
use vayra_web::style::{color, with_variables};
use vayra_web::Document;

use crate::draw::{cover, length, numbers, over, table, Cap, Gradient, Ink, Join, Matrix, Path, Pen, Point, Shape, Spread, FINE, MAX_WORK};
use crate::Picture;

const MAX_DEPTH: usize = 40;

#[derive(Clone)]
enum Paint {
    None,
    Color(u32),
    /// The color of the text around.
    Text,
    /// Something with this name, or else this color.
    Named(String, Option<u32>),
}

/// What is handed down to what is inside.
#[derive(Clone)]
struct Look {
    fill: Paint,
    stroke: Paint,
    fill_clear: f32,
    stroke_clear: f32,
    clear: f32,
    even: bool,
    clip_even: bool,
    pen: Pen,
    color: u32,
    hidden: bool,
    /// With all that is in it.
    gone: bool,
}

/// How much is seen of each pixel.
type Mask = Rc<Vec<u8>>;

struct Drawing<'a> {
    doc: &'a Document,
    sheet: &'a Sheet,
    names: BTreeMap<&'a str, usize>,
    out: Picture,
    /// The part that is seen of what is around, for lengths in percent.
    view: Point,
    work: usize,
}

/// Whether a file looks like one.
pub fn is(data: &[u8]) -> bool {
    let start = &data[..data.len().min(4000)];
    let Some(at) = start.windows(4).position(|w| w.eq_ignore_ascii_case(b"<svg")) else { return false };
    let before = String::from_utf8_lossy(&start[..at]);
    let before = before.trim_start_matches('\u{FEFF}').trim_start();
    // Only what may come before it: a page that shows a drawing is still a page.
    before.is_empty()
        || (before.starts_with("<?xml") || before.starts_with("<!--") || before.to_ascii_lowercase().starts_with("<!doctype svg"))
            && !before.to_ascii_lowercase().contains("<html")
}

/// Its own size: what it says, or that of its content.
pub fn size(doc: &Document, svg: usize) -> (f32, f32) {
    let read = |name| doc.attr(svg, name).filter(|v| !v.contains('%')).and_then(|v| length(v, 0.0)).filter(|v| *v > 0.0);
    let content = view_box(doc, svg).map(|b| (b[2], b[3]));
    let (w, h) = match (read("width"), read("height"), content) {
        (Some(w), Some(h), _) => (w, h),
        (Some(w), None, Some(b)) => (w, w * b.1 / b.0),
        (None, Some(h), Some(b)) => (h * b.0 / b.1, h),
        (None, None, Some(b)) => b,
        (w, h, None) => (w.unwrap_or(300.0), h.unwrap_or(150.0)),
    };
    (w.clamp(1.0, 16_000.0), h.clamp(1.0, 16_000.0))
}

fn view_box(doc: &Document, n: usize) -> Option<[f32; 4]> {
    let v = numbers(doc.attr(n, "viewbox")?);
    (v.len() == 4 && v[2] > 0.0 && v[3] > 0.0).then(|| [v[0], v[1], v[2], v[3]])
}

/// Reads a file. `wanted`: how large it should be if that is known, 0 is no wish. Returns also
/// its own size.
pub fn decode(data: &[u8], wanted: (usize, usize), most: usize) -> Option<(Picture, (usize, usize))> {
    let text = String::from_utf8_lossy(data);
    let doc = Document::parse(&text);
    let svg = doc.find("svg")?;
    let mut sheet = Sheet::default();
    for n in (0..doc.nodes.len()).filter(|n| doc.tag(*n) == "style") {
        sheet.add(&doc.text(n).replace("<![CDATA[", "").replace("]]>", ""), 1000);
    }
    let (w, h) = size(&doc, svg);
    let scale = (wanted.0 as f32 / w).max(wanted.1 as f32 / h);
    let mut scale = if scale > 0.0 { scale } else { 1.0 };
    if w * h * scale * scale > most as f32 {
        scale = sqrtf(most as f32 / (w * h)) * 0.99;
    }
    let long = |v: f32| (floorf(v * scale + 0.5) as usize).max(1);
    if long(w).checked_mul(long(h))? > most {
        return None;
    }
    let picture = draw(&doc, svg, &sheet, 0xFF00_0000, long(w), long(h));
    Some((picture, (floorf(w + 0.5) as usize, floorf(h + 0.5) as usize)))
}

/// Draws one element of a page. `color` is that of the text around it.
pub fn draw(doc: &Document, svg: usize, sheet: &Sheet, color: u32, w: usize, h: usize) -> Picture {
    let mut names = BTreeMap::new();
    for n in 0..doc.nodes.len() {
        if let Some(id) = doc.attr(n, "id") {
            names.entry(id).or_insert(n);
        }
    }
    let pen = Pen { width: 1.0, cap: Cap::Flat, join: Join::Pointed, most: 4.0, dashes: Vec::new(), start: 0.0 };
    let mut look = Look {
        fill: Paint::Color(0xFF00_0000),
        stroke: Paint::None,
        fill_clear: 1.0,
        stroke_clear: 1.0,
        clear: 1.0,
        even: false,
        clip_even: false,
        pen,
        color,
        hidden: false,
        gone: false,
    };
    let out = Picture { pixels: vec![0; w * h], w, h };
    let mut d = Drawing { doc, sheet, names, out, view: (w as f32, h as f32), work: 0 };
    // What the page around says also counts.
    let mut above = Vec::new();
    let mut n = doc.nodes[svg].parent;
    while n != 0 && above.len() < 200 {
        above.push(n);
        n = doc.nodes[n].parent;
    }
    let mut around = Around::default();
    for n in above.into_iter().rev() {
        look = d.look(n, &look, &around).0;
        around = around.inside(doc, n);
    }
    (look.color, look.clear) = (color, 1.0);
    let place = d.fit(svg, [0.0, 0.0, w as f32, h as f32]);
    d.group(svg, &look, place, None, around, 0);
    d.out
}

impl<'a> Drawing<'a> {
    /// All declarations for an element, the strongest last.
    fn said(&self, n: usize, around: &Around) -> Vec<(String, String)> {
        let doc = self.doc;
        let mut out: Vec<(String, String)> = Vec::new();
        for (name, value) in &doc.nodes[n].attrs {
            if matches!(name.as_str(), "fill" | "stroke" | "color" | "opacity" | "display" | "visibility" | "transform" | "clip-path" | "clip-rule" | "stop-color" | "stop-opacity")
                || name.starts_with("fill-") || name.starts_with("stroke-")
            {
                out.push((name.clone(), value.trim().to_string()));
            }
        }
        let rules = self.sheet.matching(doc, n, around);
        let own = doc.attr(n, "style").map(declarations).unwrap_or_default();
        for important in [false, true] {
            for (name, value, _, _) in rules.iter().copied().chain(&own).filter(|d| d.2 == important) {
                out.extend(with_variables(value, |name| self.sheet.variables.get(name).map(String::as_str)).map(|v| (name.clone(), v.trim().to_string())));
            }
        }
        out
    }

    /// The look of an element, and where it is moved to and what cuts it out.
    fn look(&self, n: usize, outer: &Look, around: &Around) -> (Look, Matrix, Option<String>) {
        let mut look = Look { clear: 1.0, gone: false, ..outer.clone() };
        let (mut place, mut clip) = (Matrix::SAME, None);
        let whole = (self.view.0 + self.view.1) / 2.0;
        for (name, value) in self.said(n, around) {
            let v = value.as_str();
            if v == "inherit" {
                continue;
            }
            let part = || {
                let n = length(v, 1.0)?;
                Some(n.clamp(0.0, 1.0))
            };
            match name.as_str() {
                "fill" => look.fill = paint(v).unwrap_or(look.fill),
                "stroke" => look.stroke = paint(v).unwrap_or(look.stroke),
                "color" => look.color = color(v).unwrap_or(look.color),
                "fill-opacity" => look.fill_clear = part().unwrap_or(1.0),
                "stroke-opacity" => look.stroke_clear = part().unwrap_or(1.0),
                "opacity" => look.clear = part().unwrap_or(1.0),
                "fill-rule" => look.even = v == "evenodd",
                "clip-rule" => look.clip_even = v == "evenodd",
                "stroke-width" => look.pen.width = length(v, whole).unwrap_or(1.0).max(0.0),
                "stroke-linecap" => look.pen.cap = match v {
                    "round" => Cap::Round,
                    "square" => Cap::Square,
                    _ => Cap::Flat,
                },
                "stroke-linejoin" => look.pen.join = match v {
                    "round" => Join::Round,
                    "bevel" => Join::Flat,
                    _ => Join::Pointed,
                },
                "stroke-miterlimit" => look.pen.most = length(v, 1.0).unwrap_or(4.0).max(1.0),
                "stroke-dasharray" => look.pen.dashes = v.split([',', ' ']).filter_map(|v| length(v, whole)).take(100).collect(),
                "stroke-dashoffset" => look.pen.start = length(v, whole).unwrap_or(0.0),
                "display" => look.gone = v == "none",
                "visibility" => look.hidden = matches!(v, "hidden" | "collapse"),
                "transform" => place = Matrix::parse(&v.replace("px", "").replace("deg", "")),
                "clip-path" => clip = name_in(v).map(String::from),
                _ => {}
            }
        }
        (look, place, clip)
    }

    /// Brings what `viewBox` names into a place.
    fn fit(&mut self, n: usize, [x, y, w, h]: [f32; 4]) -> Matrix {
        let Some([bx, by, bw, bh]) = view_box(self.doc, n) else {
            self.view = (w, h);
            return Matrix([1.0, 0.0, 0.0, 1.0, x, y]);
        };
        self.view = (bw, bh);
        let how = self.doc.attr(n, "preserveaspectratio").unwrap_or("").to_ascii_lowercase();
        let (mut sx, mut sy) = (w / bw, h / bh);
        if !how.contains("none") {
            let one = if how.contains("slice") { sx.max(sy) } else { sx.min(sy) };
            (sx, sy) = (one, one);
        }
        let share = |axis: &str| match how.find(axis).map(|at| &how[at + 1..]) {
            Some(v) if v.starts_with("min") => 0.0,
            Some(v) if v.starts_with("max") => 1.0,
            _ => 0.5,
        };
        Matrix([sx, 0.0, 0.0, sy, x + (w - bw * sx) * share("x") - bx * sx, y + (h - bh * sy) * share("y") - by * sy])
    }

    fn number(&self, n: usize, name: &str, whole: f32) -> f32 {
        self.doc.attr(n, name).and_then(|v| length(v, whole)).unwrap_or(0.0)
    }

    fn group(&mut self, n: usize, outer: &Look, place: Matrix, mask: Option<Mask>, around: Around, depth: usize) {
        let (mut look, own, clip) = self.look(n, outer, &around);
        if look.gone {
            return;
        }
        // One that is partly seen through: near enough, each shape in it is.
        (look.fill_clear, look.stroke_clear) = (look.fill_clear * look.clear, look.stroke_clear * look.clear);
        // The outermost is moved by the page, not here.
        let place = if depth == 0 { place } else { place.with(own) };
        let mask = match clip {
            Some(name) => self.cut(&name, &look, place, mask, depth),
            None => mask,
        };
        self.children(n, &look, place, mask, around.inside(self.doc, n), depth);
    }

    fn children(&mut self, n: usize, look: &Look, place: Matrix, mask: Option<Mask>, around: Around, depth: usize) {
        let doc = self.doc;
        for c in doc.nodes[n].children.iter().copied().filter(|c| !doc.is_text(*c)) {
            self.element(c, look, place, mask.clone(), around, depth + 1);
        }
    }

    fn element(&mut self, n: usize, outer: &Look, place: Matrix, mask: Option<Mask>, around: Around, depth: usize) {
        self.work += 100;
        if depth > MAX_DEPTH || self.work > MAX_WORK {
            return;
        }
        let doc = self.doc;
        match doc.tag(n) {
            "g" | "a" | "switch" => self.group(n, outer, place, mask, around, depth),
            "svg" => {
                let view = self.view;
                let size = |name, whole: f32| doc.attr(n, name).and_then(|v| length(v, whole)).unwrap_or(whole);
                let area = [self.number(n, "x", view.0), self.number(n, "y", view.1), size("width", view.0), size("height", view.1)];
                let place = place.with(self.fit(n, area));
                self.group(n, outer, place, mask, around, depth);
                self.view = view;
            }
            "use" => {
                let name = doc.attr(n, "href").or(doc.attr(n, "xlink:href")).and_then(|h| h.strip_prefix('#'));
                let Some(target) = name.and_then(|n| self.names.get(n).copied()) else { return };
                let (mut look, own, clip) = self.look(n, outer, &around);
                if look.gone {
                    return;
                }
                (look.fill_clear, look.stroke_clear) = (look.fill_clear * look.clear, look.stroke_clear * look.clear);
                let (x, y) = (self.number(n, "x", self.view.0), self.number(n, "y", self.view.1));
                let place = place.with(own).with(Matrix([1.0, 0.0, 0.0, 1.0, x, y]));
                let mask = match clip {
                    Some(name) => self.cut(&name, &look, place, mask, depth),
                    None => mask,
                };
                if matches!(doc.tag(target), "symbol" | "svg") {
                    let view = self.view;
                    let size = |name, whole: f32| doc.attr(n, name).or(doc.attr(target, name)).and_then(|v| length(v, whole)).unwrap_or(whole);
                    let place = place.with(self.fit(target, [0.0, 0.0, size("width", view.0), size("height", view.1)]));
                    let (look, ..) = self.look(target, &look, &around);
                    self.children(target, &look, place, mask, around.inside(doc, target), depth);
                    self.view = view;
                } else {
                    self.element(target, &look, place, mask, around, depth + 1);
                }
            }
            _ => {
                let (look, own, clip) = self.look(n, outer, &around);
                let place = place.with(own);
                if look.hidden || look.gone {
                    return;
                }
                let Some(path) = self.shape(n, place.scale()) else { return };
                let mask = match clip {
                    Some(name) => self.cut(&name, &look, place, mask, depth),
                    None => mask,
                };
                self.paint(&path, &look, place, mask.as_deref().map(Vec::as_slice), doc.tag(n) != "line");
            }
        }
    }

    /// The shape of an element, and counts the work for it.
    fn shape(&mut self, n: usize, scale: f32) -> Option<Path> {
        if self.work > MAX_WORK {
            return None;
        }
        self.work += ["d", "points"].iter().filter_map(|a| self.doc.attr(n, a)).map(str::len).sum::<usize>() * 4;
        let path = self.outline(n, scale)?;
        self.work += path.count * 16;
        Some(path)
    }

    fn outline(&self, n: usize, scale: f32) -> Option<Path> {
        let doc = self.doc;
        let (vw, vh) = self.view;
        let x = |name| self.number(n, name, vw);
        let y = |name| self.number(n, name, vh);
        Some(match doc.tag(n) {
            "path" => Path::parse(doc.attr(n, "d")?, scale),
            "rect" => {
                let read = |name, whole| doc.attr(n, name).and_then(|v| length(v, whole));
                let (rx, ry) = (read("rx", vw), read("ry", vh));
                let (rx, ry) = (rx.or(ry).unwrap_or(0.0), ry.or(rx).unwrap_or(0.0));
                Path::rect([x("x"), y("y"), x("width"), y("height")], rx, ry, scale)
            }
            "circle" => {
                let r = self.number(n, "r", (vw + vh) / 2.0);
                Path::ellipse(x("cx"), y("cy"), r, r, scale)
            }
            "ellipse" => Path::ellipse(x("cx"), y("cy"), x("rx"), y("ry"), scale),
            "line" => {
                let mut path = Path::default();
                path.start((x("x1"), y("y1")));
                path.line((x("x2"), y("y2")));
                path
            }
            tag @ ("polyline" | "polygon") => {
                let mut path = Path::default();
                for p in numbers(doc.attr(n, "points")?).chunks_exact(2) {
                    path.line((p[0], p[1]));
                }
                if tag == "polygon" {
                    path.close();
                }
                path
            }
            _ => return None,
        })
    }

    /// What is seen through a `clipPath`, within what was seen before.
    fn cut(&mut self, name: &str, look: &Look, place: Matrix, mask: Option<Mask>, depth: usize) -> Option<Mask> {
        let Some(clip) = self.names.get(name).copied().filter(|n| self.doc.tag(*n) == "clippath" && depth < MAX_DEPTH) else { return mask };
        if self.doc.attr(clip, "clippathunits") == Some("objectBoundingBox") {
            return mask;
        }
        self.work += self.out.w * self.out.h;
        if self.work > MAX_WORK {
            return mask;
        }
        let mut all = vec![0u8; self.out.w * self.out.h];
        let place = place.with(self.doc.attr(clip, "transform").map_or(Matrix::SAME, Matrix::parse));
        let doc = self.doc;
        for c in doc.nodes[clip].children.iter().copied().take(200) {
            let mut c = c;
            if self.doc.is_text(c) {
                continue;
            }
            let (look, mut own, _) = self.look(c, look, &Around::default());
            if self.doc.tag(c) == "use" {
                let Some(name) = self.doc.attr(c, "href").or(self.doc.attr(c, "xlink:href")).and_then(|h| h.strip_prefix('#')) else { continue };
                let Some(target) = self.names.get(name) else { continue };
                c = *target;
                own = own.with(self.look(c, &look, &Around::default()).1);
            }
            let place = place.with(own);
            if let Some(path) = self.shape(c, place.scale()) {
                let w = self.out.w;
                cover(&path.moved(&place), look.clip_even, FINE, (w, self.out.h), &mut self.work, |x, y, by| {
                    let a = &mut all[y * w + x];
                    *a = (*a).max((by * 255.0) as u8);
                });
            }
        }
        if let Some(old) = mask {
            all.iter_mut().zip(old.iter()).for_each(|(a, b)| *a = (*a as u16 * *b as u16 / 255) as u8);
        }
        Some(Rc::new(all))
    }

    fn paint(&mut self, path: &Path, look: &Look, place: Matrix, mask: Option<&[u8]>, area: bool) {
        let bounds = path.bounds();
        if bounds[0] > bounds[2] {
            return;
        }
        let faint = look.clear;
        if let Some(ink) = self.ink(&look.fill, look, bounds, place).filter(|_| area) {
            self.fill(&path.clone().moved(&place), look.even, &ink, look.fill_clear * faint, mask);
        }
        if look.pen.width > 0.0 {
            if let Some(ink) = self.ink(&look.stroke, look, bounds, place) {
                let path = if look.pen.dashes.is_empty() { path.clone() } else { path.dashed(&look.pen.dashes, look.pen.start) };
                // Each point may become a round corner.
                self.work += path.count * 64;
                if self.work > MAX_WORK {
                    return;
                }
                let mut path = path.stroked(&look.pen, place.scale()).moved(&place);
                if place.area() < 0.0 {
                    path.parts.iter_mut().for_each(|p| p.0.reverse());
                }
                self.fill(&path, false, &ink, look.stroke_clear * faint, mask);
            }
        }
    }

    fn fill(&mut self, path: &Path, even: bool, ink: &Ink, clear: f32, mask: Option<&[u8]>) {
        let w = self.out.w;
        let mut pixels = core::mem::take(&mut self.out.pixels);
        cover(path, even, FINE, (w, self.out.h), &mut self.work, |x, y, by| {
            let i = y * w + x;
            let seen = mask.map_or(255, |m| m[i]);
            if seen > 0 {
                let color = ink.at(x as f32 + 0.5, y as f32 + 0.5);
                let alpha = (color >> 24) as f32 / 255.0 * by * clear * (seen as f32 / 255.0);
                pixels[i] = over(pixels[i], color, alpha);
            }
        });
        self.out.pixels = pixels;
    }

    fn ink(&self, paint: &Paint, look: &Look, bounds: [f32; 4], place: Matrix) -> Option<Ink> {
        match paint {
            Paint::None => None,
            Paint::Color(c) => Some(Ink::Color(*c)),
            Paint::Text => Some(Ink::Color(look.color)),
            Paint::Named(name, other) => {
                let found = self.names.get(name.as_str()).and_then(|n| self.gradient(*n, look, bounds, place));
                found.or(other.map(Ink::Color))
            }
        }
    }

    fn gradient(&self, n: usize, look: &Look, bounds: [f32; 4], place: Matrix) -> Option<Ink> {
        let doc = self.doc;
        let radial = match doc.tag(n) {
            "lineargradient" => false,
            "radialgradient" => true,
            _ => return None,
        };
        // What is not said here can be in another one that it names.
        let mut all = vec![n];
        while let Some(next) = all.last().and_then(|n| doc.attr(*n, "href").or(doc.attr(*n, "xlink:href"))).and_then(|h| h.strip_prefix('#')) {
            match self.names.get(next) {
                Some(n) if all.len() < 5 && !all.contains(n) => all.push(*n),
                _ => break,
            }
        }
        let attr = |name: &str| all.iter().find_map(|n| doc.attr(*n, name));
        let own = attr("gradientunits") == Some("userSpaceOnUse");
        let whole = if own { self.view } else { (1.0, 1.0) };
        let get = |name: &str, usual: f32, whole: f32| attr(name).and_then(|v| length(v, whole)).unwrap_or(usual * whole);
        let mut m = place;
        if !own {
            let (w, h) = (bounds[2] - bounds[0], bounds[3] - bounds[1]);
            m = m.with(Matrix([w.max(1e-4), 0.0, 0.0, h.max(1e-4), bounds[0], bounds[1]]));
        }
        m = m.with(attr("gradienttransform").map_or(Matrix::SAME, Matrix::parse));
        let mut stops: Vec<(f32, u32)> = Vec::new();
        let from = all.iter().find(|n| doc.nodes[**n].children.iter().any(|c| doc.tag(*c) == "stop"))?;
        for c in doc.nodes[*from].children.iter().copied().filter(|c| doc.tag(*c) == "stop").take(100) {
            let (mut tint, mut clear) = (0xFF00_0000, 1.0);
            for (name, value) in self.said(c, &Around::default()) {
                match name.as_str() {
                    "stop-color" if value.eq_ignore_ascii_case("currentcolor") => tint = look.color,
                    "stop-color" => tint = color(&value).unwrap_or(tint),
                    "stop-opacity" => clear = length(&value, 1.0).unwrap_or(1.0).clamp(0.0, 1.0),
                    _ => {}
                }
            }
            let at = doc.attr(c, "offset").and_then(|v| length(v, 1.0)).unwrap_or(0.0).clamp(0.0, 1.0);
            let at = at.max(stops.last().map_or(0.0, |s| s.0));
            stops.push((at, (((tint >> 24) as f32 * clear) as u32) << 24 | tint & 0xFF_FFFF));
        }
        let table = table(&stops);
        let shape = if radial {
            let c = (get("cx", 0.5, whole.0), get("cy", 0.5, whole.1));
            let r = get("r", 0.5, (whole.0 + whole.1) / 2.0).max(1e-6);
            let mut f = (attr("fx").and_then(|v| length(v, whole.0)).unwrap_or(c.0), attr("fy").and_then(|v| length(v, whole.1)).unwrap_or(c.1));
            let (dx, dy) = (f.0 - c.0, f.1 - c.1);
            let far = sqrtf(dx * dx + dy * dy);
            if far > r * 0.99 {
                f = (c.0 + dx * r * 0.99 / far, c.1 + dy * r * 0.99 / far);
            }
            Shape::Round(c, r, f)
        } else {
            Shape::Line((get("x1", 0.0, whole.0), get("y1", 0.0, whole.1)), (get("x2", 1.0, whole.0), get("y2", 0.0, whole.1)))
        };
        let spread = match attr("spreadmethod") {
            Some("repeat") => Spread::Repeat,
            Some("reflect") => Spread::Reflect,
            _ => Spread::Stay,
        };
        Some(Ink::Gradient(Box::new(Gradient { back: m.back()?, shape, table, spread })))
    }
}

fn paint(v: &str) -> Option<Paint> {
    if v.eq_ignore_ascii_case("none") {
        return Some(Paint::None);
    }
    if v.eq_ignore_ascii_case("currentcolor") {
        return Some(Paint::Text);
    }
    if let Some(name) = name_in(v) {
        let other = v.split_once(')').and_then(|(_, o)| color(o));
        return Some(Paint::Named(name.into(), other));
    }
    color(v).map(Paint::Color)
}

/// The name in `url(#name)`.
fn name_in(v: &str) -> Option<&str> {
    let inside = v.trim().strip_prefix("url(")?.split(')').next()?;
    inside.trim().trim_matches(['"', '\'']).strip_prefix('#')
}
