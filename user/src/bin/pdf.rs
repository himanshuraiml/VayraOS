//! PDF viewer: shows pages one below another using the isolated `pdfread` helper.
//! Opens only the single file it was started with.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use vayra_user::files::{self, file_name, full_path};
use vayra_user::gfx::{Font, Rect};
use vayra_user::pdf::{expected_pixels, fit_scale_for, pixel_budget, Drawn, Failure, Reader, Update};
use vayra_user::thread::{self, JoinHandle};
use vayra_user::ui::{self, key, App, Event, Field, Ui};
use vayra_user::*;

entry!(main);

const GAP: i64 = 12;
const FOOT_H: i32 = 28;
const STEP: f32 = 1.25;
const MIN_SCALE: f32 = 0.1;
const MAX_SCALE: f32 = 8.0;
const WHEEL_PX: f64 = 48.0;
const ARROW_PX: f64 = 48.0;
/// Show a placeholder while a page draws for longer than this.
const DRAWING_HINT_MS: u64 = 300;
/// Preempt an off-screen page after this long if a visible page waits.
const PREEMPT_MS: u64 = 1500;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Fit {
    Width,
    Page,
    Fixed(u32), // bits of f32
}

struct CachedPage {
    page: usize,
    scale: f32,
    turns: u8,
    w: usize,
    h: usize,
    pixels: Vec<u32>,
    stamp: u64,
}

impl CachedPage {
    fn bytes(&self) -> usize {
        self.pixels.len().saturating_mul(4)
    }
}

struct Layout {
    tops: Vec<i64>,
    heights: Vec<i64>,
    widths: Vec<i64>,
    total_h: i64,
    max_w: i64,
}

fn rotated_pt(size: (f32, f32), turns: u8) -> (f32, f32) {
    if turns & 1 != 0 { (size.1, size.0) } else { size }
}

fn compute_layout(sizes: &[(f32, f32)], scale: f32, turns: u8) -> Layout {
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

/// First page whose bottom is at or below `y`.
fn page_at(layout: &Layout, y: f64) -> usize {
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

/// Visible page range (inclusive).
fn visible_range(layout: &Layout, scroll_y: f64, area_h: i32) -> (usize, usize) {
    if layout.tops.is_empty() {
        return (0, 0);
    }
    let first = page_at(layout, scroll_y);
    let last = page_at(layout, scroll_y + area_h.max(1) as f64);
    (first, last.max(first))
}

/// Anchor inside the page currently centered in the viewport so zooming/resizing keeps it steady.
fn capture_anchor(layout: &Layout, scroll_x: f64, scroll_y: f64, area: Rect) -> Option<(usize, f64, f64)> {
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

fn cache_budget() -> usize {
    ((free_memory() / 8) as usize).clamp(8 << 20, 64 << 20)
}

fn scale_matches(a: f32, b: f32) -> bool {
    let tol = (a.max(b) * 0.005).max(0.0005);
    (a - b).abs() <= tol
}

fn load_file_bytes(path: &str) -> Result<Arc<Vec<u8>>, String> {
    let size = files::stat(path).map_err(|e| format!("{e}"))?.size;
    if size > free_memory() / 4 {
        return Err("This PDF is too large for the free memory".into());
    }
    files::read_all(path).map(Arc::new).map_err(|e| format!("{e}"))
}

enum Dialog {
    Password { field: Field, wrong: bool },
    GoTo { field: Field },
}

struct PdfApp {
    path: String,
    loading: Option<JoinHandle<Result<Arc<Vec<u8>>, String>>>,
    data: Option<Arc<Vec<u8>>>,
    reader: Option<Reader>,
    sizes: Vec<(f32, f32)>,
    message: String,
    dialog: Option<Dialog>,
    fit: Fit,
    scale: f32,
    turns: u8,
    scroll_x: f64,
    scroll_y: f64,
    held: Option<(i32, i32)>,
    cache: Vec<CachedPage>,
    cache_budget: usize,
    pixel_budget: usize,
    stamp: u64,
    last_area: Rect,
    foot_page_rect: Rect,
    pending_scale_at: Option<u64>,
}

fn main(_: u64) -> u32 {
    let mut app = PdfApp {
        path: String::new(),
        loading: None,
        data: None,
        reader: None,
        sizes: Vec::new(),
        message: "Open a PDF from Files".into(),
        dialog: None,
        fit: Fit::Width,
        scale: 1.0,
        turns: 0,
        scroll_x: 0.0,
        scroll_y: 0.0,
        held: None,
        cache: Vec::new(),
        cache_budget: 8 << 20,
        pixel_budget: 64 * 64,
        stamp: 1,
        last_area: Rect::default(),
        foot_page_rect: Rect::default(),
        pending_scale_at: None,
    };
    if let Some(arg) = env::args().get(1) {
        let path = full_path(arg);
        app.path = path.clone();
        app.message = "Opening ...".into();
        match thread::spawn(move || load_file_bytes(&path)) {
            Ok(handle) => app.loading = Some(handle),
            Err(_) => app.message = "Not enough memory".into(),
        }
    }
    ui::run("pdf", (820, 640), None, &mut app)
}

impl PdfApp {
    fn look_after_loading(&mut self) -> bool {
        let Some(handle) = self.loading.take_if(|h| h.is_finished()) else {
            return false;
        };
        match handle.join() {
            Ok(data) => {
                self.data = Some(data);
                self.open_with_password(String::new());
            }
            Err(why) => self.message = why,
        }
        true
    }

    fn open_with_password(&mut self, password: String) {
        let Some(data) = self.data.clone() else { return };
        self.sizes.clear();
        self.cache.clear();
        self.scroll_x = 0.0;
        self.scroll_y = 0.0;
        match Reader::start(data, password) {
            Ok(r) => {
                self.reader = Some(r);
                self.message = "Opening ...".into();
            }
            Err(_) => {
                self.reader = None;
                self.message = "Cannot start the PDF reader".into();
            }
        }
    }

    fn compute_scale(&self, area: Rect) -> f32 {
        if self.sizes.is_empty() {
            return 1.0;
        }
        let avail_w = (area.w as i64 - GAP * 2).max(1) as f32;
        let avail_h = (area.h as i64 - GAP * 2).max(1) as f32;
        let raw = match self.fit {
            Fit::Width => {
                let widest = self.sizes.iter().map(|&s| rotated_pt(s, self.turns).0).fold(1.0_f32, f32::max);
                avail_w / widest
            }
            Fit::Page => {
                let cur = self.current_page(area);
                let (pw, ph) = rotated_pt(self.sizes[cur], self.turns);
                (avail_w / pw.max(1.0)).min(avail_h / ph.max(1.0))
            }
            Fit::Fixed(bits) => f32::from_bits(bits),
        };
        raw.clamp(MIN_SCALE, MAX_SCALE)
    }

    fn current_page(&self, area: Rect) -> usize {
        if self.sizes.is_empty() {
            return 0;
        }
        let layout = compute_layout(&self.sizes, self.scale, self.turns);
        page_at(&layout, self.scroll_y + area.h as f64 * 0.35)
    }

    fn set_fit(&mut self, fit: Fit, area: Rect) {
        let old_layout = compute_layout(&self.sizes, self.scale, self.turns);
        let anchor = capture_anchor(&old_layout, self.scroll_x, self.scroll_y, area);
        self.fit = fit;
        let next = self.compute_scale(area);
        if (next - self.scale).abs() > 0.001 {
            self.scale = next;
            self.pending_scale_at = Some(time_ms());
            if let Some((p, fx, fy)) = anchor {
                let new_layout = compute_layout(&self.sizes, self.scale, self.turns);
                self.restore_anchor(&new_layout, p, fx, fy, area);
            }
        }
        self.clamp_scroll(area);
    }

    fn zoom_by(&mut self, factor: f32, area: Rect) {
        let now = self.scale;
        let mut to = (now * factor).clamp(MIN_SCALE, MAX_SCALE);
        if (now < 0.99 && to > 0.99 || now > 1.01 && to < 1.01) && (factor - 1.0).abs() > 0.01 {
            to = 1.0;
        }
        self.set_fit(Fit::Fixed(to.to_bits()), area);
    }

    fn restore_anchor(&mut self, layout: &Layout, page: usize, fx: f64, fy: f64, area: Rect) {
        if page >= layout.tops.len() {
            return;
        }
        let top = layout.tops[page] as f64;
        let h = layout.heights[page].max(1) as f64;
        self.scroll_y = top + fy * h - area.h as f64 * 0.5;
        let w = layout.widths[page].max(1) as f64;
        self.scroll_x = if w <= area.w as f64 {
            0.0
        } else {
            let left = (area.w as f64 - w) * 0.5;
            left + fx * w - area.w as f64 * 0.5
        };
    }

    fn rotate(&mut self, area: Rect) {
        if self.sizes.is_empty() {
            return;
        }
        let old_layout = compute_layout(&self.sizes, self.scale, self.turns);
        let anchor = capture_anchor(&old_layout, self.scroll_x, self.scroll_y, area);
        self.turns = (self.turns + 1) & 3;
        self.scale = self.compute_scale(area);
        if let Some((p, fx, fy)) = anchor {
            let new_layout = compute_layout(&self.sizes, self.scale, self.turns);
            self.restore_anchor(&new_layout, p, fx, fy, area);
        }
        self.clamp_scroll(area);
    }

    fn go_to_page(&mut self, page: usize, area: Rect) {
        if self.sizes.is_empty() {
            return;
        }
        let page = page.min(self.sizes.len() - 1);
        let layout = compute_layout(&self.sizes, self.scale, self.turns);
        self.scroll_y = (layout.tops[page] - GAP).max(0) as f64;
        self.clamp_scroll(area);
    }

    fn clamp_scroll(&mut self, area: Rect) {
        let layout = compute_layout(&self.sizes, self.scale, self.turns);
        let max_y = layout.total_h.saturating_sub(area.h as i64).max(0) as f64;
        self.scroll_y = self.scroll_y.clamp(0.0, max_y);
        let max_x = (layout.max_w.saturating_add(GAP * 2).saturating_sub(area.w as i64).max(0) as f64) * 0.5;
        self.scroll_x = self.scroll_x.clamp(-max_x, max_x);
    }

    /// Chosen render scale for `page` given a pixel budget, respecting any per-page cap.
    fn target_scale(&self, page: usize, per_page_pixels: usize) -> Option<f32> {
        let &size = self.sizes.get(page)?;
        let limit = self.reader.as_ref().map_or(f32::INFINITY, |r| r.most_scale(page));
        fit_scale_for(size, self.scale.min(limit), per_page_pixels.min(self.pixel_budget))
    }

    fn has_exact(&self, page: usize, scale: f32) -> bool {
        self.cache.iter().any(|c| c.page == page && c.turns == self.turns && scale_matches(c.scale, scale))
    }

    fn touch_cache(&mut self, page: usize) -> Option<&CachedPage> {
        let pos = self.cache.iter().position(|c| c.page == page)?;
        self.stamp += 1;
        self.cache[pos].stamp = self.stamp;
        Some(&self.cache[pos])
    }

    fn insert_cache(&mut self, drawn: Drawn, visible: (usize, usize)) {
        self.cache.retain(|c| c.page != drawn.page);
        self.stamp += 1;
        self.cache.push(CachedPage {
            page: drawn.page,
            scale: drawn.scale,
            turns: drawn.turns,
            w: drawn.w,
            h: drawn.h,
            pixels: drawn.pixels,
            stamp: self.stamp,
        });
        let budget = self.cache_budget;
        let is_vis = |p: usize| p >= visible.0 && p <= visible.1;
        while self.cache.iter().map(CachedPage::bytes).sum::<usize>() > budget && self.cache.len() > 1 {
            // Never evict a visible page for a non-visible one.
            let victim = self
                .cache
                .iter()
                .enumerate()
                .filter(|(_, c)| !is_vis(c.page))
                .min_by_key(|(_, c)| c.stamp)
                .map(|(i, _)| i)
                .or_else(|| {
                    if is_vis(drawn.page) {
                        self.cache.iter().enumerate().min_by_key(|(_, c)| c.stamp).map(|(i, _)| i)
                    } else {
                        // Do not keep a prefetched page that would push out a visible one.
                        self.cache.iter().position(|c| c.page == drawn.page)
                    }
                });
            match victim {
                Some(idx) => {
                    self.cache.remove(idx);
                }
                None => break,
            }
        }
    }

    fn poll_reader(&mut self, area: Rect) -> bool {
        let layout = compute_layout(&self.sizes, self.scale, self.turns);
        let vis = visible_range(&layout, self.scroll_y, area.h);
        let Some(reader) = &mut self.reader else { return false };
        match reader.poll() {
            Update::Busy => true,
            Update::Idle => false,
            Update::Opened(sizes) => {
                self.sizes = sizes;
                self.cache_budget = cache_budget();
                self.pixel_budget = pixel_budget();
                self.message.clear();
                self.scale = self.compute_scale(area);
                self.scroll_x = 0.0;
                self.scroll_y = 0.0;
                true
            }
            Update::OpenFailed(Failure::NeedsPassword) => {
                self.reader = None;
                self.message = "Password required".into();
                self.dialog = Some(Dialog::Password { field: Field::secret(), wrong: false });
                true
            }
            Update::OpenFailed(Failure::WrongPassword) => {
                self.reader = None;
                self.message = "Wrong password".into();
                self.dialog = Some(Dialog::Password { field: Field::secret(), wrong: true });
                true
            }
            Update::OpenFailed(Failure::TooLarge) => {
                self.reader = None;
                self.message = "This PDF is too large for the free memory".into();
                false
            }
            Update::OpenFailed(Failure::Damaged) => {
                self.reader = None;
                self.message = "This PDF is damaged or cannot be read".into();
                false
            }
            Update::Page(drawn) => {
                self.insert_cache(drawn, vis);
                true
            }
            Update::PageFailed(_) => true,
        }
    }

    /// Picks what to draw next without thrashing the cache or stalling on off-screen pages.
    fn request_needed(&mut self, area: Rect) -> Option<u64> {
        if self.sizes.is_empty() {
            return None;
        }
        if let Some(at) = self.pending_scale_at {
            let wait = 60_u64.saturating_sub(time_ms().saturating_sub(at));
            if wait > 0 {
                return Some(wait);
            }
            self.pending_scale_at = None;
        }
        let layout = compute_layout(&self.sizes, self.scale, self.turns);
        let (first, last) = visible_range(&layout, self.scroll_y, area.h);
        let vis_count = (last - first + 1).max(1);
        let budget = self.cache_budget;
        let px_budget = self.pixel_budget;
        // Divide cache budget across visible pages (in pixels) so they never evict each other.
        let per_vis_px = (budget / 4 / vis_count).min(px_budget).max(64 * 64);

        let mut needed_vis = Vec::new();
        for p in first..=last {
            if self.reader.as_ref().is_some_and(|r| r.is_bad(p)) {
                continue;
            }
            let Some(scale) = self.target_scale(p, per_vis_px) else {
                if let Some(r) = &mut self.reader {
                    r.mark_bad(p);
                }
                continue;
            };
            if !self.has_exact(p, scale) {
                needed_vis.push((p, scale));
            }
        }

        // Preempt an off-screen page that has run > 1.5 s when a visible page is waiting.
        if !needed_vis.is_empty() {
            if let Some((flight_page, elapsed)) = self.reader.as_ref().and_then(Reader::in_flight) {
                let is_vis = flight_page >= first && flight_page <= last;
                if !is_vis && elapsed >= PREEMPT_MS {
                    if let Some(r) = &mut self.reader {
                        if r.cancel_current() {
                            return Some(40);
                        }
                    }
                }
            }
        }

        if self.reader.as_ref().is_none_or(|r| r.is_busy() || r.is_dead()) {
            return None;
        }

        for (p, scale) in needed_vis {
            if let Some(reader) = &mut self.reader {
                if reader.draw(p, scale, self.turns, px_budget) {
                    return Some(40);
                }
            }
        }

        // Prefetch neighbors only if they fit alongside all visible and other cached neighbor pages.
        let mut neighbors = Vec::new();
        if last + 1 < self.sizes.len() {
            neighbors.push(last + 1);
        }
        if first > 0 {
            neighbors.push(first - 1);
        }
        for p in neighbors.iter().copied() {
            if self.reader.as_ref().is_none_or(|r| r.is_bad(p)) {
                continue;
            }
            let Some(scale) = self.target_scale(p, per_vis_px) else { continue };
            if self.has_exact(p, scale) {
                continue;
            }
            let Some((w, h)) = expected_pixels(self.sizes[p], scale, self.turns) else { continue };
            let need_bytes = w.saturating_mul(h).saturating_mul(4);
            let used_bytes: usize = self
                .cache
                .iter()
                .filter(|c| c.page != p && ((c.page >= first && c.page <= last) || neighbors.contains(&c.page)))
                .map(CachedPage::bytes)
                .sum();
            let left_bytes = budget.saturating_sub(used_bytes);
            if need_bytes <= left_bytes {
                if let Some(reader) = &mut self.reader {
                    if reader.draw(p, scale, self.turns, px_budget) {
                        return Some(40);
                    }
                }
            }
        }
        None
    }

    fn handle_dialog(&mut self, ui: &mut Ui, area: Rect) -> bool {
        let Some(dialog) = self.dialog.take() else { return false };
        match dialog {
            Dialog::Password { mut field, wrong } => {
                let title = if wrong { "Wrong password — try again" } else { "Password required" };
                match ui.ask_name(title, &mut field, "Open") {
                    Some(Some(pw)) => {
                        self.open_with_password(pw);
                        ui.wake_in(0);
                    }
                    Some(None) => {
                        self.message = "Password required".into();
                        ui.wake_in(0);
                    }
                    None => self.dialog = Some(Dialog::Password { field, wrong }),
                }
            }
            Dialog::GoTo { mut field } => match ui.ask_name("Go to page", &mut field, "Go") {
                Some(Some(text)) => {
                    if let Ok(n) = text.trim().parse::<usize>() {
                        if n >= 1 {
                            self.go_to_page(n - 1, area);
                        }
                    }
                    ui.wake_in(0);
                }
                Some(None) => ui.wake_in(0),
                None => self.dialog = Some(Dialog::GoTo { field }),
            },
        }
        true
    }

    fn handle_input(&mut self, ui: &mut Ui, area: Rect) {
        if self.sizes.is_empty() {
            return;
        }
        match ui.event {
            Event::Down { x, y, .. } if area.contains(x, y) => self.held = Some((x, y)),
            Event::Drag { x, y } => {
                if let Some((ox, oy)) = self.held.replace((x, y)) {
                    self.scroll_x -= (x - ox) as f64;
                    self.scroll_y -= (y - oy) as f64;
                    self.clamp_scroll(area);
                } else {
                    self.held = None;
                }
            }
            Event::Up => self.held = None,
            Event::Wheel(steps) => {
                self.scroll_y += steps as f64 * WHEEL_PX;
                self.clamp_scroll(area);
            }
            _ => {}
        }
        if let Some(k) = ui.key() {
            let page_step = (area.h as f64 * 0.9).max(64.0);
            let mut acted = true;
            match (k.code, k.typed()) {
                _ if k.shortcut() == Some(b'g') => {
                    self.dialog = Some(Dialog::GoTo { field: Field::new(&format!("{}", self.current_page(area) + 1)) });
                }
                (key::UP, _) => self.scroll_y -= ARROW_PX,
                (key::DOWN, _) => self.scroll_y += ARROW_PX,
                (key::LEFT, _) => self.scroll_x -= ARROW_PX,
                (key::RIGHT, _) => self.scroll_x += ARROW_PX,
                (key::PAGE_UP, _) => self.scroll_y -= page_step,
                (key::PAGE_DOWN, _) => self.scroll_y += page_step,
                (_, Some(' ')) if k.shift() => self.scroll_y -= page_step,
                (_, Some(' ')) => self.scroll_y += page_step,
                (key::HOME, _) => self.scroll_y = 0.0,
                (key::END, _) => {
                    let layout = compute_layout(&self.sizes, self.scale, self.turns);
                    self.scroll_y = layout.total_h.saturating_sub(area.h as i64).max(0) as f64;
                }
                (_, Some('-')) => self.zoom_by(1.0 / STEP, area),
                (_, Some('+' | '=')) => self.zoom_by(STEP, area),
                (_, Some('w' | 'W' | '0')) => self.set_fit(Fit::Width, area),
                (_, Some('p' | 'P')) => self.set_fit(Fit::Page, area),
                (_, Some('1')) => self.set_fit(Fit::Fixed(1.0_f32.to_bits()), area),
                (_, Some('r' | 'R')) => self.rotate(area),
                _ => acted = false,
            }
            if acted {
                self.clamp_scroll(area);
                ui.wake_in(0);
            }
        }
    }

    fn draw_pages(&mut self, ui: &mut Ui, area: Rect) {
        let t = ui.theme;
        ui.canvas.fill(area, t.sidebar);
        if self.sizes.is_empty() {
            if self.dialog.is_none() {
                ui.canvas.centered(area, &self.message, Font::Ui, t.muted);
            }
            return;
        }
        let layout = compute_layout(&self.sizes, self.scale, self.turns);
        if layout.total_h > area.h as i64 || layout.max_w.saturating_add(GAP * 2) > area.w as i64 {
            ui.cursor(area, windows::Cursor::Grab);
        }
        let clip = ui.canvas.clip();
        ui.canvas.set_clip(area.intersect(clip));
        let turns = self.turns;
        let dead = self.reader.as_ref().is_some_and(Reader::is_dead);
        let in_flight = self.reader.as_ref().and_then(Reader::in_flight);
        let scroll_x = self.scroll_x as i64;
        let scroll_y = self.scroll_y as i64;
        for p in 0..self.sizes.len() {
            let y = area.y as i64 + layout.tops[p] - scroll_y;
            let h = layout.heights[p];
            if y.saturating_add(h) < area.y as i64 || y >= area.bottom() as i64 {
                continue;
            }
            let w = layout.widths[p];
            let x = area.x as i64 + (area.w as i64 - w) / 2 - scroll_x;
            let r = Rect::new(
                x.clamp(i32::MIN as i64 / 2, i32::MAX as i64 / 2) as i32,
                y.clamp(i32::MIN as i64 / 2, i32::MAX as i64 / 2) as i32,
                w.clamp(1, i32::MAX as i64 / 2) as i32,
                h.clamp(1, i32::MAX as i64 / 2) as i32,
            );
            ui.canvas.fill(r, 0x00FF_FFFF);
            let seen = r.intersect(area);
            let bad = self.reader.as_ref().is_some_and(|rd| rd.is_bad(p));
            if bad {
                if !seen.is_empty() {
                    ui.canvas.centered(seen, "This page cannot be shown", Font::Ui, 0x0055_5555);
                }
            } else if let Some(cached) = self.touch_cache(p) {
                if cached.turns == turns {
                    ui.canvas.picture(r, &cached.pixels, cached.w as i32, cached.h as i32);
                } else if in_flight.is_some_and(|(fp, ms)| fp == p && ms >= DRAWING_HINT_MS) {
                    if !seen.is_empty() {
                        ui.canvas.centered(seen, "Drawing ...", Font::Ui, 0x0077_7777);
                    }
                } else if dead && !seen.is_empty() {
                    ui.canvas.centered(seen, "This page cannot be shown", Font::Ui, 0x0055_5555);
                }
            } else if dead {
                if !seen.is_empty() {
                    ui.canvas.centered(seen, "This page cannot be shown", Font::Ui, 0x0055_5555);
                }
            } else if in_flight.is_some_and(|(fp, ms)| fp == p && ms >= DRAWING_HINT_MS) {
                if !seen.is_empty() {
                    ui.canvas.centered(seen, "Drawing ...", Font::Ui, 0x0077_7777);
                }
            }
        }
        ui.canvas.set_clip(clip);
    }
}

impl App for PdfApp {
    fn frame(&mut self, ui: &mut Ui) {
        let loaded = self.look_after_loading();
        let mut area = ui.area;
        let has_pages = !self.sizes.is_empty();
        let cur = self.current_page(area);
        let pressed = ui.toolbar(
            &mut area,
            &[
                ("<", has_pages && cur > 0),
                (">", has_pages && cur + 1 < self.sizes.len()),
                ("-", has_pages),
                ("+", has_pages),
                ("Width", has_pages),
                ("Page", has_pages),
                ("100%", has_pages),
                ("Rotate", has_pages),
            ],
        );
        let foot = area.cut_bottom(FOOT_H);

        if self.last_area.w != area.w || self.last_area.h != area.h {
            if !self.last_area.is_empty() && has_pages && matches!(self.fit, Fit::Width | Fit::Page) {
                let old_layout = compute_layout(&self.sizes, self.scale, self.turns);
                let anchor = capture_anchor(&old_layout, self.scroll_x, self.scroll_y, self.last_area);
                self.scale = self.compute_scale(area);
                if let Some((p, fx, fy)) = anchor {
                    let new_layout = compute_layout(&self.sizes, self.scale, self.turns);
                    self.restore_anchor(&new_layout, p, fx, fy, area);
                }
                self.clamp_scroll(area);
            }
            self.last_area = area;
        }

        let need_poll = self.poll_reader(area);
        let dialog_open = self.dialog.is_some();
        let mut next_wake: Option<u64> = None;
        if !dialog_open {
            if let Some(btn) = pressed {
                match btn {
                    0 => self.go_to_page(cur.saturating_sub(1), area),
                    1 => self.go_to_page(cur + 1, area),
                    2 => self.zoom_by(1.0 / STEP, area),
                    3 => self.zoom_by(STEP, area),
                    4 => self.set_fit(Fit::Width, area),
                    5 => self.set_fit(Fit::Page, area),
                    6 => self.set_fit(Fit::Fixed(1.0_f32.to_bits()), area),
                    7 => self.rotate(area),
                    _ => {}
                }
                ui.wake_in(0);
            }
            if has_pages && ui.pressed(self.foot_page_rect).is_some() {
                self.dialog = Some(Dialog::GoTo { field: Field::new(&format!("{}", self.current_page(area) + 1)) });
                ui.wake_in(0);
            } else {
                self.handle_input(ui, area);
            }
            next_wake = self.request_needed(area);
        }

        self.draw_pages(ui, area);

        let t = ui.theme;
        ui.canvas.fill(foot, t.bar);
        let mut line = foot.inset(4);
        line = Rect::new(line.x + 8, line.y, line.w - 16, line.h);
        if !self.sizes.is_empty() {
            let page_now = self.current_page(area) + 1;
            let page_label = format!("Page {page_now} of {}", self.sizes.len());
            let label_w = Font::Ui.width(&page_label) + 4;
            self.foot_page_rect = Rect::new(line.x, foot.y, label_w, foot.h);
            let percent = (self.scale * 100.0 + 0.5) as i32;
            let text = format!("{page_label}   {percent}%");
            ui.canvas.label(line, &text, Font::Ui, t.muted);
        } else {
            self.foot_page_rect = Rect::default();
            if !self.message.is_empty() {
                ui.canvas.label(line, &self.message, Font::Ui, t.muted);
            }
        }

        if dialog_open {
            self.handle_dialog(ui, area);
        }

        if !self.path.is_empty() {
            ui.set_title(file_name(&self.path));
        }
        if loaded {
            ui.wake_in(0);
        } else if self.loading.is_some() || need_poll || self.reader.as_ref().is_some_and(Reader::is_busy) {
            ui.wake_in(40);
        } else if let Some(ms) = next_wake {
            ui.wake_in(ms);
        }
    }
}
