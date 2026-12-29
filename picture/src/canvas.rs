//! Pictures that the scripts of a page draw (`<canvas>`). What is to be done comes as a text
//! with a zero character between all parts: short names and numbers.

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::f32::consts::PI;
use core::mem::take;

use libm::{atan2f, ceilf, cosf, fabsf, floorf, sinf, sqrtf};
use vayra_web::style::color;

use crate::draw::{cover, over, table, Cap, Gradient, Ink, Join, Matrix, Path, Pen, Point, Sampler, Shape, Spread, FINE, MAX_WORK};
use crate::Picture;

/// Pixels of one picture, and of all together.
const MAX_PIXELS: usize = 16_000_000;
const MAX_ALL: usize = 48_000_000;
const MAX_BOARDS: usize = 2000;
const MAX_SAVED: usize = 1000;
const MAX_ASIDE: usize = 10;
/// Gradients and patterns; after that the oldest ones are forgotten.
const MAX_SOURCES: usize = 10_000;
const MAX_STOPS: usize = 100;
/// Lines in each row of pixels that are looked at, for letters.
const FINE_TEXT: usize = 12;

/// A part of a letter; places are in parts of the size, down is positive.
#[derive(Clone, Copy, Debug)]
pub enum Piece {
    Start(f32, f32),
    Line(f32, f32),
    Simple(f32, f32, f32, f32),
    Curve(f32, f32, f32, f32, f32, f32),
}

pub trait Letters {
    /// Gives the pieces of a text and returns its width, for size 1.
    fn text(&mut self, text: &str, font: &Font, put: &mut dyn FnMut(Piece)) -> f32;
}

#[derive(Clone, Debug, PartialEq)]
pub struct Font {
    pub size: f32,
    pub bold: bool,
    pub italic: bool,
    pub mono: bool,
}

impl Font {
    /// Reads what is written as in style sheets, such as `bold 12px Arial, sans-serif`.
    pub fn parse(text: &str) -> Option<Self> {
        let mut font = Self { size: 10.0, bold: false, italic: false, mono: false };
        let mut rest = text.trim();
        loop {
            let (word, after) = rest.split_once(|c: char| c.is_ascii_whitespace())?;
            rest = after.trim_start();
            let word = word.to_ascii_lowercase();
            let size = word.split('/').next().unwrap_or("");
            let digits = size.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(size.len());
            let (number, unit) = size.split_at(digits);
            let px = match unit {
                "px" => 1.0,
                "pt" => 4.0 / 3.0,
                "em" | "rem" => 16.0,
                "%" => 0.16,
                _ => 0.0,
            };
            if let (Ok(n), true) = (number.parse::<f32>(), px > 0.0) {
                font.size = (n * px).min(5000.0);
                break;
            }
            match word.as_str() {
                "bold" | "bolder" => font.bold = true,
                "italic" | "oblique" => font.italic = true,
                "normal" | "small-caps" | "lighter" => {}
                w if w.ends_with("condensed") || w.ends_with("expanded") => {}
                w => font.bold = w.parse::<f32>().ok()? >= 600.0,
            }
        }
        let family = rest.to_ascii_lowercase();
        font.mono = ["mono", "courier", "consolas", "menlo"].iter().any(|m| family.contains(m));
        (!family.is_empty()).then_some(font)
    }
}

/// With what is painted.
#[derive(Clone)]
enum Source {
    Color(u32),
    Gradient(Rc<(Shape, Vec<u32>)>),
    Pattern(Rc<Picture>, (bool, bool), Matrix),
}

/// How something is put over what is there.
#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Over,
    In,
    Out,
    Atop,
    UnderOver,
    UnderIn,
    UnderOut,
    UnderAtop,
    Xor,
    Copy,
    Lighter,
    /// Only the colours are mixed in another way.
    Mix(Mix),
}

#[derive(Clone, Copy, PartialEq)]
enum Mix {
    Multiply,
    Screen,
    Overlay,
    Darken,
    Lighten,
    Dodge,
    Burn,
    Hard,
    Soft,
    Difference,
    Exclusion,
}

impl Mode {
    fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "source-over" => Self::Over,
            "source-in" => Self::In,
            "source-out" => Self::Out,
            "source-atop" => Self::Atop,
            "destination-over" => Self::UnderOver,
            "destination-in" => Self::UnderIn,
            "destination-out" => Self::UnderOut,
            "destination-atop" => Self::UnderAtop,
            "xor" => Self::Xor,
            "copy" => Self::Copy,
            "lighter" => Self::Lighter,
            "multiply" => Self::Mix(Mix::Multiply),
            "screen" => Self::Mix(Mix::Screen),
            "overlay" => Self::Mix(Mix::Overlay),
            "darken" => Self::Mix(Mix::Darken),
            "lighten" => Self::Mix(Mix::Lighten),
            "color-dodge" => Self::Mix(Mix::Dodge),
            "color-burn" => Self::Mix(Mix::Burn),
            "hard-light" => Self::Mix(Mix::Hard),
            "soft-light" => Self::Mix(Mix::Soft),
            "difference" => Self::Mix(Mix::Difference),
            "exclusion" => Self::Mix(Mix::Exclusion),
            _ => return None,
        })
    }

    /// Whether it changes what is there also where nothing is painted.
    fn is_everywhere(self) -> bool {
        matches!(self, Self::In | Self::Out | Self::UnderIn | Self::UnderAtop | Self::Copy)
    }

    fn put(self, below: u32, color: u32, alpha: f32) -> u32 {
        if self == Self::Over {
            return if alpha > 0.998 { color | 0xFF00_0000 } else { over(below, color, alpha) };
        }
        let under = (below >> 24) as f32 / 255.0;
        let (a, b) = match self {
            Self::Over | Self::Mix(_) => (1.0, 1.0 - alpha),
            Self::In => (under, 0.0),
            Self::Out => (1.0 - under, 0.0),
            Self::Atop => (under, 1.0 - alpha),
            Self::UnderOver => (1.0 - under, 1.0),
            Self::UnderIn => (0.0, alpha),
            Self::UnderOut => (0.0, 1.0 - alpha),
            Self::UnderAtop => (1.0 - under, alpha),
            Self::Xor => (1.0 - under, 1.0 - alpha),
            Self::Copy => (1.0, 0.0),
            Self::Lighter => (1.0, 1.0),
        };
        let all = (alpha * a + under * b).min(1.0);
        if all < 0.002 {
            return 0;
        }
        let part = |shift: u32| {
            let (s, d) = ((color >> shift & 255) as f32 / 255.0, (below >> shift & 255) as f32 / 255.0);
            let s = if let Self::Mix(mix) = self { (1.0 - under) * s + under * mix.mix(d, s) } else { s };
            let c = (s * alpha * a + d * under * b) / all;
            ((c.clamp(0.0, 1.0) * 255.0 + 0.5) as u32) << shift
        };
        ((all * 255.0 + 0.5) as u32) << 24 | part(16) | part(8) | part(0)
    }
}

impl Mix {
    /// `b` is what is there.
    fn mix(self, b: f32, s: f32) -> f32 {
        let hard = |b: f32, s: f32| if s <= 0.5 { b * 2.0 * s } else { b + (2.0 * s - 1.0) - b * (2.0 * s - 1.0) };
        match self {
            Self::Multiply => b * s,
            Self::Screen => b + s - b * s,
            Self::Overlay => hard(s, b),
            Self::Darken => b.min(s),
            Self::Lighten => b.max(s),
            Self::Dodge => if b <= 0.0 { 0.0 } else if s >= 1.0 { 1.0 } else { (b / (1.0 - s)).min(1.0) },
            Self::Burn => if b >= 1.0 { 1.0 } else if s <= 0.0 { 0.0 } else { 1.0 - ((1.0 - b) / s).min(1.0) },
            Self::Hard => hard(b, s),
            Self::Soft if s <= 0.5 => b - (1.0 - 2.0 * s) * b * (1.0 - b),
            Self::Soft => {
                let d = if b <= 0.25 { ((16.0 * b - 12.0) * b + 4.0) * b } else { sqrtf(b) };
                b + (2.0 * s - 1.0) * (d - b)
            }
            Self::Difference => fabsf(b - s),
            Self::Exclusion => b + s - 2.0 * b * s,
        }
    }
}

#[derive(Clone)]
struct State {
    place: Matrix,
    fill: Source,
    stroke: Source,
    alpha: f32,
    mode: Mode,
    pen: Pen,
    font: Font,
    /// 0 for the start, 1 the middle, 2 the end; and where the line is, in parts of the size.
    align: f32,
    line: f32,
    /// How much may be painted of each pixel.
    clip: Option<Rc<Vec<u8>>>,
    smooth: bool,
    shadow: u32,
    /// How far it is spread and moved.
    blur: f32,
    away: Point,
}

impl State {
    fn new() -> Self {
        Self {
            place: Matrix::SAME,
            fill: Source::Color(0xFF00_0000),
            stroke: Source::Color(0xFF00_0000),
            alpha: 1.0,
            mode: Mode::Over,
            pen: Pen { width: 1.0, cap: Cap::Flat, join: Join::Pointed, most: 10.0, dashes: Vec::new(), start: 0.0 },
            font: Font { size: 10.0, bold: false, italic: false, mono: false },
            align: 0.0,
            line: 0.0,
            clip: None,
            smooth: true,
            shadow: 0,
            blur: 0.0,
            away: (0.0, 0.0),
        }
    }
}

struct Board {
    /// Shared while it is painted somewhere else.
    out: Rc<Picture>,
    now: State,
    saved: Vec<State>,
    /// In pixels.
    path: Path,
    aside: Vec<Path>,
    /// Rows that have changed since they were last asked for.
    changed: (usize, usize),
}

impl Board {
    fn new(w: usize, h: usize) -> Self {
        Self { out: Rc::new(Picture { pixels: vec![0; w * h], w, h }), now: State::new(), saved: Vec::new(), path: Path::default(), aside: Vec::new(), changed: (0, h) }
    }

    fn ink(&self, source: &Source) -> Option<Ink> {
        let back = |m: &Matrix| self.now.place.with(*m).back();
        Some(match source {
            Source::Color(c) => Ink::Color(*c),
            Source::Gradient(g) => Ink::Gradient(Box::new(Gradient { back: back(&Matrix::SAME)?, shape: g.0, table: g.1.clone(), spread: Spread::Stay })),
            Source::Pattern(p, again, m) => {
                let part = [0.0, 0.0, p.w as f32, p.h as f32];
                Ink::Picture(Box::new(Sampler { back: back(m)?, from: p.clone(), part, again: *again, fine: self.now.smooth as usize }))
            }
        })
    }

    /// `path` is in pixels.
    fn paint(&mut self, path: &Path, even: bool, lines: usize, ink: &Ink) {
        let now = &self.now;
        let (w, h) = (self.out.w, self.out.h);
        let mut work = 0;
        if now.shadow >> 24 != 0 && (now.blur > 0.0 || now.away != (0.0, 0.0)) {
            let (away, color, alpha) = (now.away, now.shadow, now.alpha);
            // Only so much more around it as can be seen.
            let far = ceilf(now.blur.min(300.0)) as usize + 1;
            let (bw, bh) = (w + 2 * far, h + 2 * far);
            let mut mask = vec![0f32; bw * bh];
            let moved = path.clone().moved(&Matrix([1.0, 0.0, 0.0, 1.0, away.0 + far as f32, away.1 + far as f32]));
            let (mut top, mut bottom) = (bh, 0);
            cover(&moved, even, lines, (bw, bh), &mut work, |x, y, by| {
                let seen = (ink.at(x as f32 + 0.5 - far as f32 - away.0, y as f32 + 0.5 - far as f32 - away.1) >> 24) as f32 / 255.0;
                mask[y * bw + x] = by * seen;
                (top, bottom) = (top.min(y), bottom.max(y + 1));
            });
            if top < bottom {
                let (top, bottom) = (top.saturating_sub(far), (bottom + far).min(bh));
                blur(&mut mask[top * bw..bottom * bw], bw, now.blur / 2.0);
                self.put(&mut |put| {
                    for y in top.max(far)..bottom.min(h + far) {
                        (0..w).for_each(|x| put(x, y - far, mask[y * bw + x + far]));
                    }
                }, &Ink::Color(color), alpha);
            }
        }
        let alpha = self.now.alpha;
        self.put(&mut |put| cover(path, even, lines, (w, h), &mut work, put), ink, alpha);
    }

    /// `each` calls its function with pixels and how much of them is painted.
    fn put(&mut self, each: &mut dyn FnMut(&mut dyn FnMut(usize, usize, f32)), ink: &Ink, alpha: f32) {
        let (w, h) = (self.out.w, self.out.h);
        let (mode, clip) = (self.now.mode, self.now.clip.clone());
        let pixels = &mut Rc::make_mut(&mut self.out).pixels;
        let (mut top, mut bottom) = (h, 0);
        let shown = |x: usize, y: usize| {
            let color = ink.at(x as f32 + 0.5, y as f32 + 0.5);
            (color, (color >> 24) as f32 / 255.0 * alpha)
        };
        if mode.is_everywhere() {
            let mut mask = vec![0f32; w * h];
            each(&mut |x, y, by| mask[y * w + x] = by);
            for (i, below) in pixels.iter_mut().enumerate() {
                let seen = clip.as_ref().map_or(255, |c| c[i]);
                if seen == 0 {
                    continue;
                }
                let (color, a) = if mask[i] > 0.0 { shown(i % w, i / w) } else { (0, 0.0) };
                let new = mode.put(*below, color, a * mask[i]);
                *below = if seen == 255 { new } else { blend(*below, new, seen as f32 / 255.0) };
            }
            (top, bottom) = (0, h);
        } else {
            each(&mut |x, y, by| {
                let i = y * w + x;
                let seen = clip.as_ref().map_or(255, |c| c[i]);
                if seen > 0 {
                    let (color, a) = shown(x, y);
                    pixels[i] = mode.put(pixels[i], color, a * by * (seen as f32 / 255.0));
                    (top, bottom) = (top.min(y), bottom.max(y + 1));
                }
            });
        }
        self.touch(top, bottom);
    }

    fn touch(&mut self, top: usize, bottom: usize) {
        if top < bottom {
            let c = self.changed;
            self.changed = if c.0 < c.1 { (c.0.min(top), c.1.max(bottom)) } else { (top, bottom) };
        }
    }

    fn fill(&mut self, path: &Path, even: bool, lines: usize) {
        if let Some(ink) = self.ink(&self.now.fill) {
            self.paint(path, even, lines, &ink);
        }
    }

    /// The area that the pen covers. `path` is in pixels, but the pen is not.
    fn drawn(&self, path: &Path) -> Option<Path> {
        let (place, pen) = (self.now.place, &self.now.pen);
        let own = path.clone().moved(&place.back()?);
        let own = if pen.dashes.is_empty() { own } else { own.dashed(&pen.dashes, pen.start) };
        if own.count * 64 > MAX_WORK {
            return None;
        }
        let mut out = own.stroked(pen, place.scale()).moved(&place);
        if place.area() < 0.0 {
            out.parts.iter_mut().for_each(|p| p.0.reverse());
        }
        Some(out)
    }

    fn stroke(&mut self, path: &Path, lines: usize) {
        if let (Some(path), Some(ink)) = (self.drawn(path), self.ink(&self.now.stroke)) {
            self.paint(&path, false, lines, &ink);
        }
    }

    fn rect(&self, [x, y, w, h]: [f32; 4]) -> Path {
        let mut path = Path::default();
        path.start((x, y));
        [(x + w, y), (x + w, y + h), (x, y + h)].into_iter().for_each(|p| path.line(p));
        path.close();
        path.moved(&self.now.place)
    }

    /// Adds points that are not in pixels yet; a line leads to the first one.
    fn go(&mut self, points: &Path) {
        for p in points.parts.iter().flat_map(|p| &p.0) {
            self.path.line(self.now.place.at(*p));
        }
    }

    fn round(&mut self, middle: Point, (rx, ry): Point, turn: f32, from: f32, to: f32, back: bool) {
        let whole = 2.0 * PI;
        let by = if back { from - to } else { to - from };
        let by = if by >= whole { whole } else { by - floorf(by / whole) * whole };
        let mut path = Path::default();
        let (c, s) = (rx.max(0.0) * cosf(from), ry.max(0.0) * sinf(from));
        path.start((middle.0 + c * cosf(turn) - s * sinf(turn), middle.1 + c * sinf(turn) + s * cosf(turn)));
        if by > 0.0 {
            path.round(middle, (rx.max(0.0), ry.max(0.0)), turn, from, if back { -by } else { by }, self.now.place.scale().min(1e6));
        }
        self.go(&path);
    }

    /// Towards one point and then another, with a round corner.
    fn corner(&mut self, a: Point, b: Point, r: f32) {
        let start = self.now.place.back().filter(|_| !self.path.parts.is_empty()).map(|m| m.at(self.path.last())).unwrap_or(a);
        let way = |to: Point| {
            let (x, y) = (to.0 - a.0, to.1 - a.1);
            let far = sqrtf(x * x + y * y);
            (x / far, y / far)
        };
        let (one, two) = (way(start), way(b));
        let (cross, along) = (one.0 * two.1 - one.1 * two.0, one.0 * two.0 + one.1 * two.1);
        if !(fabsf(cross) > 1e-5) || r <= 0.0 {
            return self.path.line(self.now.place.at(a));
        }
        // From the corner to where the circle begins.
        let far = r * (1.0 + along) / fabsf(cross);
        let from = (a.0 + one.0 * far, a.1 + one.1 * far);
        let side = if cross > 0.0 { 1.0 } else { -1.0 };
        let middle = (from.0 - one.1 * r * side, from.1 + one.0 * r * side);
        let end = (a.0 + two.0 * far, a.1 + two.1 * far);
        let angle = |p: Point| atan2f(p.1 - middle.1, p.0 - middle.0);
        self.round(middle, (r, r), 0.0, angle(from), angle(end), cross > 0.0);
    }

    fn text(&mut self, text: &str, (x, y): Point, most: f32, letters: &mut dyn Letters, stroke: bool) {
        let font = self.now.font.clone();
        let mut pieces = Vec::new();
        let width = letters.text(text, &font, &mut |p| pieces.push(p)) * font.size;
        let squeeze = if width > most && width > 0.0 { most.max(0.0) / width } else { 1.0 };
        let left = x - width * squeeze * self.now.align / 2.0;
        let place = self.now.place.with(Matrix([font.size * squeeze, 0.0, 0.0, font.size, left, y + self.now.line * font.size]));
        let mut path = Path::default();
        for piece in pieces {
            match piece {
                Piece::Start(x, y) => {
                    path.close();
                    path.start(place.at((x, y)));
                }
                Piece::Line(x, y) => path.line(place.at((x, y))),
                Piece::Simple(cx, cy, x, y) => path.simple_curve(place.at((cx, cy)), place.at((x, y)), 1.0),
                Piece::Curve(ax, ay, bx, by, x, y) => path.curve(place.at((ax, ay)), place.at((bx, by)), place.at((x, y)), 1.0),
            }
        }
        path.close();
        if stroke {
            self.stroke(&path, FINE_TEXT);
        } else {
            self.fill(&path, false, FINE_TEXT);
        }
    }

    fn picture(&mut self, from: Rc<Picture>, [sx, sy, sw, sh]: [f32; 4], to: [f32; 4]) {
        // Only what there is of it.
        let part = [sx.min(sx + sw).max(0.0), sy.min(sy + sh).max(0.0), sx.max(sx + sw).min(from.w as f32), sy.max(sy + sh).min(from.h as f32)];
        if sw == 0.0 || sh == 0.0 || part[0] >= part[2] || part[1] >= part[3] {
            return;
        }
        let (kx, ky) = (to[2] / sw, to[3] / sh);
        let own = Matrix([kx, 0.0, 0.0, ky, to[0] - sx * kx, to[1] - sy * ky]);
        let Some(back) = self.now.place.with(own).back() else { return };
        let is_plain = back.0[..4] == [1.0, 0.0, 0.0, 1.0] && back.0[4] == floorf(back.0[4]) && back.0[5] == floorf(back.0[5]);
        let smaller = ceilf(back.scale() - 0.05).clamp(1.0, 4.0) as usize;
        let fine = if self.now.smooth && !is_plain { smaller } else { 0 };
        let path = self.rect([part[0] * kx + own.0[4], part[1] * ky + own.0[5], (part[2] - part[0]) * kx, (part[3] - part[1]) * ky]);
        self.paint(&path, false, FINE, &Ink::Picture(Box::new(Sampler { back, from, part, again: (false, false), fine })));
    }

    fn clear(&mut self, rect: [f32; 4]) {
        let path = self.rect(rect);
        let (w, h) = (self.out.w, self.out.h);
        let clip = self.now.clip.clone();
        let pixels = &mut Rc::make_mut(&mut self.out).pixels;
        let (mut top, mut bottom) = (h, 0);
        cover(&path, false, FINE, (w, h), &mut 0, |x, y, by| {
            let i = y * w + x;
            pixels[i] = Mode::UnderOut.put(pixels[i], 0, by * clip.as_ref().map_or(1.0, |c| c[i] as f32 / 255.0));
            (top, bottom) = (top.min(y), bottom.max(y + 1));
        });
        self.touch(top, bottom);
    }

    fn cut(&mut self, even: bool) {
        let (w, h) = (self.out.w, self.out.h);
        let mut mask = vec![0u8; w * h];
        let old = self.now.clip.take();
        cover(&self.path, even, FINE, (w, h), &mut 0, |x, y, by| {
            let i = y * w + x;
            mask[i] = (by * old.as_ref().map_or(255.0, |c| c[i] as f32) + 0.5) as u8;
        });
        self.now.clip = Some(Rc::new(mask));
    }
}

fn blend(a: u32, b: u32, t: f32) -> u32 {
    let (x, y) = ((a >> 24) as f32 * (1.0 - t), (b >> 24) as f32 * t);
    let all = x + y;
    if all < 0.5 {
        return 0;
    }
    let part = |shift: u32| ((((a >> shift & 255) as f32 * x + (b >> shift & 255) as f32 * y) / all + 0.5) as u32) << shift;
    ((all + 0.5) as u32) << 24 | part(16) | part(8) | part(0)
}

/// Three times the average of what is near is as good as the real thing.
fn blur(mask: &mut [f32], w: usize, by: f32) {
    let r = (by * 0.94) as usize;
    if r == 0 {
        return;
    }
    let h = mask.len() / w;
    let mut line = vec![0f32; w.max(h)];
    let mut run = |mask: &mut [f32], from: usize, step: usize, len: usize| {
        for (i, v) in line[..len].iter_mut().enumerate() {
            *v = mask[from + i * step];
        }
        let mut sum: f32 = line[..r.min(len)].iter().sum();
        for i in 0..len {
            sum += if i + r < len { line[i + r] } else { 0.0 };
            sum -= if i > r { line[i - r - 1] } else { 0.0 };
            mask[from + i * step] = (sum / (2 * r + 1) as f32).max(0.0);
        }
    };
    for _ in 0..3 {
        (0..h).for_each(|y| run(mask, y * w, 1, w));
        (0..w).for_each(|x| run(mask, x, w, h));
    }
}

/// All pictures of a page.
#[derive(Default)]
pub struct Boards {
    all: BTreeMap<u32, Board>,
    /// Gradients and patterns.
    sources: BTreeMap<u32, Source>,
}

/// The parts of a text.
struct Parts<'a>(core::str::Split<'a, char>);

impl<'a> Parts<'a> {
    fn text(&mut self) -> &'a str {
        self.0.next().unwrap_or("")
    }

    fn number(&mut self) -> f32 {
        self.text().parse().unwrap_or(f32::NAN)
    }

    fn id(&mut self) -> u32 {
        self.text().parse().unwrap_or(0)
    }

    /// `None` if one of them is no number.
    fn numbers<const N: usize>(&mut self) -> Option<[f32; N]> {
        let all = [(); N].map(|_| self.number());
        all.iter().all(|n| n.is_finite()).then_some(all)
    }
}

impl Boards {
    /// Makes a picture, or a new one with this number. `false` if there is no room.
    pub fn add(&mut self, id: u32, w: usize, h: usize) -> bool {
        self.all.remove(&id);
        let used = self.used();
        let size = w.checked_mul(h).unwrap_or(usize::MAX);
        let fits = size <= MAX_PIXELS && used + size <= MAX_ALL && self.all.len() < MAX_BOARDS;
        if fits {
            self.all.insert(id, Board::new(w, h));
        }
        fits
    }

    /// Pixels of all that is kept: pictures, patterns, and what may be painted (four of its
    /// bytes are as much as a pixel).
    fn used(&self) -> usize {
        let clips = |b: &Board| {
            let mut last = core::ptr::null();
            let all = b.saved.iter().chain([&b.now]).filter_map(|s| s.clip.as_ref());
            all.filter(|c| core::mem::replace(&mut last, Rc::as_ptr(c)) != Rc::as_ptr(c)).map(|c| c.len() / 4).sum::<usize>()
        };
        // One that was replaced may still be what something is drawn with.
        let used = self.all.values().flat_map(|b| b.saved.iter().chain([&b.now])).flat_map(|s| [&s.fill, &s.stroke]);
        let patterns: BTreeMap<*const Picture, usize> =
            self.sources.values().chain(used).filter_map(|s| if let Source::Pattern(p, ..) = s { Some((Rc::as_ptr(p), p.pixels.len())) } else { None }).collect();
        self.all.values().map(|b| b.out.pixels.len() + clips(b)).sum::<usize>() + patterns.values().sum::<usize>()
    }

    fn add_source(&mut self, id: u32, source: Source) {
        self.sources.insert(id, source);
        if self.sources.len() > MAX_SOURCES {
            self.sources.pop_first();
        }
    }

    pub fn remove(&mut self, id: u32) {
        self.all.remove(&id);
        self.sources.remove(&id);
    }

    pub fn picture(&self, id: u32) -> Option<&Picture> {
        self.all.get(&id).map(|b| &*b.out)
    }

    /// Takes over pixels that came from elsewhere.
    pub fn set(&mut self, id: u32, picture: Picture) -> bool {
        let fits = picture.pixels.len() == picture.w * picture.h && self.add(id, picture.w, picture.h);
        if let Some(board) = self.all.get_mut(&id).filter(|_| fits) {
            board.out = Rc::new(picture);
        }
        fits
    }

    /// The rows that have changed since the last time: the first, and the one after the last.
    pub fn changed(&mut self, id: u32) -> Option<(usize, usize)> {
        let board = self.all.get_mut(&id)?;
        Some(take(&mut board.changed)).filter(|c| c.0 < c.1)
    }

    /// So that all of it counts as changed.
    pub fn touch(&mut self, id: u32) {
        if let Some(board) = self.all.get_mut(&id) {
            board.changed = (0, board.out.h);
        }
    }

    /// Red, green, blue and how much is seen for each pixel; outside there is nothing.
    pub fn bytes(&self, id: u32, (x, y): (i64, i64), (w, h): (usize, usize)) -> Option<Vec<u8>> {
        let from = &self.all.get(&id)?.out;
        let size = w.checked_mul(h).filter(|s| *s <= MAX_PIXELS)?;
        let mut out = vec![0; size * 4];
        for (i, to) in out.chunks_exact_mut(4).enumerate() {
            let (x, y) = (x.saturating_add((i % w) as i64), y.saturating_add((i / w) as i64));
            if (0..from.w as i64).contains(&x) && (0..from.h as i64).contains(&y) {
                let [a, r, g, b] = from.pixels[y as usize * from.w + x as usize].to_be_bytes();
                to.copy_from_slice(&if a == 0 { [0; 4] } else { [r, g, b, a] });
            }
        }
        Some(out)
    }

    /// Puts such bytes at a place, but only this part of them (left, top, width, height).
    pub fn put(&mut self, id: u32, (x, y): (i64, i64), w: usize, part: [i64; 4], bytes: &[u8]) {
        let Some(board) = self.all.get_mut(&id).filter(|_| w > 0) else { return };
        let (bw, bh) = (board.out.w as i64, board.out.h as i64);
        let within = |v: i64, from: i64, len: i64| v >= from && v < from.saturating_add(len);
        let pixels = &mut Rc::make_mut(&mut board.out).pixels;
        let (mut top, mut bottom) = (bh, 0);
        for (i, p) in bytes.chunks_exact(4).enumerate() {
            let (px, py) = ((i % w) as i64, (i / w) as i64);
            let (tx, ty) = (x.saturating_add(px), y.saturating_add(py));
            if within(px, part[0], part[2]) && within(py, part[1], part[3]) && within(tx, 0, bw) && within(ty, 0, bh) {
                pixels[(ty * bw + tx) as usize] = u32::from_be_bytes([p[3], p[0], p[1], p[2]]);
                (top, bottom) = (top.min(ty), bottom.max(ty + 1));
            }
        }
        if top < bottom {
            board.touch(top as usize, bottom as usize);
        }
    }

    /// Whether a point is in the path, or on the line that would be drawn along it.
    pub fn is_inside(&self, id: u32, p: Point, even: bool, line: bool) -> bool {
        let Some(board) = self.all.get(&id) else { return false };
        let drawn = if line { board.drawn(&board.path) } else { None };
        let path = match &drawn {
            Some(path) => path,
            None if line => return false,
            None => &board.path,
        };
        let mut turns = 0;
        for (points, _) in &path.parts {
            for i in 0..points.len() {
                let (a, b) = (points[i], points[(i + 1) % points.len()]);
                if (a.1 <= p.1) != (b.1 <= p.1) && a.0 + (p.1 - a.1) * (b.0 - a.0) / (b.1 - a.1) > p.0 {
                    turns += if a.1 < b.1 { 1 } else { -1 };
                }
            }
        }
        if even { turns & 1 != 0 } else { turns != 0 }
    }

    /// Does what a text says, until `is_late`.
    pub fn draw(&mut self, text: &str, letters: &mut dyn Letters, is_late: &mut dyn FnMut() -> bool) {
        let mut parts = Parts(text.split('\0'));
        let mut id = 0;
        while let Some(what) = parts.0.next() {
            if is_late() {
                return;
            }
            match what {
                "@" => id = parts.id(),
                "gradient" => self.gradient(&mut parts),
                "pattern" => {
                    let (to, from, how) = (parts.id(), parts.id(), parts.text());
                    let place = parts.numbers::<6>().unwrap_or(Matrix::SAME.0);
                    self.sources.remove(&to);
                    let room = MAX_ALL.saturating_sub(self.used());
                    if let Some(b) = self.all.get(&from).filter(|b| b.out.pixels.len() <= room) {
                        let again = (matches!(how, "" | "repeat" | "repeat-x"), matches!(how, "" | "repeat" | "repeat-y"));
                        let source = Source::Pattern(b.out.clone(), again, Matrix(place));
                        self.add_source(to, source);
                    }
                }
                "image" => {
                    let from = parts.id();
                    let (Some(source), Some(to)) = (parts.numbers::<4>(), parts.numbers::<4>()) else { continue };
                    let from = self.all.get(&from).map(|b| b.out.clone());
                    if let (Some(from), Some(board)) = (from, self.all.get_mut(&id)) {
                        board.picture(from, source, to);
                    }
                }
                "fill-with" | "stroke-with" => {
                    let source = self.sources.get(&parts.id()).cloned();
                    if let (Some(source), Some(b)) = (source, self.all.get_mut(&id)) {
                        *(if what == "fill-with" { &mut b.now.fill } else { &mut b.now.stroke }) = source;
                    }
                }
                "clip" if self.all.get(&id).is_some_and(|b| self.used() + b.out.pixels.len() / 4 > MAX_ALL) => drop(parts.text()),
                _ => match self.all.get_mut(&id) {
                    Some(board) => board.one(what, &mut parts, letters),
                    // Its values would be taken for the next names.
                    None => Board::new(0, 0).one(what, &mut parts, letters),
                },
            }
        }
    }

    /// Number, kind, six values, count of colours, and places and colours.
    fn gradient(&mut self, parts: &mut Parts) {
        let (id, kind) = (parts.id(), parts.text());
        let values = parts.numbers::<6>();
        let mut stops = Vec::new();
        for _ in 0..parts.id() {
            let (at, tint) = (parts.number(), parts.text());
            if let (Some(tint), true) = (color(tint), at.is_finite() && stops.len() < MAX_STOPS) {
                stops.push((at.clamp(0.0, 1.0), tint));
            }
        }
        stops.sort_by(|a, b| a.0.total_cmp(&b.0));
        let Some([a, b, c, d, e, f]) = values else { return };
        let shape = match kind {
            "line" if (a, b) == (c, d) => return self.add_source(id, Source::Color(0)),
            "line" => Shape::Line((a, b), (c, d)),
            "circles" => Shape::Circles((a, b), c, (d, e), f),
            _ => Shape::Turn((b, c), a),
        };
        self.add_source(id, Source::Gradient(Rc::new((shape, table(&stops)))));
    }
}

impl Board {
    /// Does one thing. All its values are always taken.
    fn one(&mut self, what: &str, parts: &mut Parts, letters: &mut dyn Letters) {
        let place = self.now.place;
        macro_rules! numbers {
            () => {
                match parts.numbers() {
                    Some(all) => all,
                    None => return,
                }
            };
        }
        match what {
            "begin" => self.path = Path::default(),
            "move" => {
                let [x, y] = numbers!();
                self.path.start(place.at((x, y)));
            }
            "line" => {
                let [x, y] = numbers!();
                self.path.line(place.at((x, y)));
            }
            "simple" | "curve" => {
                let mut p = [(0.0, 0.0); 3];
                for p in p.iter_mut().take(if what == "curve" { 3 } else { 2 }) {
                    let [x, y] = parts.numbers().unwrap_or([f32::NAN; 2]);
                    *p = place.at((x, y));
                }
                if p.iter().any(|p| !p.0.is_finite() || !p.1.is_finite()) {
                    return;
                }
                if self.path.parts.is_empty() {
                    self.path.start(p[0]);
                }
                if what == "curve" {
                    self.path.curve(p[0], p[1], p[2], 1.0);
                } else {
                    self.path.simple_curve(p[0], p[1], 1.0);
                }
            }
            "arc" => {
                let [x, y, rx, ry, turn, from, to, back] = numbers!();
                self.round((x, y), (rx, ry), turn, from, to, back != 0.0);
            }
            "corner" => {
                let [ax, ay, bx, by, r] = numbers!();
                self.corner((ax, ay), (bx, by), r);
            }
            "rect" => {
                let path = self.rect(numbers!());
                self.path.append(path);
                self.path.start(self.path.last());
            }
            "close" => self.path.close(),
            "svg" => {
                let path = Path::parse(parts.text(), place.scale()).moved(&place);
                self.path.append(path);
            }
            // A path of its own, and then the one from before again.
            "(" if self.aside.len() < MAX_ASIDE => self.aside.push(take(&mut self.path)),
            ")" => self.path = self.aside.pop().unwrap_or_default(),
            "fill" => {
                let (even, path) = (parts.text() == "evenodd", take(&mut self.path));
                self.fill(&path, even, FINE);
                self.path = path;
            }
            "stroke" => {
                let path = take(&mut self.path);
                self.stroke(&path, FINE);
                self.path = path;
            }
            "clip" => self.cut(parts.text() == "evenodd"),
            "fill-rect" => {
                let path = self.rect(numbers!());
                self.fill(&path, false, FINE);
            }
            "stroke-rect" => {
                let path = self.rect(numbers!());
                self.stroke(&path, FINE);
            }
            "clear" => self.clear(numbers!()),
            "fill-text" | "stroke-text" => {
                let text = parts.text();
                let [x, y, most] = numbers!();
                self.text(text, (x, y), most, letters, what == "stroke-text");
            }
            "save" if self.saved.len() < MAX_SAVED => self.saved.push(self.now.clone()),
            "restore" => {
                if let Some(old) = self.saved.pop() {
                    self.now = old;
                }
            }
            "place" => self.now.place = Matrix(numbers!()),
            // In addition to what there is.
            "by" => self.now.place = place.with(Matrix(numbers!())),
            "fill-color" => self.now.fill = Source::Color(color(parts.text()).unwrap_or(0)),
            "stroke-color" => self.now.stroke = Source::Color(color(parts.text()).unwrap_or(0)),
            "alpha" => {
                let [a] = numbers!();
                self.now.alpha = a.clamp(0.0, 1.0);
            }
            "mode" => self.now.mode = Mode::parse(parts.text()).unwrap_or(self.now.mode),
            "width" => {
                let [w] = numbers!();
                self.now.pen.width = w.max(0.0);
            }
            "most" => {
                let [m] = numbers!();
                self.now.pen.most = m;
            }
            "cap" => {
                self.now.pen.cap = match parts.text() {
                    "round" => Cap::Round,
                    "square" => Cap::Square,
                    _ => Cap::Flat,
                }
            }
            "join" => {
                self.now.pen.join = match parts.text() {
                    "round" => Join::Round,
                    "bevel" => Join::Flat,
                    _ => Join::Pointed,
                }
            }
            "dashes" => {
                let all: Vec<f32> = parts.text().split(' ').filter_map(|n| n.parse().ok()).filter(|n: &f32| n.is_finite()).collect();
                self.now.pen.dashes = if all.len() % 2 == 1 { [&all[..], &all[..]].concat() } else { all };
            }
            "dash-start" => {
                let [s] = numbers!();
                self.now.pen.start = s;
            }
            "font" => self.now.font = Font::parse(parts.text()).unwrap_or(self.now.font.clone()),
            "align" => {
                self.now.align = match parts.text() {
                    "center" => 1.0,
                    "right" | "end" => 2.0,
                    _ => 0.0,
                }
            }
            "line-at" => self.now.line = line_at(parts.text()),
            "smooth" => self.now.smooth = parts.text() == "1",
            "shadow" => {
                self.now.shadow = color(parts.text()).unwrap_or(0);
                let [blur, x, y] = numbers!();
                (self.now.blur, self.now.away) = (blur.max(0.0), (x, y));
            }
            _ => {}
        }
    }
}

impl Boards {
    /// Questions of scripts, with the same kind of text. `None` also if it is none that can be
    /// answered here.
    pub fn answer(&mut self, text: &str, letters: &mut dyn Letters) -> Option<String> {
        let mut parts = Parts(text.split('\0'));
        let whole = |v: f32| v.clamp(-1e9, 1e9) as i64;
        match parts.text() {
            // Number, width and height.
            "new" => {
                let id = parts.id();
                let [w, h] = parts.numbers()?;
                self.add(id, w.max(0.0) as usize, h.max(0.0) as usize).then(|| "1".into())
            }
            "drop" => {
                self.remove(parts.id());
                None
            }
            // Number, left, top, width and height.
            "get" => {
                let id = parts.id();
                let [x, y, w, h] = parts.numbers()?;
                Some(to_text(&self.bytes(id, (whole(x), whole(y)), (w.max(0.0) as usize, h.max(0.0) as usize))?))
            }
            // Number, place, width of a row, the part that is used, and the bytes.
            "put" => {
                let id = parts.id();
                let [x, y, w, left, top, wide, high] = parts.numbers()?;
                let data = text.splitn(10, '\0').nth(9)?;
                self.put(id, (whole(x), whole(y)), w.max(0.0) as usize, [left, top, wide, high].map(whole), &to_bytes(data));
                None
            }
            "color" => color_name(parts.text()),
            "font" => {
                let font = Font::parse(parts.text())?;
                Some(format!("{}{}{}px ", if font.italic { "italic " } else { "" }, if font.bold { "bold " } else { "" }, font.size))
            }
            // Font and text.
            "measure" => {
                let font = Font::parse(parts.text())?;
                Some(measure(parts.text(), &font, letters).map(|v| format!("{v}")).join(" "))
            }
            // Number, place, rule, and `1` for the line along the path.
            "inside" => {
                let id = parts.id();
                let [x, y] = parts.numbers()?;
                let (even, line) = (parts.text() == "evenodd", parts.text() == "1");
                self.is_inside(id, (x, y), even, line).then(|| "1".into())
            }
            _ => None,
        }
    }
}

/// Bytes as a text with a character for each, and back.
pub fn to_text(bytes: &[u8]) -> String {
    bytes.iter().map(|b| *b as char).collect()
}

pub fn to_bytes(text: &str) -> Vec<u8> {
    text.chars().map(|c| c as u8).collect()
}

/// How far a text is moved down so that this line of it is at its place.
fn line_at(name: &str) -> f32 {
    match name {
        "top" | "hanging" => 0.905 - if name == "top" { 0.0 } else { 0.18 },
        "middle" => 0.35,
        "bottom" | "ideographic" => -0.212,
        _ => 0.0,
    }
}

/// Width of a text, and how far it goes to the left, to the right, up and down.
pub fn measure(text: &str, font: &Font, letters: &mut dyn Letters) -> [f32; 5] {
    let mut b = [f32::MAX, f32::MIN, f32::MAX, f32::MIN];
    let width = letters.text(text, font, &mut |p| {
        let mut add = |x: f32, y: f32| b = [b[0].min(x), b[1].max(x), b[2].min(y), b[3].max(y)];
        match p {
            Piece::Start(x, y) | Piece::Line(x, y) => add(x, y),
            Piece::Simple(cx, cy, x, y) => {
                add(cx, cy);
                add(x, y);
            }
            Piece::Curve(ax, ay, bx, by, x, y) => [(ax, ay), (bx, by), (x, y)].into_iter().for_each(|p| add(p.0, p.1)),
        }
    });
    if b[0] > b[1] {
        b = [0.0; 4];
    }
    [width, -b[0], b[1], -b[2], b[3]].map(|v| v * font.size)
}

/// A colour as scripts read it, `None` if it is none.
pub fn color_name(text: &str) -> Option<String> {
    let [a, r, g, b] = color(text.trim())?.to_be_bytes();
    Some(match a {
        255 => format!("#{r:02x}{g:02x}{b:02x}"),
        // As short as it can be and still mean the same.
        _ => {
            let whole = (a as u32 * 100 + 127) / 255;
            let is_exact = (whole * 255 + 50) / 100 == a as u32;
            let part = if is_exact { whole * 10 } else { (a as u32 * 1000 + 127) / 255 };
            let digits = format!("{part:03}");
            let digits = digits.trim_end_matches('0');
            format!("rgba({r}, {g}, {b}, {})", if digits.is_empty() { "0".into() } else { format!("0.{digits}") })
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Letters are boxes.
    struct Boxes;

    impl Letters for Boxes {
        fn text(&mut self, text: &str, _: &Font, put: &mut dyn FnMut(Piece)) -> f32 {
            for i in 0..text.chars().count() {
                let x = i as f32;
                put(Piece::Start(x, 0.0));
                [(x + 0.5, 0.0), (x + 0.5, -1.0), (x, -1.0)].into_iter().for_each(|(x, y)| put(Piece::Line(x, y)));
            }
            text.chars().count() as f32
        }
    }

    fn run(boards: &mut Boards, text: &str) {
        boards.draw(&text.replace(' ', "\0"), &mut Boxes, &mut || false);
    }

    /// On 20 x 20 pixels; the colours at these places.
    fn drawn<const N: usize>(text: &str, at: [(usize, usize); N]) -> [u32; N] {
        let mut boards = Boards::default();
        assert!(boards.add(1, 20, 20) && boards.add(2, 2, 2));
        boards.put(2, (0, 0), 2, [0, 0, 2, 2], &[255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 0, 0, 0, 0]);
        run(&mut boards, &format!("@ 1 {text}"));
        at.map(|(x, y)| boards.picture(1).unwrap().pixels[y * 20 + x])
    }

    const RED: u32 = 0xFFFF_0000;
    const BLUE: u32 = 0xFF00_00FF;
    const GREEN: u32 = 0xFF00_FF00;

    #[test]
    fn shapes() {
        assert_eq!(drawn("fill-color red fill-rect 2 3 4 5", [(1, 3), (2, 2), (2, 3), (5, 7), (6, 7), (5, 8)]), [0, 0, RED, RED, 0, 0]);
        assert_eq!(drawn("fill-color red place 2 0 0 2 1 0 fill-rect 1 1 2 2", [(2, 2), (3, 2), (6, 5), (7, 5)]), [0, RED, RED, 0]);
        assert_eq!(drawn("fill-color red begin arc 10 10 5 5 0 0 6.2831855 0 fill nonzero", [(10, 10), (10, 6), (12, 12), (14, 14), (10, 15)]), [RED, RED, RED, 0, 0]);
        assert_eq!(drawn("stroke-color red width 2 begin move 2 5 line 10 5 stroke", [(2, 3), (2, 4), (9, 5), (10, 5), (2, 6)]), [0, RED, RED, 0, 0]);
        assert_eq!(drawn("width 2 dashes 2 begin move 2 5 line 10 5 stroke", [(2, 5), (4, 5), (6, 5)]), [0xFF00_0000, 0, 0xFF00_0000]);
        // Two boxes, one in the other.
        let boxes = "fill-color red begin rect 0 0 10 10 rect 2 2 4 4";
        assert_eq!(drawn(&format!("{boxes} fill evenodd"), [(1, 1), (3, 3)]), [RED, 0]);
        assert_eq!(drawn(&format!("{boxes} fill nonzero"), [(1, 1), (3, 3)]), [RED, RED]);
        assert_eq!(drawn("fill-color red begin move 0 0 line 10 0 line 10 10 line 0 10 close ( rect 12 12 3 3 fill x ) fill x", [(5, 5), (13, 13)]), [RED, RED]);
        assert_eq!(drawn("fill-color red fill-rect 0 0 20 20 clear 5 5 2 2", [(4, 5), (5, 5), (6, 6), (7, 7)]), [RED, 0, 0, RED]);
        assert_eq!(drawn("fill-color red font 4px_x align center line-at x fill-text AB 10 10 1000", [(6, 9), (6, 5)]), [0, 0]);
    }

    #[test]
    fn states_and_cuts() {
        let cut = "fill-color red save begin rect 0 0 5 20 clip x fill-rect 0 0 20 20 restore";
        assert_eq!(drawn(&format!("{cut} fill-rect 10 0 1 1"), [(4, 4), (5, 4), (10, 0)]), [RED, 0, RED]);
        assert_eq!(drawn("save fill-color red restore restore fill-rect 0 0 1 1", [(0, 0)]), [0xFF00_0000]);
        assert_eq!(drawn("alpha 0.5 fill-color red fill-rect 0 0 1 1", [(0, 0)]), [0x80FF_0000]);
        assert_eq!(drawn("fill-color blue fill-rect 0 0 9 9 alpha 0.5 fill-color red fill-rect 0 0 1 1", [(0, 0)]), [0xFF80_0080]);
    }

    #[test]
    fn ways_to_mix() {
        for (mode, first, both, second, none) in [
            ("source-over", BLUE, RED, RED, 0),
            ("source-in", 0, RED, 0, 0),
            ("source-out", 0, 0, RED, 0),
            ("source-atop", BLUE, RED, 0, 0),
            ("destination-over", BLUE, BLUE, RED, 0),
            ("destination-in", 0, BLUE, 0, 0),
            ("destination-out", BLUE, 0, 0, 0),
            ("destination-atop", 0, BLUE, RED, 0),
            ("xor", BLUE, 0, RED, 0),
            ("copy", 0, RED, RED, 0),
            ("lighter", BLUE, 0xFFFF_00FF, RED, 0),
            ("multiply", BLUE, 0xFF00_0000, RED, 0),
            ("screen", BLUE, 0xFFFF_00FF, RED, 0),
            ("difference", BLUE, 0xFFFF_00FF, RED, 0),
        ] {
            let text = format!("fill-color blue fill-rect 0 0 10 10 mode {mode} fill-color red fill-rect 5 0 10 10");
            assert_eq!(drawn(&text, [(2, 2), (7, 7), (12, 7), (2, 15)]), [first, both, second, none], "{mode}");
        }
    }

    #[test]
    fn pictures_gradients_and_shadows() {
        assert_eq!(drawn("image 2 0 0 2 2 5 5 2 2", [(5, 5), (6, 5), (5, 6), (6, 6), (7, 5), (4, 5)]), [RED, GREEN, BLUE, 0, 0, 0]);
        assert_eq!(drawn("smooth 0 image 2 1 0 1 2 0 0 10 20", [(0, 0), (9, 9), (0, 10), (10, 0)]), [GREEN, GREEN, 0, 0]);
        // From itself, over itself.
        assert_eq!(drawn("fill-color red fill-rect 0 0 5 5 image 1 0 0 5 5 3 3 5 5", [(7, 7), (4, 4), (8, 8)]), [RED, RED, 0]);
        assert_eq!(drawn("pattern 9 2 repeat 1 0 0 1 0 0 fill-with 9 fill-rect 0 0 20 20", [(0, 0), (18, 0), (19, 0), (19, 19), (0, 7)]), [RED, RED, GREEN, 0, BLUE]);
        let [left, middle, right] = drawn("gradient 7 line 0 0 20 0 0 0 2 0 red 1 blue fill-with 7 fill-rect 0 0 20 20", [(0, 0), (10, 0), (19, 0)]);
        assert!(left >> 16 & 255 > 240 && right & 255 > 240 && (100..160).contains(&(middle & 255)));
        let [inner, outer, outside] = drawn("gradient 7 circles 10 10 0 10 10 8 2 0 red 1 blue fill-with 7 fill-rect 0 0 20 20", [(10, 10), (17, 10), (0, 0)]);
        assert!(inner >> 16 & 255 > 230 && outer & 255 > 200 && outside == BLUE);
        assert_eq!(drawn("shadow red 0 5 5 fill-rect 0 0 5 5", [(2, 2), (7, 7), (7, 2)]), [0xFF00_0000, RED, 0]);
        let [near, far] = drawn("shadow red 4 0 0 fill-rect 5 5 5 5", [(4, 7), (0, 0)]);
        assert!((30..200).contains(&(near >> 24)) && far >> 24 < 10, "{near:x} {far:x}");
    }

    #[test]
    fn fonts_and_colors() {
        let font = |size, bold, italic, mono| Some(Font { size, bold, italic, mono });
        assert_eq!(Font::parse("10px sans-serif"), font(10.0, false, false, false));
        assert_eq!(Font::parse("italic 700 1.5em/2 'Fira Mono', monospace"), font(24.0, true, true, true));
        for bad in ["", "10px", "Arial", "big 10px Arial", "px Arial", "é 1px x"] {
            assert_eq!(Font::parse(bad), None, "{bad}");
        }
        for (text, name) in [("RED", "#ff0000"), ("#0f08", "rgba(0, 255, 0, 0.533)"), ("rgba(1,2,3,.5)", "rgba(1, 2, 3, 0.5)"), ("transparent", "rgba(0, 0, 0, 0)")] {
            assert_eq!(color_name(text).as_deref(), Some(name));
        }
        assert_eq!(color_name("nothing"), None);
        let mut boards = Boards::default();
        boards.add(1, 20, 20);
        boards.draw("@\x001\0font\x004px x\0align\0center\0fill-text\0AB\x0010\x0010\x001000", &mut Boxes, &mut || false);
        let pixels = &boards.picture(1).unwrap().pixels;
        assert_eq!([(5, 9), (6, 9), (6, 6), (6, 5), (8, 9), (10, 9)].map(|(x, y)| pixels[y * 20 + x] >> 24), [0, 255, 255, 0, 0, 255]);
    }

    #[test]
    fn bytes_and_limits() {
        let mut boards = Boards::default();
        assert!(boards.add(1, 3, 3) && !boards.add(2, 1 << 20, 1 << 20) && !boards.add(2, usize::MAX, 2));
        assert_eq!(boards.changed(1), Some((0, 3)));
        assert_eq!(boards.changed(1), None);
        boards.put(1, (-1, 1), 2, [0, 0, 2, 1], &[9, 9, 9, 255, 1, 2, 3, 255, 7, 7, 7, 255]);
        assert_eq!(boards.changed(1), Some((1, 2)));
        assert_eq!(boards.bytes(1, (-1, 1), (3, 1)), Some(vec![0, 0, 0, 0, 1, 2, 3, 255, 0, 0, 0, 0]));
        assert_eq!(boards.bytes(1, (i64::MAX, i64::MIN), (1, 1)), Some(vec![0; 4]));
        assert_eq!(boards.bytes(1, (0, 0), (0, 5)), Some(vec![]));
        run(&mut boards, "@ 1 begin rect 0 0 2 2");
        assert!(boards.is_inside(1, (1.0, 1.0), false, false) && !boards.is_inside(1, (2.5, 1.0), false, false));
        assert!(boards.is_inside(1, (2.3, 1.0), false, true) && !boards.is_inside(1, (1.0, 1.0), false, true));
    }

    #[test]
    fn memory_has_an_end() {
        let mut boards = Boards::default();
        assert!(boards.add(1, 4000, 4000) && boards.add(2, 4000, 3000));
        // Each would keep another copy.
        let many: String = (10..20).map(|i| format!("pattern {i} 1 repeat 1 0 0 1 0 0 @ 1 fill-rect 0 0 1 1 ")).collect();
        run(&mut boards, &many);
        assert!(boards.used() <= MAX_ALL && boards.sources.len() == 1);
        // Neither if they replace each other, but are still in use.
        let mut others = Boards::default();
        assert!(others.add(1, 4000, 2000));
        run(&mut others, &"pattern 9 1 repeat 1 0 0 1 0 0 @ 1 fill-with 9 save fill-rect 0 0 1 1 ".repeat(10));
        let kept: alloc::collections::BTreeSet<_> = others.all[&1].saved.iter().filter_map(|s| if let Source::Pattern(p, ..) = &s.fill { Some(Rc::as_ptr(p)) } else { None }).collect();
        assert!(others.used() <= MAX_ALL && (1..=MAX_ALL / 8_000_000).contains(&kept.len()), "{}", kept.len());
        run(&mut boards, &format!("@ 2 begin rect 0 0 9 9 {}", "save clip x ".repeat(30)));
        assert!(boards.used() <= MAX_ALL && !boards.add(3, 4000, 4000));
        run(&mut boards, &format!("@ 1 begin {}{}", "rect 0 0 9 9 ".repeat(100_000), "( ".repeat(1000)));
        let board = &boards.all[&1];
        assert!(board.aside.len() <= MAX_ASIDE && board.aside.iter().chain([&board.path]).all(|p| p.count <= crate::draw::MAX_POINTS));
    }

    #[test]
    fn strange_wishes_end() {
        const NAMES: &str = "@ gradient pattern image fill-with stroke-with begin move line simple curve arc corner rect close svg ( ) fill stroke clip fill-rect stroke-rect clear fill-text stroke-text save restore place fill-color stroke-color alpha mode width most cap join dashes dash-start font align line-at smooth shadow";
        const VALUES: &str = "0 1 1 2 7 -1 0.5 1e38 -1e38 3.4e38 1e-38 NaN inf 1e9 x line circles turn repeat red evenodd copy destination-in lighter round square 5px_x 30";
        let (names, values): (Vec<_>, Vec<_>) = (NAMES.split(' ').collect(), VALUES.split(' ').collect());
        let mut seed = 1u32;
        let mut next = |most: usize| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            (seed >> 16) as usize % most
        };
        for _ in 0..400 {
            let mut boards = Boards::default();
            boards.add(1, 13, 9);
            boards.add(2, 0, 4);
            let mut text = String::from("@ 1");
            for _ in 0..60 {
                text += " ";
                text += names[next(names.len())];
                for _ in 0..next(12) {
                    text += " ";
                    text += values[next(values.len())];
                }
            }
            run(&mut boards, &text);
        }
    }
}
