//! SVG drawings: shapes, lines, gradients, groups, `use`, cut-outs and style sheets. Text,
//! filters, masks and patterns are left out, and so is everything that moves.

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use core::f32::consts::PI;

use libm::{acosf, ceilf, cosf, fabsf, floorf, sinf, sqrtf, tanf};
use vayra_web::css::{declarations, Around, Sheet};
use vayra_web::style::{color, with_variables};
use vayra_web::Document;

use crate::Picture;

/// Lines in each row of pixels that are looked at.
const FINE: usize = 5;
const MAX_POINTS: usize = 400_000;
const MAX_DEPTH: usize = 40;
/// Bounds the work for one drawing: about one for each pixel or edge touched.
const MAX_WORK: usize = 400_000_000;

type Point = (f32, f32);

/// `x' = a x + c y + e`, `y' = b x + d y + f`.
#[derive(Clone, Copy, Debug)]
struct Matrix([f32; 6]);

impl Matrix {
    const SAME: Self = Self([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);

    fn at(&self, (x, y): Point) -> Point {
        let m = &self.0;
        (m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5])
    }

    /// First `inner`, then this one.
    fn with(&self, inner: Self) -> Self {
        let (m, n) = (&self.0, &inner.0);
        let (e, f) = self.at((n[4], n[5]));
        Self([
            m[0] * n[0] + m[2] * n[1],
            m[1] * n[0] + m[3] * n[1],
            m[0] * n[2] + m[2] * n[3],
            m[1] * n[2] + m[3] * n[3],
            e,
            f,
        ])
    }

    fn area(&self) -> f32 {
        self.0[0] * self.0[3] - self.0[1] * self.0[2]
    }

    fn scale(&self) -> f32 {
        sqrtf(fabsf(self.area()))
    }

    fn back(&self) -> Option<Self> {
        let (m, d) = (&self.0, self.area());
        if !d.is_finite() || fabsf(d) < 1e-12 {
            return None;
        }
        let (a, b, c, e) = (m[3] / d, -m[1] / d, -m[2] / d, m[0] / d);
        Some(Self([a, b, c, e, -(a * m[4] + c * m[5]), -(b * m[4] + e * m[5])]))
    }

    fn parse(text: &str) -> Self {
        let mut all = Self::SAME;
        for part in text.split(')').take(50) {
            let Some((name, values)) = part.split_once('(') else { continue };
            let v = numbers(values);
            let get = |i: usize, usual: f32| v.get(i).copied().unwrap_or(usual);
            let turned = |by: f32| {
                let (s, c) = (sinf(by * PI / 180.0), cosf(by * PI / 180.0));
                Self([c, s, -s, c, 0.0, 0.0])
            };
            let moved = |x: f32, y: f32| Self([1.0, 0.0, 0.0, 1.0, x, y]);
            let next = match name.trim_matches(|c: char| c == ',' || c.is_whitespace()).to_ascii_lowercase().as_str() {
                "matrix" if v.len() == 6 => Self([v[0], v[1], v[2], v[3], v[4], v[5]]),
                "translate" => moved(get(0, 0.0), get(1, 0.0)),
                "scale" => Self([get(0, 1.0), 0.0, 0.0, get(1, get(0, 1.0)), 0.0, 0.0]),
                "rotate" => {
                    let (x, y) = (get(1, 0.0), get(2, 0.0));
                    moved(x, y).with(turned(get(0, 0.0))).with(moved(-x, -y))
                }
                "skewx" => Self([1.0, 0.0, tanf(get(0, 0.0) * PI / 180.0), 1.0, 0.0, 0.0]),
                "skewy" => Self([1.0, tanf(get(0, 0.0) * PI / 180.0), 0.0, 1.0, 0.0, 0.0]),
                _ => continue,
            };
            all = all.with(next);
        }
        all
    }
}

/// Reads numbers that may stand without anything between them: `1-2.5.5`.
struct Numbers<'a>(&'a [u8]);

impl Numbers<'_> {
    fn skip(&mut self) {
        let skip = self.0.iter().take_while(|b| b.is_ascii_whitespace() || **b == b',').count();
        self.0 = &self.0[skip..];
    }

    fn next(&mut self) -> Option<f32> {
        self.skip();
        let b = self.0;
        let mut i = matches!(b.first(), Some(b'+' | b'-')) as usize;
        let mut dot = false;
        while let Some(c) = b.get(i) {
            match c {
                b'0'..=b'9' => {}
                b'.' if !dot => dot = true,
                _ => break,
            }
            i += 1;
        }
        if matches!(b.get(i), Some(b'e' | b'E')) {
            let sign = matches!(b.get(i + 1), Some(b'+' | b'-')) as usize;
            let digits = b[(i + 1 + sign).min(b.len())..].iter().take_while(|b| b.is_ascii_digit()).count();
            if digits > 0 {
                i += 1 + sign + digits;
            }
        }
        let n: f32 = core::str::from_utf8(&b[..i]).ok()?.parse().ok()?;
        self.0 = &b[i..];
        n.is_finite().then(|| n.clamp(-1e7, 1e7))
    }

    /// Part of an arc: `0` or `1`, often with nothing after it.
    fn flag(&mut self) -> Option<bool> {
        self.skip();
        let (first, rest) = self.0.split_first()?;
        self.0 = rest;
        match first {
            b'0' => Some(false),
            b'1' => Some(true),
            _ => None,
        }
    }
}

fn numbers(text: &str) -> Vec<f32> {
    let mut all = Numbers(text.as_bytes());
    core::iter::from_fn(|| all.next()).take(MAX_POINTS).collect()
}

/// A length; `whole` is what percents are of.
fn length(text: &str, whole: f32) -> Option<f32> {
    let mut rest = Numbers(text.trim().as_bytes());
    let n = rest.next()?;
    Some(match rest.0 {
        b"%" => n * whole / 100.0,
        b"em" | b"rem" => n * 16.0,
        b"pt" => n * 4.0 / 3.0,
        b"mm" => n * 3.78,
        b"cm" => n * 37.8,
        b"in" => n * 96.0,
        _ => n,
    })
}

/// Lines through points; `true` if the end meets the start.
#[derive(Default, Clone)]
struct Path {
    parts: Vec<(Vec<Point>, bool)>,
    count: usize,
}

impl Path {
    fn start(&mut self, p: Point) {
        self.count += 1;
        self.parts.push((vec![p], false));
    }

    fn line(&mut self, p: Point) {
        if self.count >= MAX_POINTS {
            return;
        }
        self.count += 1;
        match self.parts.last_mut() {
            Some(part) if !part.1 => part.0.push(p),
            // After an end, the next one starts where that one did.
            Some(part) => {
                let first = part.0[0];
                self.parts.push((vec![first, p], false));
            }
            None => self.parts.push((vec![p], false)),
        }
    }

    fn last(&self) -> Point {
        self.parts.last().map_or((0.0, 0.0), |p| if p.1 { p.0[0] } else { p.0[p.0.len() - 1] })
    }

    fn close(&mut self) {
        if let Some(part) = self.parts.last_mut() {
            part.1 = true;
        }
    }

    /// `scale`: pixels for a length of one.
    fn curve(&mut self, a: Point, b: Point, end: Point, scale: f32) {
        let from = self.last();
        let far = |p: Point, q: Point| fabsf(p.0 - q.0) + fabsf(p.1 - q.1);
        let steps = ceilf(sqrtf((far(from, a) + far(a, b) + far(b, end)) * scale) * 0.8).clamp(2.0, 100.0) as usize;
        for i in 1..=steps {
            let t = i as f32 / steps as f32;
            let u = 1.0 - t;
            let (f, g, h, k) = (u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t);
            self.line((f * from.0 + g * a.0 + h * b.0 + k * end.0, f * from.1 + g * a.1 + h * b.1 + k * end.1));
        }
    }

    fn simple_curve(&mut self, c: Point, end: Point, scale: f32) {
        let from = self.last();
        let near = |p: Point| (p.0 + (c.0 - p.0) * 2.0 / 3.0, p.1 + (c.1 - p.1) * 2.0 / 3.0);
        self.curve(near(from), near(end), end, scale);
    }

    /// Around `(x, y)`, from one angle on.
    fn round(&mut self, (x, y): Point, (rx, ry): Point, turn: f32, from: f32, by: f32, scale: f32) {
        let steps = ceilf(sqrtf(rx.max(ry) * scale) * 1.5 * fabsf(by)).clamp(4.0, 200.0) as usize;
        let (s, c) = (sinf(turn), cosf(turn));
        for i in 1..=steps {
            let at = from + by * i as f32 / steps as f32;
            let (px, py) = (rx * cosf(at), ry * sinf(at));
            self.line((x + px * c - py * s, y + px * s + py * c));
        }
    }

    fn arc(&mut self, (rx, ry): Point, turn: f32, large: bool, sweep: bool, end: Point, scale: f32) {
        let from = self.last();
        let (mut rx, mut ry) = (fabsf(rx), fabsf(ry));
        if rx < 1e-6 || ry < 1e-6 || from == end {
            return self.line(end);
        }
        let turn = turn * PI / 180.0;
        let (s, c) = (sinf(turn), cosf(turn));
        let (dx, dy) = ((from.0 - end.0) / 2.0, (from.1 - end.1) / 2.0);
        let (x, y) = (c * dx + s * dy, c * dy - s * dx);
        let over = x * x / (rx * rx) + y * y / (ry * ry);
        if over > 1.0 {
            (rx, ry) = (rx * sqrtf(over), ry * sqrtf(over));
        }
        let below = rx * rx * y * y + ry * ry * x * x;
        let k = sqrtf(((rx * rx * ry * ry - below) / below.max(1e-20)).max(0.0)) * if large == sweep { -1.0 } else { 1.0 };
        let (cx, cy) = (k * rx * y / ry, -k * ry * x / rx);
        let center = (c * cx - s * cy + (from.0 + end.0) / 2.0, s * cx + c * cy + (from.1 + end.1) / 2.0);
        let angle = |x: f32, y: f32| {
            let a = acosf((x / sqrtf(x * x + y * y).max(1e-20)).clamp(-1.0, 1.0));
            if y < 0.0 { -a } else { a }
        };
        let first = angle((x - cx) / rx, (y - cy) / ry);
        let mut by = angle((-x - cx) / rx, (-y - cy) / ry) - first;
        if sweep && by < 0.0 {
            by += 2.0 * PI;
        } else if !sweep && by > 0.0 {
            by -= 2.0 * PI;
        }
        self.round(center, (rx, ry), turn, first, by, scale);
        self.line(end);
    }

    fn parse(text: &str, scale: f32) -> Self {
        let mut path = Self::default();
        path.read(text, scale);
        path
    }

    /// Ends at the first mistake; what came before it is drawn.
    fn read(&mut self, text: &str, scale: f32) -> Option<()> {
        let mut n = Numbers(text.as_bytes());
        let mut command = 0;
        // The last control point, for curves that go on smoothly.
        let (mut cubic, mut simple) = (None, None);
        while self.count < MAX_POINTS {
            n.skip();
            let b = *n.0.first()?;
            if b.is_ascii_alphabetic() {
                command = b;
                n.0 = &n.0[1..];
            } else if command == 0 || matches!(command, b'z' | b'Z') {
                return None;
            }
            let at = self.last();
            let own = command.is_ascii_lowercase();
            let (ox, oy) = if own { at } else { (0.0, 0.0) };
            let mut point = || Some((n.next()? + ox, n.next()? + oy));
            let mirror = |c: Option<Point>| c.map_or(at, |c| (2.0 * at.0 - c.0, 2.0 * at.1 - c.1));
            let (mut next_cubic, mut next_simple) = (None, None);
            match command.to_ascii_uppercase() {
                b'M' => {
                    let p = point()?;
                    self.start(p);
                    // More points after the first are lines.
                    command = if own { b'l' } else { b'L' };
                }
                b'L' => {
                    let p = point()?;
                    self.line(p)
                }
                b'H' => self.line((n.next()? + ox, at.1)),
                b'V' => self.line((at.0, n.next()? + oy)),
                b'C' | b'S' => {
                    let a = if command.eq_ignore_ascii_case(&b'C') { point()? } else { mirror(cubic) };
                    let (b, end) = (point()?, point()?);
                    self.curve(a, b, end, scale);
                    next_cubic = Some(b);
                }
                b'Q' | b'T' => {
                    let c = if command.eq_ignore_ascii_case(&b'Q') { point()? } else { mirror(simple) };
                    let end = point()?;
                    self.simple_curve(c, end, scale);
                    next_simple = Some(c);
                }
                b'A' => {
                    let (r, turn) = ((n.next()?, n.next()?), n.next()?);
                    let (large, sweep) = (n.flag()?, n.flag()?);
                    let end = (n.next()? + ox, n.next()? + oy);
                    self.arc(r, turn, large, sweep, end, scale);
                }
                b'Z' => self.close(),
                _ => return None,
            }
            (cubic, simple) = (next_cubic, next_simple);
        }
        None
    }

    fn ellipse(x: f32, y: f32, rx: f32, ry: f32, scale: f32) -> Self {
        let mut path = Self::default();
        if rx > 0.0 && ry > 0.0 {
            path.start((x + rx, y));
            path.round((x, y), (rx, ry), 0.0, 0.0, 2.0 * PI, scale);
            path.close();
        }
        path
    }

    fn rect([x, y, w, h]: [f32; 4], rx: f32, ry: f32, scale: f32) -> Self {
        let mut path = Self::default();
        if w <= 0.0 || h <= 0.0 {
            return path;
        }
        let (rx, ry) = (rx.clamp(0.0, w / 2.0), ry.clamp(0.0, h / 2.0));
        path.start((x + rx, y));
        for (corner, from) in [((x + w - rx, y + ry), -0.5), ((x + w - rx, y + h - ry), 0.0), ((x + rx, y + h - ry), 0.5), ((x + rx, y + ry), 1.0)] {
            if rx > 0.0 && ry > 0.0 {
                let (s, c) = (sinf(from * PI), cosf(from * PI));
                path.line((corner.0 + rx * c, corner.1 + ry * s));
                path.round(corner, (rx, ry), 0.0, from * PI, PI / 2.0, scale);
            } else {
                path.line(corner);
            }
        }
        path.close();
        path
    }

    fn moved(mut self, m: &Matrix) -> Self {
        self.parts.iter_mut().flat_map(|p| &mut p.0).for_each(|p| *p = m.at(*p));
        self
    }

    /// Left, top, right and bottom.
    fn bounds(&self) -> [f32; 4] {
        let mut b = [f32::MAX, f32::MAX, f32::MIN, f32::MIN];
        for p in self.parts.iter().flat_map(|p| &p.0) {
            b = [b[0].min(p.0), b[1].min(p.1), b[2].max(p.0), b[3].max(p.1)];
        }
        b
    }

    /// Cut into dashes.
    fn dashed(&self, dashes: &[f32], start: f32) -> Self {
        let sum: f32 = dashes.iter().sum();
        if dashes.is_empty() || dashes.iter().any(|d| *d < 0.0) || sum < 1e-3 {
            return self.clone();
        }
        let mut out = Self::default();
        // Every part starts at the same place in the dashes.
        let mut first = 0;
        let twice = sum * 2.0;
        let mut into = start - floorf(start / twice) * twice;
        while into >= dashes[first % dashes.len()] && first < 10_000 {
            into -= dashes[first % dashes.len()];
            first += 1;
        }
        for (points, closed) in &self.parts {
            let mut i = first;
            let mut left = dashes[i % dashes.len()] - into;
            if i % 2 == 0 {
                out.start(points[0]);
            }
            let again = closed.then_some(points[0]);
            let mut at = points[0];
            for to in points[1..].iter().copied().chain(again) {
                loop {
                    let (dx, dy) = (to.0 - at.0, to.1 - at.1);
                    let far = sqrtf(dx * dx + dy * dy);
                    if far <= left || out.count >= MAX_POINTS {
                        left -= far;
                        break;
                    }
                    at = (at.0 + dx * left / far, at.1 + dy * left / far);
                    if i % 2 == 0 {
                        out.line(at);
                    } else {
                        out.start(at);
                    }
                    i += 1;
                    left = dashes[i % dashes.len()];
                    out.count += 1;
                }
                if i % 2 == 0 {
                    out.line(to);
                }
                at = to;
            }
        }
        out
    }

    /// The area that a pen covers: pieces that all turn the same way, one over the other.
    fn stroked(&self, pen: &Pen, scale: f32) -> Self {
        let mut out = Self::default();
        let half = pen.width / 2.0;
        let mut add = |points: &[Point]| {
            if out.count < MAX_POINTS {
                let area: f32 = (0..points.len()).map(|i| (points[i], points[(i + 1) % points.len()])).map(|(p, q)| p.0 * q.1 - q.0 * p.1).sum();
                let mut points = points.to_vec();
                if area < 0.0 {
                    points.reverse();
                }
                out.count += points.len();
                out.parts.push((points, true));
            }
        };
        let circle = |p: Point| Self::ellipse(p.0, p.1, half, half, scale).parts.pop().map_or(Vec::new(), |p| p.0);
        for (points, closed) in &self.parts {
            let mut all: Vec<Point> = Vec::with_capacity(points.len() + 1);
            for p in points.iter().copied().chain(closed.then_some(points[0])) {
                if all.last().is_none_or(|l| fabsf(l.0 - p.0) + fabsf(l.1 - p.1) > 1e-5) {
                    all.push(p);
                }
            }
            if all.len() < 2 {
                let (x, y) = points[0];
                match pen.cap {
                    Cap::Round => add(&circle((x, y))),
                    Cap::Square => add(&[(x - half, y - half), (x + half, y - half), (x + half, y + half), (x - half, y + half)]),
                    Cap::Flat => {}
                }
                continue;
            }
            // For each line its direction, as long as half the pen.
            let ways: Vec<Point> = all.windows(2).map(|p| {
                let (dx, dy) = (p[1].0 - p[0].0, p[1].1 - p[0].1);
                let far = sqrtf(dx * dx + dy * dy).max(1e-9);
                (dx * half / far, dy * half / far)
            }).collect();
            let last = ways.len() - 1;
            for (i, (dx, dy)) in ways.iter().copied().enumerate() {
                let (mut a, mut b) = (all[i], all[i + 1]);
                if let (Cap::Square, false) = (pen.cap, *closed) {
                    if i == 0 {
                        a = (a.0 - dx, a.1 - dy);
                    }
                    if i == last {
                        b = (b.0 + dx, b.1 + dy);
                    }
                }
                add(&[(a.0 - dy, a.1 + dx), (b.0 - dy, b.1 + dx), (b.0 + dy, b.1 - dx), (a.0 + dy, a.1 - dx)]);
            }
            if let (Cap::Round, false) = (pen.cap, *closed) {
                add(&circle(all[0]));
                add(&circle(all[all.len() - 1]));
            }
            for i in 0..ways.len() {
                let (one, two) = match i {
                    _ if i < last => (ways[i], ways[i + 1]),
                    _ if *closed => (ways[last], ways[0]),
                    _ => break,
                };
                let p = all[i + 1];
                let cross = one.0 * two.1 - one.1 * two.0;
                let along = one.0 * two.0 + one.1 * two.1;
                let whole = half * half;
                if along > whole * 0.999 {
                    continue; // As good as straight.
                }
                // On the outer side of the corner.
                let side = if cross > 0.0 { -1.0 } else { 1.0 };
                let a = (p.0 - one.1 * side, p.1 + one.0 * side);
                let b = (p.0 - two.1 * side, p.1 + two.0 * side);
                match pen.join {
                    Join::Round => add(&circle(p)),
                    Join::Pointed => {
                        // 1 / sin(half the angle), squared.
                        let long = 2.0 / (1.0 + along / whole).max(1e-6);
                        if long <= pen.most * pen.most {
                            let (mx, my) = ((a.0 + b.0) / 2.0 - p.0, (a.1 + b.1) / 2.0 - p.1);
                            let tip = (p.0 + mx * long, p.1 + my * long);
                            add(&[p, a, tip, b]);
                        } else {
                            add(&[p, a, b]);
                        }
                    }
                    Join::Flat => add(&[p, a, b]),
                }
            }
        }
        out
    }
}

#[derive(Clone, Copy)]
enum Cap {
    Flat,
    Round,
    Square,
}

#[derive(Clone, Copy)]
enum Join {
    Pointed,
    Round,
    Flat,
}

#[derive(Clone)]
struct Pen {
    width: f32,
    cap: Cap,
    join: Join,
    most: f32,
    dashes: Vec<f32>,
    start: f32,
}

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
            for (name, value, _) in rules.iter().copied().chain(&own).filter(|d| d.2 == important) {
                out.extend(with_variables(value, self.sheet).map(|v| (name.clone(), v.trim().to_string())));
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
                self.cover(&path.moved(&place), look.clip_even, |x, y, by| {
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
        self.cover(path, even, |x, y, by| {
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

    /// Calls `put` with how much of each pixel is inside, if it is any.
    fn cover(&mut self, path: &Path, even: bool, mut put: impl FnMut(usize, usize, f32)) {
        self.work += path.count * 16;
        if self.work > MAX_WORK {
            return;
        }
        let (w, h) = (self.out.w, self.out.h);
        let fine = FINE as f32;
        // From the top to the bottom: start and end in fine lines, x there and how it changes.
        let mut edges: Vec<(i32, i32, f32, f32, i32)> = Vec::new();
        for (points, _) in &path.parts {
            for i in 0..points.len() {
                let (p, q) = (points[i], points[(i + 1) % points.len()]);
                if !(p.0.is_finite() && p.1.is_finite() && q.0.is_finite() && q.1.is_finite()) || p.1 == q.1 {
                    continue;
                }
                let (top, bottom, way) = if p.1 < q.1 { (p, q, 1) } else { (q, p, -1) };
                // The middle of a fine line counts.
                let line = |y: f32| ceilf((y * fine - 0.5).clamp(-1.0, h as f32 * fine + 1.0)) as i32;
                let (from, to) = (line(top.1).max(0), line(bottom.1).min((h * FINE) as i32));
                if from < to {
                    let slope = (bottom.0 - top.0) / (bottom.1 - top.1);
                    let x = top.0 + ((from as f32 + 0.5) / fine - top.1) * slope;
                    edges.push((from, to, x, slope / fine, way));
                }
            }
        }
        if edges.is_empty() {
            return;
        }
        edges.sort_unstable_by_key(|e| e.0);
        let mut row = vec![0f32; w];
        let mut next = 0;
        let mut now: Vec<(i32, i32, f32, f32, i32)> = Vec::new();
        let mut crossings: Vec<(f32, i32)> = Vec::new();
        for y in edges[0].0 as usize / FINE..h {
            if next == edges.len() && now.is_empty() || self.work > MAX_WORK {
                return;
            }
            let (mut least, mut most) = (w, 0);
            for line in (y * FINE) as i32..((y + 1) * FINE) as i32 {
                while next < edges.len() && edges[next].0 <= line {
                    now.push(edges[next]);
                    next += 1;
                }
                now.retain(|e| e.1 > line);
                crossings.clear();
                crossings.extend(now.iter_mut().map(|e| {
                    let x = e.2;
                    e.2 += e.3;
                    (x.clamp(0.0, w as f32), e.4)
                }));
                self.work += crossings.len() * 4;
                crossings.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
                let mut sum = 0;
                for pair in crossings.windows(2) {
                    sum += pair[0].1;
                    let inside = if even { sum & 1 != 0 } else { sum != 0 };
                    let (a, b) = (pair[0].0, pair[1].0);
                    if !inside || a >= b {
                        continue;
                    }
                    let (first, last) = (a as usize, (b as usize).min(w - 1));
                    (least, most) = (least.min(first), most.max(last + 1));
                    if first == last {
                        row[first] += b - a;
                    } else {
                        row[first] += (first + 1) as f32 - a;
                        row[first + 1..last].iter_mut().for_each(|c| *c += 1.0);
                        row[last] += b - last as f32;
                    }
                }
            }
            if least < most {
                self.work += most - least;
                for (x, c) in row[least..most].iter_mut().enumerate() {
                    if *c > 0.001 {
                        put(least + x, y, (*c / fine).min(1.0));
                    }
                    *c = 0.0;
                }
            }
        }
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
        // All colours in between once, instead of for each pixel.
        let table: Vec<u32> = (0..256).map(|i| {
            let at = i as f32 / 255.0;
            let after = stops.iter().position(|s| s.0 > at).unwrap_or(stops.len());
            match (after.checked_sub(1).map(|i| stops[i]), stops.get(after)) {
                (Some(a), Some(b)) => between(a.1, b.1, (at - a.0) / (b.0 - a.0).max(1e-6)),
                (Some(a), None) => a.1,
                (None, b) => b.map_or(0, |b| b.1),
            }
        }).collect();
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

enum Ink {
    Color(u32),
    Gradient(Box<Gradient>),
}

struct Gradient {
    back: Matrix,
    shape: Shape,
    table: Vec<u32>,
    spread: Spread,
}

enum Shape {
    Line(Point, Point),
    /// Middle, radius, and where the first colour is.
    Round(Point, f32, Point),
}

#[derive(Clone, Copy)]
enum Spread {
    Stay,
    Repeat,
    Reflect,
}

impl Ink {
    fn at(&self, x: f32, y: f32) -> u32 {
        let g = match self {
            Ink::Color(c) => return *c,
            Ink::Gradient(g) => g,
        };
        let (x, y) = g.back.at((x, y));
        let t = match g.shape {
            Shape::Line(a, b) => {
                let (dx, dy) = (b.0 - a.0, b.1 - a.1);
                let long = dx * dx + dy * dy;
                if long < 1e-12 { 1.0 } else { ((x - a.0) * dx + (y - a.1) * dy) / long }
            }
            Shape::Round(c, r, f) => {
                // Where the ray from the focus through the point meets the circle.
                let (dx, dy) = (x - f.0, y - f.1);
                let (fx, fy) = (f.0 - c.0, f.1 - c.1);
                let (a, b, k) = (dx * dx + dy * dy, fx * dx + fy * dy, fx * fx + fy * fy - r * r);
                if a < 1e-12 { 0.0 } else { a / (sqrtf((b * b - a * k).max(0.0)) - b).max(1e-9) }
            }
        };
        let t = match g.spread {
            Spread::Stay => t,
            Spread::Repeat => t - floorf(t),
            Spread::Reflect => {
                let two = t - floorf(t / 2.0) * 2.0;
                if two > 1.0 { 2.0 - two } else { two }
            }
        };
        g.table[(t.clamp(0.0, 1.0) * 255.0 + 0.5) as usize]
    }
}

fn between(a: u32, b: u32, t: f32) -> u32 {
    let (a, b) = (a.to_be_bytes(), b.to_be_bytes());
    let mut out = [0; 4];
    for i in 0..4 {
        out[i] = (a[i] as f32 + (b[i] as f32 - a[i] as f32) * t + 0.5) as u8;
    }
    u32::from_be_bytes(out)
}

/// Puts a color with `alpha` over what is there.
fn over(below: u32, color: u32, alpha: f32) -> u32 {
    let under = (below >> 24) as f32 / 255.0 * (1.0 - alpha);
    let all = alpha + under;
    if all < 0.002 {
        return below;
    }
    let mix = |shift: u32| (((color >> shift & 255) as f32 * alpha + (below >> shift & 255) as f32 * under) / all + 0.5) as u32;
    ((all * 255.0 + 0.5) as u32).min(255) << 24 | mix(16).min(255) << 16 | mix(8).min(255) << 8 | mix(0).min(255)
}
