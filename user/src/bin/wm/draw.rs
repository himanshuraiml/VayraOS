//! Drawing helpers used by the window server until `gfx` gains `Font::Small`,
//! `Font::Strong`, `Font::Huge`, `theme.line`, and `Canvas::shadow`.
//!
//! Keep these local to `wm` so they can be replaced cleanly after merging.

use alloc::vec;
use alloc::vec::Vec;

use vayra_user::gfx::theme::Theme;
use vayra_user::gfx::{mix, Canvas, Font, Rect, WHITE};

/// Maximum duration for panel and notice motion, in milliseconds.
pub const MOTION_MS: u64 = 160;
/// Frame step while a motion is running (~60 fps).
pub const FRAME_MS: u64 = 16;

/// Short ease-out animation for opening panels and notices. When done it stops,
/// so nothing keeps waking the CPU.
#[derive(Default, Clone, Copy)]
pub struct Motion {
    started: u64,
    active: bool,
}

impl Motion {
    pub fn start(&mut self, now: u64) {
        self.started = now;
        self.active = true;
    }

    pub fn stop(&mut self) {
        self.active = false;
    }

    pub fn is_active(&self) -> bool {
        self.active
    }

    /// Ease-out cubic progress from 0 to 255. Returns 255 once finished.
    pub fn progress(&self, now: u64) -> u32 {
        if !self.active {
            return 255;
        }
        let elapsed = now.saturating_sub(self.started);
        if elapsed >= MOTION_MS {
            return 255;
        }
        let t = (elapsed * 256 / MOTION_MS) as u64;
        let inv = 256 - t;
        (256 - ((inv * inv * inv) >> 16)).min(255) as u32
    }

    /// Ends the motion once its duration has elapsed. Returns `true` if still running.
    pub fn tick(&mut self, now: u64) -> bool {
        if self.active && now.saturating_sub(self.started) >= MOTION_MS {
            self.active = false;
        }
        self.active
    }
}

/// Subtle 1 px hairline color derived from the theme (replaces `theme.line`).
pub fn line_color(t: &Theme) -> u32 {
    if t.is_light() {
        mix(0x00_0000, t.window, 24)
    } else {
        mix(WHITE, t.window, 24)
    }
}

/// Slightly stronger hairline for a focused window frame.
pub fn focused_line(t: &Theme) -> u32 {
    if t.is_light() {
        mix(0x00_0000, t.window, 38)
    } else {
        mix(WHITE, t.window, 36)
    }
}

/// Readable ink color on top of a filled `theme.accent` shape.
pub fn on_accent(t: &Theme) -> u32 {
    let r = (t.accent >> 16) & 0xFF;
    let g = (t.accent >> 8) & 0xFF;
    let b = t.accent & 0xFF;
    // Perceived luminance (BT.601 integer approximation).
    if r * 299 + g * 587 + b * 114 > 150_000 { 0x0F_172A } else { WHITE }
}

/// Soft ground for hovered items in bars, menus and lists.
pub fn hover_fill(t: &Theme, base: u32) -> u32 {
    if t.is_light() {
        mix(0x00_0000, base, 18)
    } else {
        mix(WHITE, base, 24)
    }
}

/// Slightly darker or lighter tint for frosted card surfaces inside a glass panel.
pub fn glass_card(t: &Theme) -> (u32, u32) {
    if t.is_light() {
        (t.card, 195)
    } else {
        (mix(WHITE, t.card, 12), 185)
    }
}

/// Small blurred copy of the wallpaper (1/8 size), made once when the wallpaper changes.
#[derive(Default)]
pub struct BlurWall {
    full_w: i32,
    full_h: i32,
    w: i32,
    h: i32,
    pixels: Vec<u32>,
}

impl BlurWall {
    pub fn is_empty(&self) -> bool {
        self.pixels.is_empty()
    }

    pub fn build(wall: &[u32], full_w: i32, full_h: i32) -> Self {
        if wall.is_empty() || full_w <= 0 || full_h <= 0 {
            return Self::default();
        }
        let expected = (full_w as usize).saturating_mul(full_h as usize);
        if wall.len() < expected {
            return Self::default();
        }
        let bw = (full_w + 7) / 8;
        let bh = (full_h + 7) / 8;
        let mut src = vec![0u32; (bw * bh) as usize];
        for by in 0..bh {
            let y0 = by * 8;
            let y1 = (y0 + 8).min(full_h);
            for bx in 0..bw {
                let x0 = bx * 8;
                let x1 = (x0 + 8).min(full_w);
                let (mut r, mut g, mut b, mut count) = (0u32, 0u32, 0u32, 0u32);
                for y in y0..y1 {
                    let row = &wall[y as usize * full_w as usize..];
                    for x in x0..x1 {
                        let px = row[x as usize];
                        r += (px >> 16) & 0xFF;
                        g += (px >> 8) & 0xFF;
                        b += px & 0xFF;
                        count += 1;
                    }
                }
                let c = count.max(1);
                src[(by * bw + bx) as usize] = ((r / c) << 16) | ((g / c) << 8) | (b / c);
            }
        }
        let mut tmp = vec![0u32; src.len()];
        // Three separable box passes approximate a smooth Gaussian blur.
        for _ in 0..3 {
            box_blur_h(&src, &mut tmp, bw as usize, bh as usize, 3);
            box_blur_v(&tmp, &mut src, bw as usize, bh as usize, 3);
        }
        Self { full_w, full_h, w: bw, h: bh, pixels: src }
    }

    /// Bilinearly sampled color at absolute screen coordinates `(sx, sy)`.
    /// Pure function of `(sx, sy)` so tile boundaries are invisible.
    #[inline]
    pub fn sample(&self, sx: i32, sy: i32) -> u32 {
        let bw = self.w;
        let bh = self.h;
        let fw = self.full_w.max(1) as i64;
        let fh = self.full_h.max(1) as i64;
        let max_fx = (bw - 1).max(0) as i64 * 256;
        let max_fy = (bh - 1).max(0) as i64 * 256;
        let fx = (((sx as i64 * 256 + 128) * bw as i64) / fw - 128).clamp(0, max_fx);
        let fy = (((sy as i64 * 256 + 128) * bh as i64) / fh - 128).clamp(0, max_fy);
        let x0 = (fx >> 8) as usize;
        let y0 = (fy >> 8) as usize;
        let x1 = (x0 + 1).min((bw - 1) as usize);
        let y1 = (y0 + 1).min((bh - 1) as usize);
        let tx = (fx & 0xFF) as u32;
        let ty = (fy & 0xFF) as u32;
        let stride = bw as usize;
        let p00 = self.pixels[y0 * stride + x0];
        let p10 = self.pixels[y0 * stride + x1];
        let p01 = self.pixels[y1 * stride + x0];
        let p11 = self.pixels[y1 * stride + x1];
        let top = mix(p10, p00, tx);
        let bot = mix(p11, p01, tx);
        mix(bot, top, ty)
    }
}

fn box_blur_h(src: &[u32], dst: &mut [u32], w: usize, h: usize, radius: usize) {
    if w == 0 || h == 0 {
        return;
    }
    let span = (2 * radius + 1) as u32;
    for y in 0..h {
        let row = y * w;
        for x in 0..w {
            let (mut r, mut g, mut b) = (0u32, 0u32, 0u32);
            for k in 0..=2 * radius {
                let sx = (x + k).saturating_sub(radius).min(w - 1);
                let px = src[row + sx];
                r += (px >> 16) & 0xFF;
                g += (px >> 8) & 0xFF;
                b += px & 0xFF;
            }
            dst[row + x] = ((r / span) << 16) | ((g / span) << 8) | (b / span);
        }
    }
}

fn box_blur_v(src: &[u32], dst: &mut [u32], w: usize, h: usize, radius: usize) {
    if w == 0 || h == 0 {
        return;
    }
    let span = (2 * radius + 1) as u32;
    for y in 0..h {
        for x in 0..w {
            let (mut r, mut g, mut b) = (0u32, 0u32, 0u32);
            for k in 0..=2 * radius {
                let sy = (y + k).saturating_sub(radius).min(h - 1);
                let px = src[sy * w + x];
                r += (px >> 16) & 0xFF;
                g += (px >> 8) & 0xFF;
                b += px & 0xFF;
            }
            dst[y * w + x] = ((r / span) << 16) | ((g / span) << 8) | (b / span);
        }
    }
}

/// Fills a rectangle directly with the blurred wallpaper tinted by `tint` at `tint_alpha`.
/// Falls back to solid `tint` when there is no wallpaper.
pub fn frost_rect(blur: &BlurWall, tile: &mut [u32], part: Rect, clip: Rect, r: Rect, tint: u32, tint_alpha: u32) {
    let hit = r.intersect(clip).intersect(part);
    if hit.is_empty() {
        return;
    }
    let has_blur = !blur.is_empty();
    let stride = part.w as usize;
    for y in hit.y..hit.bottom() {
        let row = (y - part.y) as usize * stride;
        for x in hit.x..hit.right() {
            tile[row + (x - part.x) as usize] = if has_blur {
                mix(tint, blur.sample(x, y), tint_alpha)
            } else {
                tint
            };
        }
    }
}

/// Draws a frosted rounded rectangle over the current tile buffer.
/// Without a wallpaper it draws solid `tint`. `opacity` (0..=255) fades the whole shape.
#[allow(clippy::too_many_arguments)]
pub fn frost_round(
    blur: &BlurWall,
    tile: &mut [u32],
    part: Rect,
    clip: Rect,
    r: Rect,
    radius: i32,
    tint: u32,
    tint_alpha: u32,
    opacity: u32,
) {
    let clip = clip.intersect(part);
    let hit = r.intersect(clip);
    if hit.is_empty() || opacity == 0 {
        return;
    }
    let rad = radius.min(r.w / 2).min(r.h / 2).max(0);
    let has_blur = !blur.is_empty();
    let stride = part.w as usize;
    for y in hit.y..hit.bottom() {
        let from_edge = (y - r.y).min(r.bottom() - 1 - y);
        let row = (y - part.y) as usize * stride;
        if from_edge >= rad {
            for x in hit.x..hit.right() {
                let col = row + (x - part.x) as usize;
                let fp = if has_blur { mix(tint, blur.sample(x, y), tint_alpha) } else { tint };
                tile[col] = if opacity >= 255 { fp } else { mix(fp, tile[col], opacity) };
            }
            continue;
        }
        let dy = rad as f32 - from_edge as f32 - 0.5;
        for x in hit.x..hit.right() {
            let from_side = (x - r.x).min(r.right() - 1 - x);
            let cov = if from_side >= rad {
                255
            } else {
                let dx = rad as f32 - from_side as f32 - 0.5;
                let inside = rad as f32 - sqrt(dx * dx + dy * dy) + 0.5;
                if inside <= 0.0 {
                    continue;
                }
                if inside >= 1.0 { 255 } else { (inside * 255.0) as u32 }
            };
            let a = cov * opacity / 255;
            if a == 0 {
                continue;
            }
            let col = row + (x - part.x) as usize;
            let fp = if has_blur { mix(tint, blur.sample(x, y), tint_alpha) } else { tint };
            tile[col] = if a >= 255 { fp } else { mix(fp, tile[col], a) };
        }
    }
}

/// Bounding rectangle covering a shadow drawn with `spread` and `offset_y`.
pub fn shadow_bounds(r: Rect, spread: i32, offset_y: i32) -> Rect {
    r.union(r.moved(0, offset_y).inset(-spread))
}

/// Draws a soft rounded shadow strictly outside `r` (replaces `Canvas::shadow`).
/// Skipping the interior lets translucent frosted panels keep clean glass edges.
pub fn shadow(
    tile: &mut [u32],
    part: Rect,
    clip: Rect,
    r: Rect,
    radius: i32,
    spread: i32,
    offset_y: i32,
    peak_alpha: u32,
) {
    if spread <= 0 || peak_alpha == 0 || r.is_empty() {
        return;
    }
    let rad = radius.min(r.w / 2).min(r.h / 2).max(0);
    let sr = r.moved(0, offset_y);
    let hit = sr.inset(-spread).intersect(clip).intersect(part);
    if hit.is_empty() {
        return;
    }
    let stride = part.w as usize;
    let sq = (spread * spread) as f32;
    let ox0 = r.x + rad;
    let ox1 = r.right() - rad;
    let oy0 = r.y + rad;
    let oy1 = r.bottom() - rad;
    let sx0 = sr.x + rad;
    let sx1 = sr.right() - rad;
    let sy0 = sr.y + rad;
    let sy1 = sr.bottom() - rad;
    for y in hit.y..hit.bottom() {
        let row = (y - part.y) as usize * stride;
        let oqy = if y < oy0 { oy0 - y } else if y >= oy1 { y - oy1 + 1 } else { 0 };
        let sqy = if y < sy0 { sy0 - y } else if y >= sy1 { y - sy1 + 1 } else { 0 };
        for x in hit.x..hit.right() {
            // Skip strictly inside the casting rounded rectangle.
            let oqx = if x < ox0 { ox0 - x } else if x >= ox1 { x - ox1 + 1 } else { 0 };
            if oqx == 0 && oqy == 0 {
                continue;
            }
            if oqx < rad && oqy < rad {
                let d_in = if oqx == 0 {
                    oqy as f32
                } else if oqy == 0 {
                    oqx as f32
                } else {
                    sqrt((oqx * oqx + oqy * oqy) as f32)
                };
                if d_in <= rad as f32 - 0.5 {
                    continue;
                }
            }
            let sqx = if x < sx0 { sx0 - x } else if x >= sx1 { x - sx1 + 1 } else { 0 };
            let dist = if sqx == 0 && sqy == 0 {
                0.0
            } else if sqx == 0 {
                (sqy - rad).max(0) as f32
            } else if sqy == 0 {
                (sqx - rad).max(0) as f32
            } else {
                (sqrt((sqx * sqx + sqy * sqy) as f32) - rad as f32).max(0.0)
            };
            if dist >= spread as f32 {
                continue;
            }
            let rem = spread as f32 - dist;
            let a = (peak_alpha as f32 * (rem * rem) / sq) as u32;
            if a > 0 {
                let col = row + (x - part.x) as usize;
                tile[col] = mix(0, tile[col], a.min(255));
            }
        }
    }
}

/// Draws window content into `tile` with anti-aliased bottom rounded corners and a subtle
/// 1 px hairline around all four corners, leaving background and shadow untouched outside.
#[allow(clippy::too_many_arguments)]
pub fn mask_lower_corners(
    tile: &mut [u32],
    part: Rect,
    clip: Rect,
    f: Rect,
    area: Rect,
    radius: i32,
    pixels: *const u32,
    drawn: (i32, i32),
    fallback: u32,
    line: u32,
) {
    let rad = radius.min(f.w / 2).min(f.h / 2).max(0);
    let inner_rad = (rad - 1).max(0) as f32;
    let strip = Rect::new(f.x, f.bottom() - rad, f.w, rad).intersect(clip).intersect(part);
    if strip.is_empty() {
        return;
    }
    let (cw, ch) = drawn;
    let stride = part.w as usize;
    let x_mid_l = f.x + rad;
    let x_mid_r = f.right() - rad;
    for y in strip.y..strip.bottom() {
        let row = (y - part.y) as usize * stride;
        let from_bot = f.bottom() - 1 - y;
        let dy = rad as f32 - from_bot as f32 - 0.5;
        let in_content_y = y >= area.y && y < area.bottom() && (y - area.y) < ch;
        let src_row = if in_content_y && !pixels.is_null() {
            Some(unsafe { core::slice::from_raw_parts(pixels.add((y - area.y) as usize * cw as usize), cw.max(0) as usize) })
        } else {
            None
        };
        // Fast copy for the straight middle span between the two lower corners.
        let ml = x_mid_l.max(strip.x);
        let mr = x_mid_r.min(strip.right());
        if ml < mr {
            let is_bottom_edge = from_bot == 0;
            for x in ml..mr {
                let col = row + (x - part.x) as usize;
                tile[col] = if is_bottom_edge {
                    line
                } else if let Some(sr) = src_row {
                    let sx = x - area.x;
                    if sx >= 0 && sx < cw { sr[sx as usize] & 0xFF_FFFF } else { fallback }
                } else {
                    fallback
                };
            }
        }
        // Left and right rounded corners.
        for range in [strip.x..ml, mr.max(strip.x)..strip.right()] {
            for x in range {
                let from_side = (x - f.x).min(f.right() - 1 - x);
                let dx = rad as f32 - from_side as f32 - 0.5;
                let dist = sqrt(dx * dx + dy * dy);
                let out_cov = (rad as f32 - dist + 0.5).clamp(0.0, 1.0);
                if out_cov <= 0.0 {
                    continue;
                }
                let col = row + (x - part.x) as usize;
                let in_cov = (inner_rad - dist + 0.5).clamp(0.0, 1.0);
                if in_cov > 0.0 {
                    let src_px = match src_row {
                        Some(sr) if x >= area.x && x < area.right() && (x - area.x) < cw => {
                            sr[(x - area.x) as usize] & 0xFF_FFFF
                        }
                        _ => fallback,
                    };
                    tile[col] = mix(src_px, tile[col], (in_cov * 255.0) as u32);
                }
                // Hairline ring along the rounded edge.
                let ring = (1.0 - (dist - (rad as f32 - 0.5)).abs()).clamp(0.0, 1.0);
                if ring > 0.0 {
                    tile[col] = mix(line, tile[col], (ring * 255.0) as u32);
                }
            }
        }
    }
}

/// Builds 8-bit brightness and night-light lookup tables.
/// Returns `(is_identity, r_lut, g_lut, b_lut)`.
pub fn build_luts(brightness: i32, night_light: bool) -> (bool, [u8; 256], [u8; 256], [u8; 256]) {
    let b = brightness.clamp(30, 100) as u32;
    let identity = b == 100 && !night_light;
    let (mr, mg, mb) = if night_light { (255u32, 219u32, 173u32) } else { (255, 255, 255) };
    let mut lr = [0u8; 256];
    let mut lg = [0u8; 256];
    let mut lb = [0u8; 256];
    for v in 0..256u32 {
        lr[v as usize] = ((v * b * mr + 12750) / 25500).min(255) as u8;
        lg[v as usize] = ((v * b * mg + 12750) / 25500).min(255) as u8;
        lb[v as usize] = ((v * b * mb + 12750) / 25500).min(255) as u8;
    }
    (identity, lr, lg, lb)
}

/// Draws a white-on-black coverage mask of `text` rendered with `font`.
fn rasterize(text: &str, font: Font, max_w: i32) -> Option<(i32, i32, Vec<u8>)> {
    if text.is_empty() || max_w <= 0 {
        return None;
    }
    let w = font.width(text).clamp(0, max_w);
    let h = font.height();
    if w <= 0 || h <= 0 || w > 512 || h > 64 {
        return None;
    }
    let mut buf = vec![0u32; (w * h) as usize];
    let mut scratch = unsafe { Canvas::new(buf.as_mut_ptr(), Rect::new(0, 0, w, h)) };
    scratch.text(0, 0, text, font, WHITE);
    let cov = buf.into_iter().map(|p| (p & 0xFF) as u8).collect();
    Some((w, h, cov))
}

/// Slightly bolder `Font::Ui` text (replaces `Font::Strong`).
pub fn strong_text(c: &mut Canvas, x: i32, y: i32, text: &str, color: u32) -> i32 {
    let w = Font::Ui.width(text);
    let h = Font::Ui.height();
    let dst = Rect::new(x, y, w + 1, h);
    if !dst.intersect(c.clip()).is_empty() {
        if let Some((sw, sh, cov)) = rasterize(text, Font::Ui, 512) {
            let dw = sw + 1;
            let mut bold = vec![0u8; (dw * sh) as usize];
            for row in 0..sh {
                for col in 0..sw {
                    let a = cov[(row * sw + col) as usize];
                    let dst_i = (row * dw + col) as usize;
                    bold[dst_i] = bold[dst_i].max(a);
                    let bleed = (a as u32 * 145 / 255) as u8;
                    bold[dst_i + 1] = bold[dst_i + 1].max(bleed);
                }
            }
            c.mask(Rect::new(x, y, dw, sh), &bold, color);
        }
    }
    x + w + 1
}

/// One line of `strong_text`, vertically centered in `r` and cut off with `...`.
pub fn strong_label(c: &mut Canvas, r: Rect, text: &str, color: u32) {
    let h = Font::Ui.height();
    let y = r.y + (r.h - h) / 2;
    if Font::Ui.width(text) + 1 <= r.w {
        strong_text(c, r.x, y, text, color);
        return;
    }
    let end = Font::Ui.fitting(text, (r.w - Font::Ui.width("...") - 1).max(0));
    let nx = strong_text(c, r.x, y, &text[..end], color);
    strong_text(c, nx, y, "...", color);
}

/// Centered `strong_text` in `r`.
pub fn strong_centered(c: &mut Canvas, r: Rect, text: &str, color: u32) {
    let left = ((r.w - (Font::Ui.width(text) + 1)) / 2).max(0);
    strong_label(c, Rect::new(r.x + left, r.y, r.w - left, r.h), text, color);
}

/// Approximate width of `small_text` (4/5 scale of `Font::Ui`).
pub fn small_width(text: &str) -> i32 {
    (Font::Ui.width(text) * 4 + 4) / 5
}

pub const SMALL_H: i32 = 15;

/// Resamples a coverage mask from `(sw, sh)` to `(dw, dh)` with smooth bilinear/area filtering.
fn resample_mask(src: &[u8], sw: i32, sh: i32, dw: i32, dh: i32, boost: u32) -> Vec<u8> {
    let mut dst = vec![0u8; (dw * dh) as usize];
    if dw <= 0 || dh <= 0 || sw <= 0 || sh <= 0 {
        return dst;
    }
    if dw <= sw && dh <= sh {
        // Area box filter when shrinking.
        for dy in 0..dh {
            let y0 = dy as i64 * sh as i64 * 256 / dh as i64;
            let y1 = (dy + 1) as i64 * sh as i64 * 256 / dh as i64;
            let iy0 = (y0 >> 8) as i32;
            let iy1 = ((y1 + 255) >> 8).min(sh as i64) as i32;
            for dx in 0..dw {
                let x0 = dx as i64 * sw as i64 * 256 / dw as i64;
                let x1 = (dx + 1) as i64 * sw as i64 * 256 / dw as i64;
                let ix0 = (x0 >> 8) as i32;
                let ix1 = ((x1 + 255) >> 8).min(sw as i64) as i32;
                let (mut sum, mut wsum) = (0u64, 0u64);
                for sy in iy0..iy1 {
                    let sy0 = (sy as i64) << 8;
                    let sy1 = sy0 + 256;
                    let wy = (y1.min(sy1) - y0.max(sy0)).max(0) as u64;
                    for sx in ix0..ix1 {
                        let sx0 = (sx as i64) << 8;
                        let sx1 = sx0 + 256;
                        let wx = (x1.min(sx1) - x0.max(sx0)).max(0) as u64;
                        let w = wx * wy;
                        sum += src[(sy * sw + sx) as usize] as u64 * w;
                        wsum += w;
                    }
                }
                if wsum > 0 {
                    let v = (sum / wsum) as u32 * boost / 256;
                    dst[(dy * dw + dx) as usize] = v.min(255) as u8;
                }
            }
        }
        return dst;
    }
    // Bilinear upscale when enlarging.
    for dy in 0..dh {
        let fy = (((dy as i64 * 256 + 128) * sh as i64) / dh as i64 - 128).clamp(0, (sh - 1) as i64 * 256);
        let y0 = (fy >> 8) as usize;
        let y1 = (y0 + 1).min((sh - 1) as usize);
        let ty = (fy & 0xFF) as u32;
        for dx in 0..dw {
            let fx = (((dx as i64 * 256 + 128) * sw as i64) / dw as i64 - 128).clamp(0, (sw - 1) as i64 * 256);
            let x0 = (fx >> 8) as usize;
            let x1 = (x0 + 1).min((sw - 1) as usize);
            let tx = (fx & 0xFF) as u32;
            let p00 = src[y0 * sw as usize + x0] as u32;
            let p10 = src[y0 * sw as usize + x1] as u32;
            let p01 = src[y1 * sw as usize + x0] as u32;
            let p11 = src[y1 * sw as usize + x1] as u32;
            let top = p00 * (256 - tx) + p10 * tx;
            let bot = p01 * (256 - tx) + p11 * tx;
            let val = ((top * (256 - ty) + bot * ty) >> 16) * boost / 256;
            dst[(dy * dw + dx) as usize] = val.min(255) as u8;
        }
    }
    dst
}

/// Smaller UI text (~12 px, replaces `Font::Small`).
pub fn small_text(c: &mut Canvas, x: i32, y: i32, text: &str, color: u32) -> i32 {
    let dw = small_width(text).clamp(0, 512);
    let dh = SMALL_H;
    let dst = Rect::new(x, y, dw, dh);
    if dw > 0 && !dst.intersect(c.clip()).is_empty() {
        if let Some((sw, sh, cov)) = rasterize(text, Font::Ui, 512) {
            let scaled = resample_mask(&cov, sw, sh, dw, dh, 290);
            c.mask(dst, &scaled, color);
        }
    }
    x + dw
}

/// One line of `small_text`, vertically centered in `r` and cut off with `...`.
pub fn small_label(c: &mut Canvas, r: Rect, text: &str, color: u32) {
    let y = r.y + (r.h - SMALL_H) / 2;
    if small_width(text) <= r.w {
        small_text(c, r.x, y, text, color);
        return;
    }
    let room = ((r.w - small_width("...")).max(0) * 5 / 4).max(0);
    let end = Font::Ui.fitting(text, room);
    let nx = small_text(c, r.x, y, &text[..end], color);
    small_text(c, nx, y, "...", color);
}

/// Centered `small_text` in `r`.
pub fn small_centered(c: &mut Canvas, r: Rect, text: &str, color: u32) {
    let left = ((r.w - small_width(text)) / 2).max(0);
    small_label(c, Rect::new(r.x + left, r.y, r.w - left, r.h), text, color);
}

/// Large smoothly scaled text from `Font::Title` (replaces `Font::Huge`).
pub fn huge_centered(c: &mut Canvas, r: Rect, text: &str, target_h: i32, color: u32) {
    let sh = Font::Title.height().max(1);
    let dh = target_h.clamp(sh, 96);
    let sw = Font::Title.width(text).clamp(0, 512);
    let dw = (sw * dh / sh).clamp(0, 1024);
    let dst = Rect::new(r.x + (r.w - dw) / 2, r.y + (r.h - dh) / 2, dw, dh);
    if dw > 0 && !dst.intersect(c.clip()).is_empty() {
        if let Some((rw, rh, cov)) = rasterize(text, Font::Title, 512) {
            let scaled = resample_mask(&cov, rw, rh, dw, dh, 270);
            c.mask(dst, &scaled, color);
        }
    }
}

/// Splits text into at most two lines that fit within `width` using `Font::Ui`.
pub fn wrap_two_lines(text: &str, width: i32) -> (alloc::string::String, alloc::string::String) {
    let text = text.trim();
    if width <= 0 || Font::Ui.width(text) <= width {
        return (text.into(), alloc::string::String::new());
    }
    let fit = Font::Ui.fitting(text, width);
    let split = text[..fit].rfind(' ').filter(|i| *i > 0).unwrap_or(fit);
    let first = text[..split].trim_end();
    let rest = text[split..].trim_start();
    if Font::Ui.width(rest) <= width {
        return (first.into(), rest.into());
    }
    let end = Font::Ui.fitting(rest, (width - Font::Ui.width("...")).max(0));
    (first.into(), alloc::format!("{}...", rest[..end].trim_end()))
}

/// Draws a slider track, filled accent bar and round thumb inside `track`.
pub fn slider(c: &mut Canvas, track: Rect, value: i32, min: i32, max: i32, t: &Theme, focused: bool) {
    let span = (max - min).max(1);
    let frac = (value.clamp(min, max) - min) as i64;
    let bar_h = 6;
    let bar_y = track.y + (track.h - bar_h) / 2;
    let bar = Rect::new(track.x, bar_y, track.w, bar_h);
    let knob_r = 9;
    let travel = (track.w - 2 * knob_r).max(1);
    let knob_x = track.x + knob_r + (frac * travel as i64 / span as i64) as i32;
    let rail = if t.is_light() { mix(0x00_0000, t.card, 40) } else { mix(WHITE, t.card, 38) };
    c.round(bar, 3, rail);
    let fill_w = (knob_x - track.x).clamp(6, track.w);
    c.round(Rect::new(track.x, bar_y, fill_w, bar_h), 3, t.accent);
    if focused {
        c.circle(knob_x, track.y + track.h / 2, knob_r + 3, t.accent_soft);
    }
    c.circle(knob_x, track.y + track.h / 2, knob_r, WHITE);
    c.outline(Rect::new(knob_x - knob_r, track.y + track.h / 2 - knob_r, 2 * knob_r, 2 * knob_r), knob_r, line_color(t));
}

/// Converts a horizontal pointer coordinate on `track` into a value in `min..=max`.
pub fn slider_value(track: Rect, x: i32, min: i32, max: i32) -> i32 {
    let knob_r = 9;
    let travel = (track.w - 2 * knob_r).max(1);
    let rel = (x - (track.x + knob_r)).clamp(0, travel);
    let span = (max - min).max(1);
    min + ((rel as i64 * span as i64 + travel as i64 / 2) / travel as i64) as i32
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
