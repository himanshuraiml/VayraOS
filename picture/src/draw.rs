//! Shapes made of lines, and how much of each pixel they cover.

use alloc::boxed::Box;
use alloc::rc::Rc;
use alloc::vec;
use alloc::vec::Vec;
use core::f32::consts::PI;

use libm::{acosf, atan2f, ceilf, cosf, fabsf, floorf, sinf, sqrtf, tanf};

use crate::Picture;

/// Lines in each row of pixels that are looked at, for drawings.
pub const FINE: usize = 5;
pub const MAX_POINTS: usize = 400_000;
/// Bounds the work for one drawing: about one for each pixel or edge touched.
pub const MAX_WORK: usize = 400_000_000;

pub type Point = (f32, f32);

/// `x' = a x + c y + e`, `y' = b x + d y + f`.
#[derive(Clone, Copy, Debug)]
pub struct Matrix(pub [f32; 6]);

impl Matrix {
    pub const SAME: Self = Self([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);

    pub fn at(&self, (x, y): Point) -> Point {
        let m = &self.0;
        (m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5])
    }

    /// First `inner`, then this one.
    pub fn with(&self, inner: Self) -> Self {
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

    pub fn area(&self) -> f32 {
        self.0[0] * self.0[3] - self.0[1] * self.0[2]
    }

    pub fn scale(&self) -> f32 {
        sqrtf(fabsf(self.area()))
    }

    pub fn back(&self) -> Option<Self> {
        let (m, d) = (&self.0, self.area());
        if !d.is_finite() || fabsf(d) < 1e-12 {
            return None;
        }
        let (a, b, c, e) = (m[3] / d, -m[1] / d, -m[2] / d, m[0] / d);
        Some(Self([a, b, c, e, -(a * m[4] + c * m[5]), -(b * m[4] + e * m[5])]))
    }

    pub fn parse(text: &str) -> Self {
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
pub struct Numbers<'a>(&'a [u8]);

impl Numbers<'_> {
    pub fn skip(&mut self) {
        let skip = self.0.iter().take_while(|b| b.is_ascii_whitespace() || **b == b',').count();
        self.0 = &self.0[skip..];
    }

    pub fn next(&mut self) -> Option<f32> {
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
    pub fn flag(&mut self) -> Option<bool> {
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

pub fn numbers(text: &str) -> Vec<f32> {
    let mut all = Numbers(text.as_bytes());
    core::iter::from_fn(|| all.next()).take(MAX_POINTS).collect()
}

/// A length; `whole` is what percents are of.
pub fn length(text: &str, whole: f32) -> Option<f32> {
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
pub struct Path {
    pub parts: Vec<(Vec<Point>, bool)>,
    pub count: usize,
}

impl Path {
    pub fn start(&mut self, p: Point) {
        if self.count >= MAX_POINTS {
            return;
        }
        self.count += 1;
        self.parts.push((vec![p], false));
    }

    pub fn line(&mut self, p: Point) {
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

    /// With another one, if there is room for it.
    pub fn append(&mut self, other: Self) {
        let added: usize = other.parts.iter().map(|p| p.0.len()).sum();
        if self.count + added <= MAX_POINTS {
            self.count += added;
            self.parts.extend(other.parts);
        }
    }

    pub fn last(&self) -> Point {
        self.parts.last().map_or((0.0, 0.0), |p| if p.1 { p.0[0] } else { p.0[p.0.len() - 1] })
    }

    pub fn close(&mut self) {
        if let Some(part) = self.parts.last_mut() {
            part.1 = true;
        }
    }

    /// `scale`: pixels for a length of one.
    pub fn curve(&mut self, a: Point, b: Point, end: Point, scale: f32) {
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

    pub fn simple_curve(&mut self, c: Point, end: Point, scale: f32) {
        let from = self.last();
        let near = |p: Point| (p.0 + (c.0 - p.0) * 2.0 / 3.0, p.1 + (c.1 - p.1) * 2.0 / 3.0);
        self.curve(near(from), near(end), end, scale);
    }

    /// Around `(x, y)`, from one angle on.
    pub fn round(&mut self, (x, y): Point, (rx, ry): Point, turn: f32, from: f32, by: f32, scale: f32) {
        let steps = ceilf(sqrtf(rx.max(ry) * scale) * 1.5 * fabsf(by)).clamp(4.0, 200.0) as usize;
        let (s, c) = (sinf(turn), cosf(turn));
        for i in 1..=steps {
            let at = from + by * i as f32 / steps as f32;
            let (px, py) = (rx * cosf(at), ry * sinf(at));
            self.line((x + px * c - py * s, y + px * s + py * c));
        }
    }

    pub fn arc(&mut self, (rx, ry): Point, turn: f32, large: bool, sweep: bool, end: Point, scale: f32) {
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

    pub fn parse(text: &str, scale: f32) -> Self {
        let mut path = Self::default();
        path.read(text, scale);
        path
    }

    /// Ends at the first mistake; what came before it is drawn.
    pub fn read(&mut self, text: &str, scale: f32) -> Option<()> {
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

    pub fn ellipse(x: f32, y: f32, rx: f32, ry: f32, scale: f32) -> Self {
        let mut path = Self::default();
        if rx > 0.0 && ry > 0.0 {
            path.start((x + rx, y));
            path.round((x, y), (rx, ry), 0.0, 0.0, 2.0 * PI, scale);
            path.close();
        }
        path
    }

    pub fn rect([x, y, w, h]: [f32; 4], rx: f32, ry: f32, scale: f32) -> Self {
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

    pub fn moved(mut self, m: &Matrix) -> Self {
        self.parts.iter_mut().flat_map(|p| &mut p.0).for_each(|p| *p = m.at(*p));
        self
    }

    /// Left, top, right and bottom.
    pub fn bounds(&self) -> [f32; 4] {
        let mut b = [f32::MAX, f32::MAX, f32::MIN, f32::MIN];
        for p in self.parts.iter().flat_map(|p| &p.0) {
            b = [b[0].min(p.0), b[1].min(p.1), b[2].max(p.0), b[3].max(p.1)];
        }
        b
    }

    /// Cut into dashes.
    pub fn dashed(&self, dashes: &[f32], start: f32) -> Self {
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
    pub fn stroked(&self, pen: &Pen, scale: f32) -> Self {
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
pub enum Cap {
    Flat,
    Round,
    Square,
}

#[derive(Clone, Copy)]
pub enum Join {
    Pointed,
    Round,
    Flat,
}

#[derive(Clone)]
pub struct Pen {
    pub width: f32,
    pub cap: Cap,
    pub join: Join,
    pub most: f32,
    pub dashes: Vec<f32>,
    pub start: f32,
}

pub enum Ink {
    Color(u32),
    Gradient(Box<Gradient>),
    Picture(Box<Sampler>),
}

/// Pixels of another picture.
pub struct Sampler {
    /// From here to there.
    pub back: Matrix,
    pub from: Rc<Picture>,
    /// Left, top, right and bottom of the part that is used.
    pub part: [f32; 4],
    /// To the right and down; else there is nothing outside.
    pub again: (bool, bool),
    /// For each pixel here so many from there, in each direction; 0 is the nearest one.
    pub fine: usize,
}

impl Sampler {
    fn pixel(&self, x: f32, y: f32) -> u32 {
        let [l, t, r, b] = self.part;
        let place = |v: f32, from: f32, to: f32, again: bool| {
            let long = (to - from).max(1.0);
            let v = if again { v - floorf((v - from) / long) * long } else { v };
            v.clamp(from, (to - 0.01).max(from)) as usize
        };
        let (x, y) = (place(x, l, r, self.again.0), place(y, t, b, self.again.1));
        self.from.pixels.get(y * self.from.w + x.min(self.from.w.wrapping_sub(1))).copied().unwrap_or(0)
    }

    fn at(&self, x: f32, y: f32) -> u32 {
        let [l, t, r, b] = self.part;
        let (u, v) = self.back.at((x, y));
        if !(self.again.0 || u >= l - 0.5 && u <= r + 0.5) || !(self.again.1 || v >= t - 0.5 && v <= b + 0.5) {
            return 0;
        }
        if self.fine == 0 {
            return self.pixel(u, v);
        }
        // Colours count by how much is seen of them.
        let mut sum = [0f32; 4];
        let mut add = |c: u32, by: f32| {
            let [a, r, g, b] = c.to_be_bytes().map(|c| c as f32);
            sum[0] += a * by;
            [r, g, b].iter().enumerate().for_each(|(i, c)| sum[i + 1] += c * a * by);
        };
        let mut mix = |u: f32, v: f32, by: f32| {
            let (u, v) = (u - 0.5, v - 0.5);
            let (u0, v0) = (floorf(u), floorf(v));
            let (du, dv) = (u - u0, v - v0);
            for (x, y, part) in [(0.5, 0.5, (1.0 - du) * (1.0 - dv)), (1.5, 0.5, du * (1.0 - dv)), (0.5, 1.5, (1.0 - du) * dv), (1.5, 1.5, du * dv)] {
                if part > 0.0 {
                    add(self.pixel(u0 + x, v0 + y), part * by);
                }
            }
        };
        let n = self.fine;
        for i in 0..n * n {
            let of = |i: usize| (i as f32 + 0.5) / n as f32 - 0.5;
            let (u, v) = if n == 1 { (u, v) } else { self.back.at((x + of(i % n), y + of(i / n))) };
            mix(u, v, 1.0 / (n * n) as f32);
        }
        if sum[0] < 0.5 {
            return 0;
        }
        let part = |c: f32| (c / sum[0] + 0.5) as u32;
        ((sum[0] + 0.5) as u32) << 24 | part(sum[1]) << 16 | part(sum[2]) << 8 | part(sum[3])
    }
}

pub struct Gradient {
    pub back: Matrix,
    pub shape: Shape,
    pub table: Vec<u32>,
    pub spread: Spread,
}

#[derive(Clone, Copy)]
pub enum Shape {
    Line(Point, Point),
    /// Middle, radius, and where the first colour is.
    Round(Point, f32, Point),
    /// From one circle to another.
    Circles(Point, f32, Point, f32),
    /// Around a point, from this angle on.
    Turn(Point, f32),
}

#[derive(Clone, Copy)]
pub enum Spread {
    Stay,
    Repeat,
    Reflect,
}

impl Ink {
    pub fn at(&self, x: f32, y: f32) -> u32 {
        let g = match self {
            Ink::Color(c) => return *c,
            Ink::Picture(p) => return p.at(x, y),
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
            Shape::Circles(p, r, q, s) => {
                // The last circle between the two that goes through the point.
                let ((cx, cy), (px, py), dr) = ((q.0 - p.0, q.1 - p.1), (x - p.0, y - p.1), s - r);
                let (a, b, c) = (cx * cx + cy * cy - dr * dr, px * cx + py * cy + r * dr, px * px + py * py - r * r);
                let fits = |t: &f32| t.is_finite() && r + t * dr >= 0.0;
                let found = if fabsf(a) < 1e-4 {
                    Some(c / (2.0 * b)).filter(fits)
                } else {
                    let root = Some(b * b - a * c).filter(|d| *d >= 0.0).map(sqrtf);
                    root.and_then(|d| Some(((b + d) / a).max((b - d) / a)).filter(fits).or(Some(((b + d) / a).min((b - d) / a)).filter(fits)))
                };
                match found {
                    Some(t) => t,
                    None => return 0,
                }
            }
            Shape::Turn(p, from) => {
                let turn = (atan2f(y - p.1, x - p.0) - from) / (2.0 * PI);
                turn - floorf(turn)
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

/// All colours in between once, instead of for each pixel.
pub fn table(stops: &[(f32, u32)]) -> Vec<u32> {
    (0..256).map(|i| {
        let at = i as f32 / 255.0;
        let after = stops.iter().position(|s| s.0 > at).unwrap_or(stops.len());
        match (after.checked_sub(1).map(|i| stops[i]), stops.get(after)) {
            (Some(a), Some(b)) => between(a.1, b.1, (at - a.0) / (b.0 - a.0).max(1e-6)),
            (Some(a), None) => a.1,
            (None, b) => b.map_or(0, |b| b.1),
        }
    }).collect()
}

pub fn between(a: u32, b: u32, t: f32) -> u32 {
    let (a, b) = (a.to_be_bytes(), b.to_be_bytes());
    let mut out = [0; 4];
    for i in 0..4 {
        out[i] = (a[i] as f32 + (b[i] as f32 - a[i] as f32) * t + 0.5) as u8;
    }
    u32::from_be_bytes(out)
}

/// Puts a color with `alpha` over what is there.
pub fn over(below: u32, color: u32, alpha: f32) -> u32 {
    let under = (below >> 24) as f32 / 255.0 * (1.0 - alpha);
    let all = alpha + under;
    if all < 0.002 {
        return below;
    }
    let mix = |shift: u32| (((color >> shift & 255) as f32 * alpha + (below >> shift & 255) as f32 * under) / all + 0.5) as u32;
    ((all * 255.0 + 0.5) as u32).min(255) << 24 | mix(16).min(255) << 16 | mix(8).min(255) << 8 | mix(0).min(255)
}
/// Calls `put` with how much of each pixel is inside, if it is any.
pub fn cover(path: &Path, even: bool, lines: usize, (w, h): (usize, usize), work: &mut usize, mut put: impl FnMut(usize, usize, f32)) {
    *work += path.count * 16;
    if *work > MAX_WORK {
        return;
    }
    let fine = lines as f32;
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
            let (from, to) = (line(top.1).max(0), line(bottom.1).min((h * lines) as i32));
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
    for y in edges[0].0 as usize / lines..h {
        if next == edges.len() && now.is_empty() || *work > MAX_WORK {
            return;
        }
        let (mut least, mut most) = (w, 0);
        for line in (y * lines) as i32..((y + 1) * lines) as i32 {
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
            *work += crossings.len() * 4;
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
            *work += most - least;
            for (x, c) in row[least..most].iter_mut().enumerate() {
                if *c > 0.001 {
                    put(least + x, y, (*c / fine).min(1.0));
                }
                *c = 0.0;
            }
        }
    }
}
