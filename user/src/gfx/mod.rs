//! Drawing into memory: shapes with smooth edges, text and icons.

mod aa_font;
pub mod theme;

use aa_font::{AaGlyph, HD_ATLAS, HD_GLYPHS, UI_ATLAS, UI_GLYPHS};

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
        self.x + self.w
    }

    pub const fn bottom(self) -> i32 {
        self.y + self.h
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
        let w = self.right().min(o.right()) - x;
        let h = self.bottom().min(o.bottom()) - y;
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
        Rect::new(x, y, self.right().max(o.right()) - x, self.bottom().max(o.bottom()) - y)
    }

    /// Smaller by `d` on every side; larger if negative.
    pub const fn inset(self, d: i32) -> Rect {
        Rect::new(self.x + d, self.y + d, self.w - 2 * d, self.h - 2 * d)
    }

    pub const fn moved(self, dx: i32, dy: i32) -> Rect {
        Rect::new(self.x + dx, self.y + dy, self.w, self.h)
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
    Ui,
    Title,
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
            Font::Ui => aa_font::UI_LINE_H as i32,
            Font::Title => aa_font::HD_LINE_H as i32,
            Font::Mono => MONO_H,
        }
    }

    /// Coverage, width, height and advance of a character. Unknown ones show as `?`.
    fn glyph(self, c: char) -> (&'static [u8], i32, i32, i32) {
        let index = if (' '..='~').contains(&c) { c } else { '?' } as usize - 32;
        let (glyphs, atlas): (&[AaGlyph; 95], &'static [u8]) = match self {
            Font::Ui => (&UI_GLYPHS, &UI_ATLAS),
            Font::Title => (&HD_GLYPHS, &HD_ATLAS),
            Font::Mono => {
                let size = (MONO_W * MONO_H) as usize;
                return (&MONO_FONT[index * size..][..size], MONO_W, MONO_H, MONO_W);
            }
        };
        let g = glyphs[index];
        (&atlas[g.offset..][..(g.w * g.h) as usize], g.w as i32, g.h as i32, g.adv as i32)
    }

    pub fn width(self, text: &str) -> i32 {
        text.chars().map(|c| self.glyph(c).3).sum()
    }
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

fn sqrt(x: f32) -> f32 {
    let result: f32;
    unsafe {
        core::arch::asm!("fsqrt {0:s}, {1:s}", out(vreg) result, in(vreg) x,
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
        for (y, line) in (r.y..r.bottom()).zip(coverage.chunks_exact(r.w.max(1) as usize)) {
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
        if r.is_empty() || w <= 0 || h <= 0 || pixels.len() < (w * h) as usize {
            return;
        }
        // Where a quarter and three quarters of each pixel fall in the picture.
        let at = |i: i32, part: i64, from: i32, to: i32| ((i as i64 * 4 + part) * from as i64 / (to as i64 * 4)) as usize;
        for y in r.y.max(self.clip.y)..r.bottom().min(self.clip.bottom()) {
            let rows = [1, 3].map(|part| &pixels[at(y - r.y, part, h, r.h) * w as usize..][..w as usize]);
            let (start, line) = self.row(r.x, r.right(), y);
            for (x, p) in (start - r.x..).zip(line) {
                let (a, b) = (at(x, 1, w, r.w), at(x, 3, w, r.w));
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
        self.rounded(r, radius, |c, x0, x1, y, coverage| {
            let a = coverage * alpha / 255;
            let row = c.row(x0, x1, y).1;
            if a == 255 {
                row.fill(color);
            } else {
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

    /// A one pixel wide outline.
    pub fn outline(&mut self, r: Rect, radius: i32, color: u32) {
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
        for c in text.chars() {
            let (coverage, w, h, advance) = font.glyph(c);
            if x < self.clip.right() && x + w > self.clip.x {
                for (row, line) in (y..y + h).zip(coverage.chunks_exact(w as usize)) {
                    let (start, pixels) = self.row(x, x + w, row);
                    let skipped = (start - x) as usize;
                    for (p, a) in pixels.iter_mut().zip(line.iter().skip(skipped)) {
                        if *a > 0 {
                            *p = mix(color, *p, *a as u32);
                        }
                    }
                }
            }
            x += advance;
        }
        x
    }

    /// One line of text, vertically centered in `r` and cut off with `...` if too long.
    pub fn label(&mut self, r: Rect, text: &str, font: Font, color: u32) {
        let y = r.y + (r.h - font.height()) / 2;
        if font.width(text) <= r.w {
            self.text(r.x, y, text, font, color);
            return;
        }
        let mut room = r.w - font.width("...");
        let mut end = 0;
        for (i, c) in text.char_indices() {
            room -= font.glyph(c).3;
            if room < 0 {
                break;
            }
            end = i + c.len_utf8();
        }
        let x = self.text(r.x, y, &text[..end], font, color);
        self.text(x, y, "...", font, color);
    }

    pub fn centered(&mut self, r: Rect, text: &str, font: Font, color: u32) {
        let left = ((r.w - font.width(text)) / 2).max(0);
        self.label(Rect::new(r.x + left, r.y, r.w - left, r.h), text, font, color);
    }

    /// An app icon filling the square `r`.
    pub fn icon(&mut self, r: Rect, icon: Icon) {
        let (top, bottom) = icon.colors();
        self.round_gradient(r, r.w * 14 / 52, top, bottom);
        // Drawn on a 52 x 52 grid.
        let at = |x: i32, y: i32, w: i32, h: i32| {
            let s = |v: i32| v * r.w / 52;
            Rect::new(r.x + s(x), r.y + s(y), (s(x + w) - s(x)).max(1), (s(y + h) - s(y)).max(1))
        };
        match icon {
            Icon::Launcher => {
                for (x, y) in [(14, 14), (28, 14), (14, 28), (28, 28)] {
                    self.round(at(x, y, 10, 10), 2, WHITE);
                }
            }
            Icon::Editor => {
                self.round(at(15, 13, 22, 26), 3, WHITE);
                for (y, w) in [(20, 14), (25, 14), (30, 9)] {
                    self.fill(at(19, y, w, 2), bottom);
                }
            }
            Icon::Files => {
                self.round(at(13, 16, 12, 8), 2, WHITE);
                self.round(at(13, 20, 26, 17), 3, WHITE);
            }
            Icon::Browser => {
                self.round(at(13, 13, 26, 26), 13 * r.w / 52, WHITE);
                self.round(at(16, 16, 20, 20), 10 * r.w / 52, bottom);
                self.round(at(21, 13, 10, 26), 5 * r.w / 52, WHITE);
                self.round(at(23, 16, 6, 20), 3 * r.w / 52, bottom);
                self.fill(at(15, 25, 22, 2), WHITE);
            }
            Icon::Music => {
                self.fill(at(20, 14, 16, 5), WHITE);
                self.fill(at(20, 14, 3, 20), WHITE);
                self.fill(at(33, 14, 3, 17), WHITE);
                self.round(at(14, 30, 9, 8), 4 * r.w / 52, WHITE);
                self.round(at(27, 27, 9, 8), 4 * r.w / 52, WHITE);
            }
            Icon::Terminal => {
                for i in 0..6 {
                    self.fill(at(14 + i, 18 + i, 3, 2), 0x34_D399);
                    self.fill(at(14 + i, 29 - i, 3, 2), 0x34_D399);
                }
                self.fill(at(26, 32, 12, 3), 0x34_D399);
            }
            Icon::Activity => {
                self.fill(at(15, 28, 5, 9), WHITE);
                self.fill(at(24, 15, 5, 22), WHITE);
                self.fill(at(33, 22, 5, 15), WHITE);
            }
            Icon::Settings => {
                self.round(at(15, 15, 22, 22), 11 * r.w / 52, WHITE);
                self.round(at(22, 22, 8, 8), 4 * r.w / 52, bottom);
            }
            Icon::Calculator => {
                self.round(at(15, 13, 22, 26), 3, WHITE);
                self.fill(at(19, 17, 14, 5), bottom);
                for (x, y) in [(19, 25), (28, 25), (19, 32), (28, 32)] {
                    self.fill(at(x, y, 5, 4), bottom);
                }
            }
        }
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
}

impl Icon {
    const fn colors(self) -> (u32, u32) {
        match self {
            Icon::Launcher => (0x0E_A5E9, 0x63_66F1),
            Icon::Files => (0x38_BDF8, 0x02_84C7),
            Icon::Editor => (0xFB_BF24, 0xD9_7706),
            Icon::Terminal => (0x33_4155, 0x0F_172A),
            Icon::Calculator => (0xFB_923C, 0xEA_580C),
            Icon::Activity => (0x34_D399, 0x05_9669),
            Icon::Browser => (0x2D_D4BF, 0x0D_9488),
            Icon::Music => (0xF4_72B6, 0xDB_2777),
            Icon::Settings => (0x64_748B, 0x47_5569),
        }
    }
}
