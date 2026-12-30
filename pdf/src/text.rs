//! Extracts text and character boxes from a PDF page via `hayro_interpret::Device`.

use alloc::vec::Vec;
use hayro::hayro_interpret::font::{Glyph, GlyphRun};
use hayro::hayro_interpret::hayro_cmap::{BfString, WritingMode};
use hayro::hayro_interpret::hayro_syntax::object::Rect as PdfRect;
use hayro::hayro_interpret::hayro_syntax::page::Page;
use hayro::hayro_interpret::{
    BlendMode, ClipPath, Context, Device, DrawMode, DrawProps, Image, ImageDrawProps, InterpreterCache, InterpreterSettings, SoftMask, TransformExt,
    interpret_page,
};
use hayro::kurbo::{Affine, BezPath, Point, Rect};

use crate::Place;

pub(crate) const MAX_CHARS: usize = 200_000;
const RECENT_LEN: usize = 8;

#[inline]
pub(crate) fn abs_f32(x: f32) -> f32 {
    f32::from_bits(x.to_bits() & 0x7fff_ffff)
}

#[inline]
pub(crate) fn abs_f64(x: f64) -> f64 {
    f64::from_bits(x.to_bits() & 0x7fff_ffff_ffff_ffff)
}

fn sqrt_f64(mut x: f64) -> f64 {
    if !(x > 0.0) {
        return if x == 0.0 { 0.0 } else { f64::NAN };
    }
    if !x.is_finite() {
        return x;
    }
    let mut scale = 1.0;
    if x < 1e-200 {
        x *= 1e200;
        scale = 1e-100;
    } else if x > 1e200 {
        x *= 1e-200;
        scale = 1e100;
    }
    let mut g = f64::from_bits((x.to_bits() >> 1) + 0x1ff8_0000_0000_0000);
    for _ in 0..8 {
        g = 0.5 * (g + x / g);
    }
    g * scale
}

fn vec_len(x: f64, y: f64) -> f64 {
    let m = abs_f64(x).max(abs_f64(y));
    if !(m > 0.0) || !m.is_finite() {
        return 0.0;
    }
    let (nx, ny) = (x / m, y / m);
    m * sqrt_f64(nx * nx + ny * ny)
}

/// Transforms a PDF rectangle into a top-left-origin `Place` with page crop and rotation applied.
pub(crate) fn transform_rect(rect: PdfRect, transform: Affine) -> Option<Place> {
    if !rect.x0.is_finite() || !rect.y0.is_finite() || !rect.x1.is_finite() || !rect.y1.is_finite() {
        return None;
    }
    let corners = [
        transform * Point::new(rect.x0, rect.y0),
        transform * Point::new(rect.x1, rect.y0),
        transform * Point::new(rect.x0, rect.y1),
        transform * Point::new(rect.x1, rect.y1),
    ];
    let mut x0 = f64::INFINITY;
    let mut y0 = f64::INFINITY;
    let mut x1 = f64::NEG_INFINITY;
    let mut y1 = f64::NEG_INFINITY;
    for p in corners {
        if !p.x.is_finite() || !p.y.is_finite() {
            return None;
        }
        x0 = x0.min(p.x);
        y0 = y0.min(p.y);
        x1 = x1.max(p.x);
        y1 = y1.max(p.y);
    }
    let place = Place { x0: x0 as f32, y0: y0 as f32, x1: x1 as f32, y1: y1 as f32 };
    if !place.x0.is_finite() || !place.y0.is_finite() || !place.x1.is_finite() || !place.y1.is_finite() {
        return None;
    }
    Some(place)
}

fn place_from_points(pts: [Point; 4]) -> Option<Place> {
    let mut x0 = f64::INFINITY;
    let mut y0 = f64::INFINITY;
    let mut x1 = f64::NEG_INFINITY;
    let mut y1 = f64::NEG_INFINITY;
    for p in pts {
        if !p.x.is_finite() || !p.y.is_finite() {
            return None;
        }
        x0 = x0.min(p.x);
        y0 = y0.min(p.y);
        x1 = x1.max(p.x);
        y1 = y1.max(p.y);
    }
    let place = Place { x0: x0 as f32, y0: y0 as f32, x1: x1 as f32, y1: y1 as f32 };
    if !place.x0.is_finite() || !place.y0.is_finite() || !place.x1.is_finite() || !place.y1.is_finite() {
        return None;
    }
    Some(place)
}

#[derive(Clone, Copy)]
struct PrevGlyph {
    origin: Point,
    end: Point,
    u: (f64, f64),
    height: f64,
    place: Place,
}

#[derive(Clone, Copy)]
struct RecentGlyph {
    ch: char,
    place: Place,
}

struct TextCollector {
    text: Vec<char>,
    places: Vec<Place>,
    prev: Option<PrevGlyph>,
    recent: [Option<RecentGlyph>; RECENT_LEN],
    recent_pos: usize,
    last_was_synthetic_space: bool,
}

impl TextCollector {
    fn new() -> Self {
        Self {
            text: Vec::new(),
            places: Vec::new(),
            prev: None,
            recent: [None; RECENT_LEN],
            recent_pos: 0,
            last_was_synthetic_space: false,
        }
    }

    fn is_duplicate(&self, ch: char, place: Place, height: f32) -> bool {
        let tol = (0.12 * height).max(0.25);
        for slot in &self.recent {
            if let Some(r) = slot {
                if r.ch == ch
                    && abs_f32(place.x0 - r.place.x0) <= tol
                    && abs_f32(place.y0 - r.place.y0) <= tol
                    && abs_f32(place.x1 - r.place.x1) <= tol
                    && abs_f32(place.y1 - r.place.y1) <= tol
                {
                    return true;
                }
            }
        }
        false
    }

    fn push_recent(&mut self, ch: char, place: Place) {
        self.recent[self.recent_pos] = Some(RecentGlyph { ch, place });
        self.recent_pos = (self.recent_pos + 1) % RECENT_LEN;
    }

    fn push_synthetic(&mut self, ch: char, place: Place) {
        if self.text.len() >= MAX_CHARS {
            return;
        }
        self.text.push(ch);
        self.places.push(Place { x0: place.x0, y0: place.y0, x1: place.x0, y1: place.y1 });
    }

    fn push_char(&mut self, ch: char, origin: Point, end: Point, u: (f64, f64), height: f64, place: Place) {
        if self.text.len() >= MAX_CHARS {
            return;
        }
        if ch == '\u{00AD}' || (ch.is_control() && ch != ' ') {
            return;
        }
        if self.is_duplicate(ch, place, height as f32) {
            return;
        }

        if let Some(prev) = self.prev {
            let dot_dir = prev.u.0 * u.0 + prev.u.1 * u.1;
            let dx_orig = origin.x - prev.origin.x;
            let dy_orig = origin.y - prev.origin.y;
            // Perpendicular to the baseline itself, so skewed text does not break inside words.
            let perp = dx_orig * -prev.u.1 + dy_orig * prev.u.0;
            let dx_end = origin.x - prev.end.x;
            let dy_end = origin.y - prev.end.y;
            let along = dx_end * prev.u.0 + dy_end * prev.u.1;
            let max_h = prev.height.max(height);
            let same_line = dot_dir > 0.9 && abs_f64(perp) <= 0.5 * max_h && along >= -0.5 * height;

            if !same_line {
                if self.text.last().is_some_and(|&c| c != '\n') {
                    // Trim a trailing space we inserted before breaking the line.
                    if self.last_was_synthetic_space && self.text.last() == Some(&' ') {
                        self.text.pop();
                        self.places.pop();
                    }
                    self.push_synthetic('\n', Place { x0: prev.place.x1, y0: prev.place.y0, x1: prev.place.x1, y1: prev.place.y1 });
                    self.last_was_synthetic_space = false;
                }
            } else if along >= 0.2 * max_h && ch != ' ' && self.text.last().is_some_and(|&c| c != ' ' && c != '\n') {
                self.push_synthetic(' ', Place { x0: prev.place.x1, y0: prev.place.y0, x1: prev.place.x1, y1: prev.place.y1 });
                self.last_was_synthetic_space = true;
            }
        }

        if self.text.len() >= MAX_CHARS {
            return;
        }
        // Avoid doubling a literal space right after an inserted or literal space.
        if ch == ' ' && self.text.last().is_some_and(|&c| c == ' ' || c == '\n') {
            self.prev = Some(PrevGlyph { origin, end, u, height, place });
            return;
        }

        self.text.push(ch);
        self.places.push(place);
        self.last_was_synthetic_space = false;
        self.push_recent(ch, place);
        self.prev = Some(PrevGlyph { origin, end, u, height, place });
    }
}

impl Device<'_> for TextCollector {
    fn draw_path(&mut self, _: &BezPath, _: DrawProps<'_>, _: &DrawMode) {}
    fn push_clip_path(&mut self, _: &ClipPath) {}
    fn push_transparency_group(&mut self, _: f32, _: Option<SoftMask<'_>>, _: BlendMode, _: bool, _: bool) {}
    fn draw_image(&mut self, _: Image<'_, '_>, _: ImageDrawProps<'_>) {}
    fn pop_clip(&mut self) {}
    fn pop_transparency_group(&mut self) {}

    fn draw_glyph_run(&mut self, glyph_run: &GlyphRun<'_, '_>, props: DrawProps<'_>, _draw_mode: &DrawMode) {
        if self.text.len() >= MAX_CHARS {
            return;
        }
        let vertical = glyph_run.writing_mode() == WritingMode::Vertical;
        for glyph in glyph_run.glyphs() {
            if self.text.len() >= MAX_CHARS {
                return;
            }
            // TeX and similar Type3 fonts often omit /ToUnicode; fall back to printable ASCII codes.
            let unicode = glyph.as_unicode().or_else(|| {
                let Glyph::Type3(g) = &**glyph else { return None };
                let c = g.char_code();
                (0x20..=0x7E).contains(&c).then(|| BfString::Char(c as u8 as char))
            });
            let Some(unicode) = unicode else {
                continue;
            };
            let adv = match &**glyph {
                Glyph::Outline(g) => g.advance_width().unwrap_or(0.0),
                Glyph::Type3(g) => g.advance_width().unwrap_or(0.0),
            } as f64;
            if !adv.is_finite() || abs_f64(adv) <= 1e-3 {
                continue;
            }

            let t = props.transform * glyph.transform();
            let origin = t * Point::new(0.0, 0.0);
            if !origin.x.is_finite() || !origin.y.is_finite() {
                continue;
            }

            let (base_vec, perp_vec, height) = if vertical {
                let b = t * Point::new(0.0, -1000.0);
                let p = t * Point::new(1000.0, 0.0);
                let bv = (b.x - origin.x, b.y - origin.y);
                let pv = (p.x - origin.x, p.y - origin.y);
                (bv, pv, vec_len(pv.0, pv.1))
            } else {
                let b = t * Point::new(1000.0, 0.0);
                let p = t * Point::new(0.0, 1000.0);
                let bv = (b.x - origin.x, b.y - origin.y);
                let pv = (p.x - origin.x, p.y - origin.y);
                (bv, pv, vec_len(pv.0, pv.1))
            };
            let _ = perp_vec;
            let blen = vec_len(base_vec.0, base_vec.1);
            if !height.is_finite() || height <= 1e-3 || !blen.is_finite() || blen <= 1e-3 {
                continue;
            }
            let u = (base_vec.0 / blen, base_vec.1 / blen);

            let mut single = ['\0'; 1];
            let mut multi = Vec::new();
            let chars: &[char] = match &unicode {
                BfString::Char(c) => {
                    single[0] = *c;
                    &single
                }
                BfString::String(s) => {
                    multi.extend(s.chars().take(64));
                    &multi
                }
            };
            if chars.is_empty() {
                continue;
            }

            let n = chars.len() as f64;
            for (idx, &ch) in chars.iter().enumerate() {
                let a0 = adv * (idx as f64 / n);
                let a1 = adv * ((idx + 1) as f64 / n);
                let (pts, seg_origin, seg_end) = if vertical {
                    let s0 = t * Point::new(0.0, -a0);
                    let s1 = t * Point::new(0.0, -a1);
                    let pts = [
                        t * Point::new(-500.0, -a0),
                        t * Point::new(500.0, -a0),
                        t * Point::new(-500.0, -a1),
                        t * Point::new(500.0, -a1),
                    ];
                    (pts, s0, s1)
                } else {
                    let s0 = t * Point::new(a0, 0.0);
                    let s1 = t * Point::new(a1, 0.0);
                    let pts = [
                        t * Point::new(a0, -200.0),
                        t * Point::new(a1, -200.0),
                        t * Point::new(a0, 800.0),
                        t * Point::new(a1, 800.0),
                    ];
                    (pts, s0, s1)
                };
                if !seg_origin.x.is_finite() || !seg_origin.y.is_finite() || !seg_end.x.is_finite() || !seg_end.y.is_finite() {
                    continue;
                }
                let Some(place) = place_from_points(pts) else {
                    continue;
                };
                self.push_char(ch, seg_origin, seg_end, u, height, place);
            }
        }
    }
}

pub(crate) fn extract_text(page: &Page<'_>) -> (Vec<char>, Vec<Place>) {
    let (pw, ph) = page.render_dimensions();
    let transform = page.initial_transform(true).to_kurbo();
    let target = Rect::new(0.0, 0.0, pw as f64, ph as f64);
    let cache = InterpreterCache::new();
    let settings = InterpreterSettings::default();
    let mut ctx = Context::new(transform, target, &cache, page.xref(), settings);
    let mut collector = TextCollector::new();
    interpret_page(page, &mut ctx, &mut collector);
    (collector.text, collector.places)
}
