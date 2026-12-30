//! Drawing into memory: shapes with smooth edges, text and icons.

mod aa_font;
pub mod fonts;
pub mod kit;
pub mod theme;

use alloc::vec::Vec;
use new_os_hal::text::is_mark;

use aa_font::{AaGlyph, HD_ATLAS, HD_GLYPHS, HG_ATLAS, HG_GLYPHS, SB_ATLAS, SB_GLYPHS, SM_ATLAS, SM_GLYPHS, UI_ATLAS, UI_GLYPHS};
use theme::Theme;

pub const WHITE: u32 = 0xFF_FFFF;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self { x, y, w, h }
    }

    pub const fn right(self) -> i32 {
        self.x.saturating_add(self.w)
    }

    pub const fn bottom(self) -> i32 {
        self.y.saturating_add(self.h)
    }

    pub const fn is_empty(self) -> bool {
        self.w <= 0 || self.h <= 0
    }

    pub const fn contains(self, x: i32, y: i32) -> bool {
        x >= self.x && x < self.right() && y >= self.y && y < self.bottom()
    }

    pub fn covers(self, other: Rect) -> bool {
        self.intersect(other) == other
    }

    pub fn intersect(self, o: Rect) -> Rect {
        let (x, y) = (self.x.max(o.x), self.y.max(o.y));
        let w = self.right().min(o.right()).saturating_sub(x);
        let h = self.bottom().min(o.bottom()).saturating_sub(y);
        Rect::new(x, y, w.max(0), h.max(0))
    }

    pub fn union(self, o: Rect) -> Rect {
        if self.is_empty() {
            return o;
        }
        if o.is_empty() {
            return self;
        }
        let (x, y) = (self.x.min(o.x), self.y.min(o.y));
        Rect::new(
            x,
            y,
            self.right().max(o.right()).saturating_sub(x),
            self.bottom().max(o.bottom()).saturating_sub(y),
        )
    }

    /// Smaller by `d` on every side; larger if negative.
    pub const fn inset(self, d: i32) -> Rect {
        let two = d.saturating_mul(2);
        Rect::new(self.x.saturating_add(d), self.y.saturating_add(d), self.w.saturating_sub(two), self.h.saturating_sub(two))
    }

    pub const fn moved(self, dx: i32, dy: i32) -> Rect {
        Rect::new(self.x.saturating_add(dx), self.y.saturating_add(dy), self.w, self.h)
    }

    /// Splits off the top `h` rows.
    pub fn cut_top(&mut self, h: i32) -> Rect {
        let top = Rect::new(self.x, self.y, self.w, h.min(self.h));
        self.y += top.h;
        self.h -= top.h;
        top
    }

    pub fn cut_bottom(&mut self, h: i32) -> Rect {
        let h = h.min(self.h);
        self.h -= h;
        Rect::new(self.x, self.bottom(), self.w, h)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Font {
    Small,
    Ui,
    Strong,
    Title,
    Huge,
    /// Every character is [`MONO_W`] wide.
    Mono,
}

pub const MONO_W: i32 = 9;
pub const MONO_H: i32 = 18;
/// Coverage of ASCII 32..127, one byte per pixel. Rendered from DejaVu Sans Mono, which
/// is free to use and redistribute (Bitstream Vera license).
static MONO_FONT: &[u8; 95 * (MONO_W * MONO_H) as usize] = include_bytes!("mono_font.bin");

impl Font {
    pub const fn height(self) -> i32 {
        match self {
            Font::Small => aa_font::SM_LINE_H as i32,
            Font::Ui => aa_font::UI_LINE_H as i32,
            Font::Strong => aa_font::SB_LINE_H as i32,
            Font::Title => aa_font::HD_LINE_H as i32,
            Font::Huge => aa_font::HG_LINE_H as i32,
            Font::Mono => MONO_H,
        }
    }

    /// ASCII letters, which are ready to be drawn. Others show as `?`.
    fn glyph(self, c: char) -> Glyph<'static> {
        let index = if (' '..='~').contains(&c) { c } else { '?' } as usize - 32;
        let (glyphs, atlas): (&[AaGlyph; 95], &'static [u8]) = match self {
            Font::Small => (&SM_GLYPHS, &SM_ATLAS),
            Font::Ui => (&UI_GLYPHS, &UI_ATLAS),
            Font::Strong => (&SB_GLYPHS, &SB_ATLAS),
            Font::Title => (&HD_GLYPHS, &HD_ATLAS),
            Font::Huge => (&HG_GLYPHS, &HG_ATLAS),
            Font::Mono => {
                let size = (MONO_W * MONO_H) as usize;
                let coverage = &MONO_FONT[index * size..][..size];
                return Glyph { coverage, x: 0, y: 0, w: MONO_W, h: MONO_H, advance: MONO_W };
            }
        };
        let g = glyphs[index];
        let coverage = &atlas[g.offset..][..(g.w * g.h) as usize];
        Glyph { coverage, x: 0, y: 0, w: g.w as i32, h: g.h as i32, advance: g.adv as i32 }
    }

    /// Calls `f` with the parts of a text that can be drawn one after the other, until it
    /// returns `false`.
    fn each(self, text: &str, mut f: impl FnMut(&str, Glyph) -> bool) {
        let mut rest = text;
        while let Some(c) = rest.chars().next() {
            let plain = c.is_ascii() && !rest[1..].starts_with(|c: char| !c.is_ascii());
            let go_on = if plain {
                let (part, after) = rest.split_at(1);
                rest = after;
                f(part, self.glyph(c))
            } else {
                let (part, after) = rest.split_at(fonts::part(self, rest));
                rest = after;
                match fonts::draw(self, part) {
                    Some(g) => f(part, g.as_glyph()),
                    // A sign that no font has is left out.
                    None => is_mark(c) || f(part, self.glyph(c)),
                }
            };
            if !go_on {
                return;
            }
        }
    }

    pub fn width(self, text: &str) -> i32 {
        let mut width = 0;
        self.each(text, |_, g| {
            width += g.advance;
            true
        });
        width
    }

    /// How much of a text fits into `room`.
    pub fn fitting(self, text: &str, mut room: i32) -> usize {
        if room <= 0 {
            return 0;
        }
        let mut end = 0;
        self.each(text, |part, g| {
            room -= g.advance;
            end += if room >= 0 { part.len() } else { 0 };
            room >= 0
        });
        end
    }
}

/// One byte of coverage per pixel of a rectangle at `(x, y)` from the top left corner of
/// the letter.
struct Glyph<'a> {
    coverage: &'a [u8],
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    advance: i32,
}

/// A view of pixels (`0xRRGGBB`), possibly showing only a part of a larger picture.
pub struct Canvas {
    pixels: *mut u32,
    /// Pixels per row in memory.
    stride: i32,
    bounds: Rect,
    clip: Rect,
}

pub fn mix(over: u32, under: u32, alpha: u32) -> u32 {
    // Two channels at a time; 256 steps are enough for the eye.
    let a = alpha + (alpha >> 7);
    let blend = |mask: u32| {
        (((over & mask) as u64 * a as u64 + (under & mask) as u64 * (256 - a) as u64) >> 8) as u32
            & mask
    };
    blend(0xFF_00FF) | blend(0x00_FF00)
}

#[inline]
fn darken(under: u32, alpha: u32) -> u32 {
    let a = alpha.min(255);
    let keep = 256 - (a + (a >> 7));
    let rb = (((under & 0xFF_00FF) * keep) >> 8) & 0xFF_00FF;
    let g = (((under & 0x00_FF00) * keep) >> 8) & 0x00_FF00;
    rb | g
}

fn abs_f32(x: f32) -> f32 {
    if x < 0.0 { -x } else { x }
}

fn sqrt(x: f32) -> f32 {
    let result: f32;
    unsafe {
        #[cfg(target_arch = "aarch64")]
        core::arch::asm!("fsqrt {0:s}, {1:s}", out(vreg) result, in(vreg) x,
            options(pure, nomem, nostack));
        #[cfg(target_arch = "x86_64")]
        core::arch::asm!("sqrtss {0}, {1}", out(xmm_reg) result, in(xmm_reg) x,
            options(pure, nomem, nostack));
    }
    result
}

impl Canvas {
    /// # Safety
    /// `pixels` must be valid for `area.w * area.h` pixels while the canvas is used. Its
    /// first pixel is drawn at `(area.x, area.y)`.
    pub unsafe fn new(pixels: *mut u32, area: Rect) -> Self {
        Self {
            pixels,
            stride: area.w,
            bounds: area,
            clip: area,
        }
    }

    pub fn clip(&self) -> Rect {
        self.clip
    }

    /// Limits drawing to a part of the canvas. Returns the previous limit.
    pub fn set_clip(&mut self, clip: Rect) -> Rect {
        core::mem::replace(&mut self.clip, clip.intersect(self.bounds))
    }

    /// The part of row `y` from `x0` to `x1` that may be drawn, and where it starts.
    fn row(&mut self, x0: i32, x1: i32, y: i32) -> (i32, &mut [u32]) {
        let (x0, x1) = (x0.max(self.clip.x), x1.min(self.clip.right()));
        if y < self.clip.y || y >= self.clip.bottom() || x0 >= x1 {
            return (x0, &mut []);
        }
        let at = (y - self.bounds.y) as usize * self.stride as usize + (x0 - self.bounds.x) as usize;
        // Inside the bounds, because the clip always is.
        (x0, unsafe { core::slice::from_raw_parts_mut(self.pixels.add(at), (x1 - x0) as usize) })
    }

    fn blend(&mut self, x: i32, y: i32, color: u32, alpha: u32) {
        if let (_, [p]) = self.row(x, x + 1, y) {
            *p = mix(color, *p, alpha);
        }
    }

    pub fn fill(&mut self, r: Rect, color: u32) {
        let r = r.intersect(self.clip);
        for y in r.y..r.bottom() {
            self.row(r.x, r.right(), y).1.fill(color);
        }
    }

    /// Copies rows from a picture of the given width. `source` returns pixel `(x, y)`'s
    /// row starting there; both count from the top left of `r`.
    pub fn copy<'a>(&mut self, r: Rect, mut source: impl FnMut(i32, i32, usize) -> &'a [u32]) {
        for y in r.y.max(self.clip.y)..r.bottom().min(self.clip.bottom()) {
            let (x, row) = self.row(r.x, r.right(), y);
            if !row.is_empty() {
                row.copy_from_slice(source(x - r.x, y - r.y, row.len()));
            }
        }
    }

    /// Draws `color` where a picture of coverage, one byte per pixel, says so.
    pub fn mask(&mut self, r: Rect, coverage: &[u8], color: u32) {
        if r.is_empty() {
            return;
        }
        for (y, line) in (r.y..r.bottom()).zip(coverage.chunks_exact(r.w as usize)) {
            let (start, pixels) = self.row(r.x, r.right(), y);
            for (p, a) in pixels.iter_mut().zip(line.iter().skip((start - r.x) as usize)) {
                if *a > 0 {
                    *p = mix(color, *p, *a as u32);
                }
            }
        }
    }

    /// Draws a picture of `w` x `h` pixels (`0xAARRGGBB`), stretched to fill `r`.
    pub fn picture(&mut self, r: Rect, pixels: &[u32], w: i32, h: i32) {
        if r.is_empty() || w <= 0 || h <= 0 || (pixels.len() as i64) < (w as i64 * h as i64) {
            return;
        }
        // Where a quarter and three quarters of each pixel fall in the picture.
        let at = |i: i32, part: i64, from: i32, to: i32| ((i as i64 * 4 + part) * from as i64 / (to as i64 * 4)) as usize;
        let seen = r.x.max(self.clip.x)..r.right().min(self.clip.right());
        // The same in each row.
        let columns: Vec<(u32, u32)> = seen.map(|x| (at(x - r.x, 1, w, r.w) as u32, at(x - r.x, 3, w, r.w) as u32)).collect();
        for y in r.y.max(self.clip.y)..r.bottom().min(self.clip.bottom()) {
            let rows = [1, 3].map(|part| &pixels[at(y - r.y, part, h, r.h) * w as usize..][..w as usize]);
            let (_, line) = self.row(r.x, r.right(), y);
            for ((a, b), p) in columns.iter().zip(line) {
                let (a, b) = (*a as usize, *b as usize);
                let color = if r.w == w && r.h == h {
                    rows[0][a]
                } else {
                    let half = |a: u32, b: u32| (a & b) + ((a ^ b) >> 1 & 0x7F7F_7F7F);
                    half(half(rows[0][a], rows[0][b]), half(rows[1][a], rows[1][b]))
                };
                *p = match color >> 24 {
                    255 => color & 0xFF_FFFF,
                    0 => *p,
                    alpha => mix(color, *p, alpha),
                };
            }
        }
    }

    /// Calls `f(x, y, coverage)` for the edge pixels of the four corners, and `span` for
    /// the full part of each row.
    fn rounded(&mut self, r: Rect, radius: i32, mut row: impl FnMut(&mut Self, i32, i32, i32, u32)) {
        if r.is_empty() {
            return;
        }
        let radius = radius.min(r.w / 2).min(r.h / 2).max(0);
        for y in r.y.max(self.clip.y)..r.bottom().min(self.clip.bottom()) {
            let from_edge = (y - r.y).min(r.bottom() - 1 - y);
            if from_edge >= radius {
                row(self, r.x, r.right(), y, 255);
                continue;
            }
            let dy = radius as f32 - from_edge as f32 - 0.5;
            for i in 0..radius {
                let dx = radius as f32 - i as f32 - 0.5;
                let inside = radius as f32 - sqrt(dx * dx + dy * dy) + 0.5;
                if inside >= 1.0 {
                    row(self, r.x + i, r.right() - i, y, 255);
                    break;
                }
                if inside > 0.0 {
                    let alpha = (inside * 255.0) as u32;
                    row(self, r.x + i, r.x + i + 1, y, alpha);
                    row(self, r.right() - 1 - i, r.right() - i, y, alpha);
                }
                if i == radius - 1 {
                    row(self, r.x + radius, r.right() - radius, y, 255);
                }
            }
        }
    }

    pub fn round(&mut self, r: Rect, radius: i32, color: u32) {
        self.round_alpha(r, radius, color, 255);
    }

    pub fn round_alpha(&mut self, r: Rect, radius: i32, color: u32, alpha: u32) {
        if r.is_empty() || alpha == 0 {
            return;
        }
        let alpha = alpha.min(255);
        self.rounded(r, radius, |c, x0, x1, y, coverage| {
            let a = coverage * alpha / 255;
            let row = c.row(x0, x1, y).1;
            if a == 255 {
                row.fill(color);
            } else if a > 0 {
                row.iter_mut().for_each(|p| *p = mix(color, *p, a));
            }
        });
    }

    /// Fades from `top` to `bottom`.
    pub fn round_gradient(&mut self, r: Rect, radius: i32, top: u32, bottom: u32) {
        self.rounded(r, radius, |c, x0, x1, y, coverage| {
            let color = mix(bottom, top, ((y - r.y) * 255 / r.h.max(1)) as u32);
            c.row(x0, x1, y).1.iter_mut().for_each(|p| *p = mix(color, *p, coverage));
        });
    }

    /// Masks the outside of the four rounded corners of `r` with `bg`.
    pub fn round_corners(&mut self, r: Rect, radius: i32, bg: u32) {
        if r.is_empty() || radius <= 0 {
            return;
        }
        let radius = radius.min(r.w / 2).min(r.h / 2);
        let y_max = self.clip.bottom();
        let y_min = self.clip.y;
        for j in 0..radius {
            let (yt, yb) = (r.y + j, r.bottom() - 1 - j);
            let show_t = yt >= y_min && yt < y_max;
            let show_b = yb >= y_min && yb < y_max && yb != yt;
            if !show_t && !show_b {
                continue;
            }
            let dy = radius as f32 - j as f32 - 0.5;
            for i in 0..radius {
                let dx = radius as f32 - i as f32 - 0.5;
                let inside = radius as f32 - sqrt(dx * dx + dy * dy) + 0.5;
                if inside >= 1.0 {
                    break;
                }
                let alpha = ((1.0 - inside.max(0.0)) * 255.0) as u32;
                if alpha > 0 {
                    for x in [r.x + i, r.right() - 1 - i] {
                        if show_t {
                            self.blend(x, yt, bg, alpha);
                        }
                        if show_b {
                            self.blend(x, yb, bg, alpha);
                        }
                    }
                }
            }
        }
    }

    /// A soft one-pixel light highlight along the top edge and upper corners of `r`.
    fn round_top_edge(&mut self, r: Rect, radius: i32, color: u32, alpha: u32) {
        if r.is_empty() || alpha == 0 {
            return;
        }
        let radius = radius.min(r.w / 2).min(r.h / 2).max(0);
        let alpha = alpha.min(255);
        let (_, top) = self.row(r.x + radius, r.right() - radius, r.y);
        top.iter_mut().for_each(|p| *p = mix(color, *p, alpha));
        let y0 = r.y.max(self.clip.y);
        let y1 = r.y.saturating_add(radius).min(self.clip.bottom());
        for y in y0..y1 {
            let j = y - r.y;
            let dy = radius as f32 - j as f32 - 0.5;
            let fade = (radius - j) as f32 / radius.max(1) as f32;
            for i in 0..radius {
                let dx = radius as f32 - i as f32 - 0.5;
                let d = sqrt(dx * dx + dy * dy) - (radius as f32 - 0.5);
                let a = ((1.0 - abs_f32(d)).max(0.0) * fade * alpha as f32) as u32;
                if a > 0 {
                    self.blend(r.x + i, y, color, a);
                    self.blend(r.right() - 1 - i, y, color, a);
                }
            }
        }
    }

    /// A soft drop shadow strictly outside `r`, fading to zero over `size` pixels.
    pub fn shadow(&mut self, r: Rect, radius: i32, size: i32, strength: u32) {
        if r.is_empty() || size <= 0 || strength == 0 {
            return;
        }
        let size = size.min(64);
        let strength = strength.min(255);
        let radius = radius.min(r.w / 2).min(r.h / 2).max(0);
        // Quadratic falloff table indexed by integer pixel distance outside `r`.
        let mut lut = [0u8; 65];
        let denom = (size as u32) * (size as u32);
        for d in 0..size as usize {
            let rem = (size - d as i32) as u32;
            lut[d] = (strength * rem * rem / denom) as u8;
        }
        let outer = r.inset(-size);
        let mid_x0 = r.x.saturating_add(radius);
        let mid_x1 = r.right().saturating_sub(radius);
        let mid_y0 = r.y.saturating_add(radius);
        let mid_y1 = r.bottom().saturating_sub(radius);
        let size_f = size as f32;
        let strength_f = strength as f32;
        let y_start = outer.y.max(self.clip.y);
        let y_end = outer.bottom().min(self.clip.bottom());
        for y in y_start..y_end {
            if y >= mid_y0 && y < mid_y1 {
                // Straight left and right strips: skip the interior and avoid sqrt.
                let (sx, left) = self.row(outer.x, r.x, y);
                for (i, p) in left.iter_mut().enumerate() {
                    let d = r.x.saturating_sub(sx.saturating_add(i as i32)).max(0) as usize;
                    let a = lut[d.min(size as usize)] as u32;
                    if a > 0 {
                        *p = darken(*p, a);
                    }
                }
                let (sx, right) = self.row(r.right(), outer.right(), y);
                for (i, p) in right.iter_mut().enumerate() {
                    let d = sx.saturating_add(i as i32).saturating_sub(r.right().saturating_sub(1)).max(0) as usize;
                    let a = lut[d.min(size as usize)] as u32;
                    if a > 0 {
                        *p = darken(*p, a);
                    }
                }
                continue;
            }
            // Top or bottom horizontal middle strip (no sqrt).
            if y < r.y || y >= r.bottom() {
                let d = if y < r.y { r.y - y } else { y - (r.bottom() - 1) } as usize;
                let a = lut[d.min(size as usize)] as u32;
                if a > 0 {
                    for p in self.row(mid_x0, mid_x1, y).1 {
                        *p = darken(*p, a);
                    }
                }
            }
            // Left and right corner bands.
            let dy = if y < mid_y0 {
                mid_y0 as f32 - y as f32 - 0.5
            } else {
                y as f32 - mid_y1 as f32 + 0.5
            };
            let dy2 = dy * dy;
            let (sx, left) = self.row(outer.x, mid_x0, y);
            for (i, p) in left.iter_mut().enumerate() {
                let dx = mid_x0 as f32 - (sx + i as i32) as f32 - 0.5;
                let dist = sqrt(dx * dx + dy2) - radius as f32 + 0.5;
                if dist > 0.0 && dist < size_f {
                    let t = 1.0 - dist / size_f;
                    let a = (strength_f * t * t) as u32;
                    if a > 0 {
                        *p = darken(*p, a);
                    }
                }
            }
            let (sx, right) = self.row(mid_x1, outer.right(), y);
            for (i, p) in right.iter_mut().enumerate() {
                let dx = (sx + i as i32) as f32 - mid_x1 as f32 + 0.5;
                let dist = sqrt(dx * dx + dy2) - radius as f32 + 0.5;
                if dist > 0.0 && dist < size_f {
                    let t = 1.0 - dist / size_f;
                    let a = (strength_f * t * t) as u32;
                    if a > 0 {
                        *p = darken(*p, a);
                    }
                }
            }
        }
    }

    /// An anti-aliased one-pixel line between two points.
    pub fn line(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, color: u32) {
        self.line_width(x0, y0, x1, y1, 1.0, color);
    }

    /// An anti-aliased line with round caps and the given pixel thickness.
    pub fn line_width(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, width: f32, color: u32) {
        if self.clip.is_empty() {
            return;
        }
        let width = width.clamp(0.5, 64.0);
        if x0 == x1 && abs_f32(width - 1.0) < 0.01 {
            let (ya, yb) = (y0.min(y1), y0.max(y1));
            return self.fill(Rect::new(x0, ya, 1, yb.saturating_sub(ya).saturating_add(1)), color);
        }
        if y0 == y1 && abs_f32(width - 1.0) < 0.01 {
            let (xa, xb) = (x0.min(x1), x0.max(x1));
            return self.fill(Rect::new(xa, y0, xb.saturating_sub(xa).saturating_add(1), 1), color);
        }
        let dx = (x1 as i64 - x0 as i64) as f32;
        let dy = (y1 as i64 - y0 as i64) as f32;
        let len2 = dx * dx + dy * dy;
        let hw = width * 0.5;
        let pad = (hw + 1.5) as i32;
        let min_x = x0.min(x1).saturating_sub(pad);
        let max_x = x0.max(x1).saturating_add(pad);
        let y_start = y0.min(y1).saturating_sub(pad).max(self.clip.y);
        let y_end = y0.max(y1).saturating_add(pad).saturating_add(1).min(self.clip.bottom());
        if y_start >= y_end || max_x < self.clip.x || min_x >= self.clip.right() {
            return;
        }
        let span_pad = if abs_f32(dy) > 0.001 {
            (hw + 1.5) * sqrt(len2) / abs_f32(dy)
        } else {
            (max_x - min_x) as f32
        };
        for y in y_start..y_end {
            let (xs, xe) = if abs_f32(dy) > 0.001 {
                let cx = x0 as f32 + (y as f32 - y0 as f32) * dx / dy;
                ((cx - span_pad) as i32 - 1, (cx + span_pad) as i32 + 2)
            } else {
                (min_x, max_x.saturating_add(1))
            };
            let (sx, pixels) = self.row(xs.max(min_x), xe.min(max_x.saturating_add(1)), y);
            let ry = y as f32 - y0 as f32;
            for (i, p) in pixels.iter_mut().enumerate() {
                let rx = (sx + i as i32) as f32 - x0 as f32;
                let t = if len2 > 0.0001 { ((rx * dx + ry * dy) / len2).clamp(0.0, 1.0) } else { 0.0 };
                let (px, py) = (t * dx - rx, t * dy - ry);
                let dist = sqrt(px * px + py * py);
                let a = ((hw + 0.5 - dist).clamp(0.0, 1.0) * 255.0) as u32;
                if a > 0 {
                    *p = mix(color, *p, a);
                }
            }
        }
    }

    /// A one pixel wide outline.
    pub fn outline(&mut self, r: Rect, radius: i32, color: u32) {
        if r.is_empty() {
            return;
        }
        let radius = radius.min(r.w / 2).min(r.h / 2).max(0);
        self.fill(Rect::new(r.x + radius, r.y, r.w - 2 * radius, 1), color);
        self.fill(Rect::new(r.x + radius, r.bottom() - 1, r.w - 2 * radius, 1), color);
        self.fill(Rect::new(r.x, r.y + radius, 1, r.h - 2 * radius), color);
        self.fill(Rect::new(r.right() - 1, r.y + radius, 1, r.h - 2 * radius), color);
        for j in 0..radius {
            for i in 0..radius {
                let (dx, dy) = ((radius - i) as f32 - 0.5, (radius - j) as f32 - 0.5);
                // Distance from the middle of the line.
                let d = sqrt(dx * dx + dy * dy) - (radius as f32 - 0.5);
                let alpha = ((1.0 - d.abs()).max(0.0) * 255.0) as u32;
                if alpha > 0 {
                    for x in [r.x + i, r.right() - 1 - i] {
                        for y in [r.y + j, r.bottom() - 1 - j] {
                            self.blend(x, y, color, alpha);
                        }
                    }
                }
            }
        }
    }

    pub fn circle(&mut self, x: i32, y: i32, radius: i32, color: u32) {
        self.round(Rect::new(x - radius, y - radius, 2 * radius, 2 * radius), radius, color);
    }

    /// Draws text with its top left corner at `(x, y)` and returns where it ends.
    pub fn text(&mut self, mut x: i32, y: i32, text: &str, font: Font, color: u32) -> i32 {
        font.each(text, |_, g| {
            let left = x + g.x;
            if left < self.clip.right() && left + g.w > self.clip.x && g.w > 0 {
                let top = y + g.y;
                for (row, line) in (top..top + g.h).zip(g.coverage.chunks_exact(g.w as usize)) {
                    let (start, pixels) = self.row(left, left + g.w, row);
                    let skipped = (start - left) as usize;
                    for (p, a) in pixels.iter_mut().zip(line.iter().skip(skipped)) {
                        if *a > 0 {
                            *p = mix(color, *p, *a as u32);
                        }
                    }
                }
            }
            x += g.advance;
            true
        });
        x
    }

    /// One line of text, vertically centered in `r` and cut off with `...` if too long.
    pub fn label(&mut self, r: Rect, text: &str, font: Font, color: u32) {
        let y = r.y + (r.h - font.height()) / 2;
        if font.width(text) <= r.w {
            self.text(r.x, y, text, font, color);
            return;
        }
        let end = font.fitting(text, r.w - font.width("..."));
        let x = self.text(r.x, y, &text[..end], font, color);
        self.text(x, y, "...", font, color);
    }

    pub fn centered(&mut self, r: Rect, text: &str, font: Font, color: u32) {
        let left = ((r.w - font.width(text)) / 2).max(0);
        self.label(Rect::new(r.x + left, r.y, r.w - left, r.h), text, font, color);
    }

    /// Fades from `left` to `right`.
    pub fn round_across(&mut self, r: Rect, radius: i32, left: u32, right: u32) {
        self.rounded(r, radius, |c, x0, x1, y, coverage| {
            let (start, line) = c.row(x0, x1, y);
            for (x, p) in (start..).zip(line) {
                let color = mix(right, left, ((x - r.x) * 255 / r.w.max(1)) as u32);
                *p = mix(color, *p, coverage);
            }
        });
    }

    /// Calls `f` for each pixel in the square `r` with the part of a picture of `size` x
    /// `size` pixels that it covers, as the numbers of these pixels.
    fn shrink(&mut self, r: Rect, size: usize, f: impl Fn(&mut dyn Iterator<Item = usize>, u32) -> u32) {
        if r.is_empty() || size == 0 {
            return;
        }
        let part = |i: i32, all: i32| {
            let (i, all) = (i as usize, all as usize);
            i * size / all..((i + 1) * size).div_ceil(all)
        };
        for y in r.y.max(self.clip.y)..r.bottom().min(self.clip.bottom()) {
            let rows = part(y - r.y, r.h);
            let (start, line) = self.row(r.x, r.right(), y);
            for (x, p) in (start - r.x..).zip(line) {
                let columns = part(x, r.w);
                *p = f(&mut rows.clone().flat_map(|y| columns.clone().map(move |x| y * size + x)), *p);
            }
        }
    }

    /// An icon of lines in the square `r`, in two colors.
    pub fn symbol(&mut self, r: Rect, name: &str, main: u32, accent: u32) {
        let Some(icon) = kit::icon(name) else { return };
        self.shrink(r, kit::ICON, |part, under| {
            let (mut sum, mut count) = ([0; 2], 0);
            for i in part {
                sum = [sum[0] + icon[2 * i] as u32, sum[1] + icon[2 * i + 1] as u32];
                count += 1;
            }
            mix(accent, mix(main, under, sum[0] / count), sum[1] / count)
        });
    }

    /// A picture of the kit with colors of its own, such as the logo.
    pub fn emblem(&mut self, r: Rect, name: &str, size: usize) {
        let Some(picture) = kit::find(name).filter(|p| p.len() == size * size * 4) else { return };
        self.shrink(r, size, |part, under| {
            let (mut sum, mut alpha, mut count) = ([0; 3], 0, 0);
            for i in part {
                let [b, g, r, a] = [0, 1, 2, 3].map(|k| picture[4 * i + k] as u32);
                sum = [sum[0] + r * a, sum[1] + g * a, sum[2] + b * a];
                alpha += a;
                count += 1;
            }
            let [r, g, b] = sum.map(|s| s / alpha.max(1));
            mix(r << 16 | g << 8 | b, under, alpha / count)
        });
    }

    /// The rings of the logo.
    pub fn mark(&mut self, r: Rect, theme: &Theme) {
        self.emblem(r, if theme.is_light() { "mark/light" } else { "mark/dark" }, kit::LOGO);
    }

    /// An app icon filling the square `r`.
    pub fn icon(&mut self, r: Rect, icon: Icon, theme: &Theme) {
        if r.is_empty() {
            return;
        }
        let radius = r.w * 14 / 52;
        if icon == Icon::Launcher {
            let logo = if theme.is_light() { "logo/light" } else { "logo/dark" };
            self.emblem(r, logo, kit::LOGO);
            return self.round_top_edge(r, radius, WHITE, 65);
        }
        let (top, bottom) = icon.colors();
        self.round_gradient(r, radius, top, bottom);
        self.round_top_edge(r, radius, WHITE, 90);
        let side = r.w * 30 / 52;
        let inner = Rect::new(r.x + (r.w - side) / 2, r.y + (r.h - side) / 2, side, side);
        let name = if icon == Icon::Videos { "film" } else { icon.symbol() };
        self.symbol(inner, name, WHITE, WHITE);
    }

    /// A screen with the sign for playing; the kit has none.
    pub fn film(&mut self, r: Rect, main: u32, accent: u32) {
        let screen = Rect::new(r.x, r.y + r.h / 8, r.w, r.h - r.h / 4);
        for i in 0..(r.w / 12).max(1) {
            self.outline(screen.inset(i), (r.w / 6 - i).max(0), main);
        }
        self.play_sign(Rect::new(r.x + r.w * 3 / 8, r.y + r.h * 5 / 16, r.w * 3 / 8, r.h * 3 / 8), accent);
    }

    /// A triangle that points to the right.
    pub fn play_sign(&mut self, r: Rect, color: u32) {
        for y in 0..r.h {
            let from_edge = y.min(r.h - 1 - y);
            self.fill(Rect::new(r.x, r.y + y, ((2 * from_edge + 1) * r.w / r.h).max(1), 1), color);
        }
    }

    /// A small colored tile with a white symbol, for lists.
    pub fn tile(&mut self, r: Rect, name: &str, (top, bottom): (u32, u32)) {
        self.round_gradient(r, r.w * 14 / 52, top, bottom);
        let side = r.w * 34 / 52;
        let inner = Rect::new(r.x + (r.w - side) / 2, r.y + (r.h - side) / 2, side, side);
        self.symbol(inner, name, WHITE, WHITE);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    Launcher,
    Files,
    Editor,
    Terminal,
    Calculator,
    Activity,
    Settings,
    Browser,
    Music,
    Videos,
    Pictures,
    Archive,
    Pdf,
}

impl Icon {
    const fn colors(self) -> (u32, u32) {
        match self {
            Icon::Launcher | Icon::Files => (0x60_A5FA, 0x25_63EB),
            Icon::Editor => (0xFB_BF24, 0xD9_7706),
            Icon::Terminal => (0x33_4155, 0x0F_172A),
            Icon::Calculator => (0xFB_923C, 0xEA_580C),
            Icon::Activity => (0x34_D399, 0x05_9669),
            Icon::Settings => (0x94_A3B8, 0x47_5569),
            Icon::Browser => (0x22_D3EE, 0x02_84C7),
            Icon::Music => (0xFB_7185, 0xE1_1D48),
            Icon::Videos => (0xA7_8BFA, 0x6D_28D9),
            Icon::Pictures => (0x2D_D4BF, 0x0D_9488),
            Icon::Archive => (0xD6_9E5A, 0x85_4D0E),
            Icon::Pdf => (0xF8_7171, 0xDC_2626),
        }
    }

    const fn symbol(self) -> &'static str {
        match self {
            Icon::Launcher => "app-grid",
            Icon::Files => "files",
            Icon::Editor => "editor",
            Icon::Terminal => "terminal",
            Icon::Calculator => "calculator",
            Icon::Activity => "activity",
            Icon::Browser => "browser",
            Icon::Music => "music",
            Icon::Videos => "videos",
            Icon::Settings => "settings",
            Icon::Pictures => "pictures",
            Icon::Archive => "archive",
            Icon::Pdf => "document",
        }
    }
}
