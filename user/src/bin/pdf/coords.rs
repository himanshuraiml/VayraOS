//! Shared layout and point/screen coordinate transforms for rotated and scaled pages.

use alloc::vec::Vec;
use vayra_user::gfx::Rect;
use vayra_user::pdf::Place;

pub const GAP: i64 = 12;

pub struct Layout {
    pub tops: Vec<i64>,
    pub heights: Vec<i64>,
    pub widths: Vec<i64>,
    pub total_h: i64,
    pub max_w: i64,
}

pub fn rotated_pt(size: (f32, f32), turns: u8) -> (f32, f32) {
    if turns & 1 != 0 { (size.1, size.0) } else { size }
}

pub fn compute_layout(sizes: &[(f32, f32)], scale: f32, turns: u8) -> Layout {
    let mut tops = Vec::with_capacity(sizes.len());
    let mut heights = Vec::with_capacity(sizes.len());
    let mut widths = Vec::with_capacity(sizes.len());
    let mut y = GAP;
    let mut max_w = 0_i64;
    for &s in sizes {
        let (pw, ph) = rotated_pt(s, turns);
        let w = (pw as f64 * scale as f64).clamp(1.0, 1_000_000_000.0) as i64;
        let h = (ph as f64 * scale as f64).clamp(1.0, 1_000_000_000.0) as i64;
        tops.push(y);
        widths.push(w);
        heights.push(h);
        y = y.saturating_add(h).saturating_add(GAP);
        max_w = max_w.max(w);
    }
    Layout { tops, heights, widths, total_h: y, max_w }
}

pub fn page_rect(layout: &Layout, page: usize, area: Rect, scroll_x: f64, scroll_y: f64) -> Rect {
    let y = area.y as i64 + layout.tops[page] - scroll_y as i64;
    let h = layout.heights[page];
    let w = layout.widths[page];
    let x = area.x as i64 + (area.w as i64 - w) / 2 - scroll_x as i64;
    Rect::new(
        x.clamp(i32::MIN as i64 / 2, i32::MAX as i64 / 2) as i32,
        y.clamp(i32::MIN as i64 / 2, i32::MAX as i64 / 2) as i32,
        w.clamp(1, i32::MAX as i64 / 2) as i32,
        h.clamp(1, i32::MAX as i64 / 2) as i32,
    )
}

/// First page whose bottom is at or below `y`.
pub fn page_at(layout: &Layout, y: f64) -> usize {
    if layout.tops.is_empty() {
        return 0;
    }
    let yi = y.clamp(i64::MIN as f64, i64::MAX as f64) as i64;
    for (i, (&top, &h)) in layout.tops.iter().zip(&layout.heights).enumerate() {
        if yi < top.saturating_add(h).saturating_add(GAP / 2) {
            return i;
        }
    }
    layout.tops.len() - 1
}

/// Exact page containing `(sx, sy)` on screen, if any.
pub fn hit_page(layout: &Layout, area: Rect, scroll_x: f64, scroll_y: f64, sx: i32, sy: i32) -> Option<(usize, Rect)> {
    if !area.contains(sx, sy) {
        return None;
    }
    let (first, last) = visible_range(layout, scroll_y, area.h);
    for p in first..=last.min(layout.tops.len().saturating_sub(1)) {
        let r = page_rect(layout, p, area, scroll_x, scroll_y);
        if r.contains(sx, sy) {
            return Some((p, r));
        }
    }
    None
}

/// Visible page range (inclusive).
pub fn visible_range(layout: &Layout, scroll_y: f64, area_h: i32) -> (usize, usize) {
    if layout.tops.is_empty() {
        return (0, 0);
    }
    let first = page_at(layout, scroll_y);
    let last = page_at(layout, scroll_y + area_h.max(1) as f64);
    (first, last.max(first))
}

/// Anchor inside the page currently centered in the viewport so zooming/resizing keeps it steady.
pub fn capture_anchor(layout: &Layout, scroll_x: f64, scroll_y: f64, area: Rect) -> Option<(usize, f64, f64)> {
    if layout.tops.is_empty() {
        return None;
    }
    let mid_y = scroll_y + area.h as f64 * 0.5;
    let p = page_at(layout, mid_y);
    let top = layout.tops[p] as f64;
    let h = layout.heights[p].max(1) as f64;
    let fy = ((mid_y - top) / h).clamp(0.0, 1.0);
    let w = layout.widths[p] as f64;
    let fx = if w <= area.w as f64 {
        0.5
    } else {
        let left = (area.w as f64 - w) * 0.5;
        ((scroll_x + area.w as f64 * 0.5 - left) / w.max(1.0)).clamp(0.0, 1.0)
    };
    Some((p, fx, fy))
}

pub fn scale_matches(a: f32, b: f32) -> bool {
    let tol = (a.max(b) * 0.005).max(0.0005);
    (a - b).abs() <= tol
}

/// Maps an unrotated page point `(px, py)` to screen pixels, matching `pdfread`'s CW rotation.
pub fn pt_to_screen(size: (f32, f32), rect: Rect, scale: f32, turns: u8, px: f32, py: f32) -> (f32, f32) {
    let (pw, ph) = size;
    let (rx, ry) = match turns & 3 {
        1 => (ph - py, px),
        2 => (pw - px, ph - py),
        3 => (py, pw - px),
        _ => (px, py),
    };
    (rect.x as f32 + rx * scale, rect.y as f32 + ry * scale)
}

/// Exact inverse of [`pt_to_screen`]: maps screen pixels to unrotated page points.
pub fn screen_to_pt(size: (f32, f32), rect: Rect, scale: f32, turns: u8, sx: f32, sy: f32) -> (f32, f32) {
    let (pw, ph) = size;
    let s = if scale.abs() < 1e-6 { 1.0 } else { scale };
    let dx = (sx - rect.x as f32) / s;
    let dy = (sy - rect.y as f32) / s;
    match turns & 3 {
        1 => (dy, ph - dx),
        2 => (pw - dx, ph - dy),
        3 => (pw - dy, dx),
        _ => (dx, dy),
    }
}

/// Maps an unrotated page `Place` to its axis-aligned screen `Rect`.
pub fn place_to_rect(size: (f32, f32), page_r: Rect, scale: f32, turns: u8, p: Place) -> Rect {
    let (ax, ay) = pt_to_screen(size, page_r, scale, turns, p.x0, p.y0);
    let (bx, by) = pt_to_screen(size, page_r, scale, turns, p.x1, p.y1);
    let x0 = ax.min(bx) as i32;
    let y0 = ay.min(by) as i32;
    let x1 = (ax.max(bx) + 0.5) as i32;
    let y1 = (ay.max(by) + 0.5) as i32;
    Rect::new(x0, y0, (x1 - x0).max(1), (y1 - y0).max(1))
}

pub fn rect_contains_pt(p: Place, px: f32, py: f32) -> bool {
    px >= p.x0 && px <= p.x1 && py >= p.y0 && py <= p.y1
}
