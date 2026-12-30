//! PDF viewer: pages, find, text selection, safe links, AcroForm editing, saving and printing.
//! Heavy parsing and rendering run inside the isolated `pdfread` helper.
#![no_std]
#![no_main]

extern crate alloc;

#[path = "pdf/coords.rs"]
mod coords;
#[path = "pdf/find.rs"]
mod find;
#[path = "pdf/form.rs"]
mod form;
#[path = "pdf/select.rs"]
mod select;

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use coords::{
    capture_anchor, compute_layout, hit_page, page_at, page_rect, place_to_rect, rect_contains_pt, rotated_pt, scale_matches, screen_to_pt,
    visible_range, Layout, GAP,
};
use find::FindState;
use form::{FormState, MultiAction, TabResult};
use select::{hit_char, line_bounds, word_bounds, Selection, TextPos};

use vayra_user::files::{self, file_name, full_path, Chosen};
use vayra_user::gfx::{mix, Font, Rect};
use vayra_user::pdf::{
    expected_pixels, fit_scale_for, pixel_budget, DocBytes, Drawn, Failure, FieldKind, FillFailure, Job, Link, LookData, Reader,
    Target, Update, MAX_FILL_BYTES,
};
use vayra_user::thread::{self, JoinHandle};
use vayra_user::trees;
use vayra_user::ui::{self, key, App, Event, Field, MenuItem, Tool as UiTool, Ui};
use vayra_user::windows::{self, Cursor, ALT};
use vayra_user::*;

entry!(main);

const FOOT_H: i32 = 28;
const STEP: f32 = 1.25;
const MIN_SCALE: f32 = 0.1;
const MAX_SCALE: f32 = 8.0;
const WHEEL_PX: f64 = 48.0;
const ARROW_PX: f64 = 48.0;
const DRAWING_HINT_MS: u64 = 300;
const PREEMPT_MS: u64 = 1500;
const MAX_HISTORY: usize = 50;
const KEY_F3: i32 = 61;
const COMPARE_CHUNK: usize = 1 << 20;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Fit {
    Width,
    Page,
    Fixed(u32),
}

struct CachedPage {
    page: usize,
    scale: f32,
    turns: u8,
    gen: u64,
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

struct CachedLook {
    data: LookData,
    stamp: u64,
    gen: u64,
}

#[derive(Clone, Copy)]
struct HistoryPlace {
    page: usize,
    y_pt: f32,
}

#[derive(Clone, Copy)]
enum AfterSave {
    Stay,
    Close,
    Print,
}

#[derive(Clone, Copy)]
enum AfterApply {
    Save(AfterSave),
    Print,
}

enum Dialog {
    Password { field: Field, wrong: bool },
    GoTo { field: Field },
    OpenWeb(String),
    MailTo(String),
    UnsavedClose,
    SaveBeforePrint,
    ReplaceExternal(AfterSave),
    Notice(String, String),
}

fn cache_budget() -> usize {
    ((free_memory() / 8) as usize).clamp(8 << 20, 64 << 20)
}

fn look_budget() -> usize {
    ((free_memory() / 16) as usize).clamp(2 << 20, 16 << 20)
}

fn load_file_bytes(path: &str) -> Result<DocBytes, String> {
    let size = files::stat(path).map_err(|e| format!("{e}"))?.size;
    if size > free_memory() / 4 {
        return Err("This PDF is too large for the free memory".into());
    }
    let bytes = files::read_all(path).map(Arc::new).map_err(|e| format!("{e}"))?;
    Ok(DocBytes::new(bytes))
}

fn load_chosen_bytes(chosen: Arc<Chosen>) -> Result<DocBytes, String> {
    let size = chosen.size;
    if size > free_memory() / 4 {
        return Err("This PDF is too large for the free memory".into());
    }
    let bytes = Arc::new(chosen.read(0, size as usize));
    Ok(DocBytes::new(bytes))
}

fn wrap_notice(text: &str, room: i32) -> Vec<&str> {
    let mut out = Vec::new();
    let mut rest = text;
    while !rest.is_empty() {
        let mut end = Font::Small.fitting(rest, room.max(40));
        if end < rest.len() {
            end = rest[..end].rfind(' ').filter(|e| *e > 0).unwrap_or(end);
        }
        end = end.max(rest.chars().next().map_or(1, char::len_utf8));
        out.push(rest[..end].trim_end());
        rest = rest[end..].trim_start();
    }
    out
}

fn file_equals_doc(path: &str, expected: &DocBytes) -> bool {
    let Ok(st) = files::stat(path) else { return false };
    let total = expected.len() as u64;
    if st.size != total {
        return false;
    }
    let mut off = 0usize;
    let total_usize = expected.len();
    let mut disk_buf = Vec::with_capacity(COMPARE_CHUNK.min(total_usize));
    while off < total_usize {
        let want = COMPARE_CHUNK.min(total_usize - off);
        disk_buf.clear();
        while disk_buf.len() < want {
            let Ok(part) = files::read(path, (off + disk_buf.len()) as u64) else {
                return false;
            };
            if part.is_empty() {
                return false;
            }
            let take = part.len().min(want - disk_buf.len());
            disk_buf.extend_from_slice(&part[..take]);
        }
        let exp = expected.copy_range(off, want);
        if disk_buf != exp {
            return false;
        }
        off += want;
    }
    true
}

fn save_doc_parts(path: &str, doc: &DocBytes) -> Result<(), String> {
    let tmp = trees::saving_name(path);
    let res = (|| -> Result<(), files::FileError> {
        files::create(&tmp)?;
        let mut at = 0u64;
        doc.for_each_part(|part| {
            files::write(&tmp, at, part)?;
            at += part.len() as u64;
            Ok(())
        })?;
        files::rename(&tmp, path)?;
        files::sync()
    })();
    if res.is_err() {
        let _ = files::remove(&tmp);
    }
    trees::say(path, res)
}

fn url_is_safe_to_open(url: &str) -> bool {
    !url.is_empty() && url.bytes().all(|b| (0x21..=0x7E).contains(&b))
}

fn shorten_middle(text: &str, max_w: i32) -> String {
    if Font::Ui.width(text) <= max_w {
        return String::from(text);
    }
    let dots_w = Font::Ui.width("...");
    let half = ((max_w - dots_w) / 2).max(12);
    let head_end = Font::Ui.fitting(text, half);
    let mut tail_start = text.len();
    while tail_start > head_end {
        let prev = text[..tail_start].chars().next_back().map_or(0, char::len_utf8);
        let cand = tail_start - prev;
        if Font::Ui.width(&text[cand..]) > half {
            break;
        }
        tail_start = cand;
    }
    format!("{}...{}", &text[..head_end], &text[tail_start..])
}

/// Line 1 shows the scheme and host with the END of the host always visible; line 2 shows the rest shortened in the middle.
fn display_url_two_lines(url: &str, max_w: i32) -> (String, String) {
    let w = max_w.max(80);
    let (scheme_host, rest) = if let Some(i) = url.find("://") {
        let after = i + 3;
        let end = url[after..].find(['/', '?', '#']).map_or(url.len(), |s| after + s);
        (&url[..end], &url[end..])
    } else {
        (url, "")
    };
    let line1 = if Font::Ui.width(scheme_host) <= w {
        String::from(scheme_host)
    } else {
        let dots_w = Font::Ui.width("...");
        let tail_budget = (w - dots_w).max(24);
        let mut start = scheme_host.len();
        while start > 0 {
            let prev = scheme_host[..start].chars().next_back().map_or(0, char::len_utf8);
            let cand = start - prev;
            if Font::Ui.width(&scheme_host[cand..]) > tail_budget {
                break;
            }
            start = cand;
        }
        format!("...{}", &scheme_host[start..])
    };
    let line2 = if rest.is_empty() { String::new() } else { shorten_middle(rest, w) };
    (line1, line2)
}

#[derive(Clone, Copy)]
enum Tool {
    Sidebar,
    Prev,
    Next,
    ZoomOut,
    ZoomIn,
    Find,
    Save,
    Print,
    Width,
    Page,
    Hundred,
    Rotate,
    GoTo,
    Open,
}

struct PdfApp {
    path: String,
    read_only_chosen: bool,
    loading: Option<JoinHandle<Result<DocBytes, String>>>,
    data: Option<DocBytes>,
    /// Exact document bytes last read from or saved to disk for full external-change detection.
    orig_doc: Option<DocBytes>,
    reader: Option<Reader>,
    sizes: Vec<(f32, f32)>,
    message: String,
    foot_note: Option<(String, u64)>,
    dialog: Option<Dialog>,
    fit: Fit,
    scale: f32,
    turns: u8,
    scroll_x: f64,
    scroll_y: f64,
    sidebar_open: bool,
    sidebar_scroll: usize,
    page_edit: Option<Field>,
    more_open: bool,
    held: Option<(i32, i32)>,
    down_pos: Option<(i32, i32)>,
    mouse_at: Option<(i32, i32)>,
    hover_link: Option<Link>,
    hover_text: bool,
    hover_field: Option<(usize, u32)>,
    history: Vec<HistoryPlace>,
    cache: Vec<CachedPage>,
    looks: BTreeMap<usize, CachedLook>,
    cache_budget: usize,
    look_budget: usize,
    pixel_budget: usize,
    stamp: u64,
    last_area: Rect,
    foot_page_rect: Rect,
    pending_scale_at: Option<u64>,
    find: FindState,
    selection: Selection,
    /// Pages that were stopped because others waited.
    slow_draws: BTreeSet<usize>,
    slow_looks: BTreeSet<usize>,
    pending_copy: Option<(TextPos, TextPos)>,
    pending_tab: Option<(usize, bool, usize)>,
    form: FormState,
    /// Action requested while edits are still being applied or reloaded.
    after_apply: Option<AfterApply>,
    /// True once a document reload was started after `FILL` so we wait until `pdfread` finishes.
    reloading: bool,
    /// True while reverting a failed reload so we never loop trying to reload broken bytes.
    reverting: bool,
    /// Incremented on each fill so old bitmaps and looks stay visible until redrawn for the new version.
    doc_gen: u64,
}

fn main(_: u64) -> u32 {
    let mut app = PdfApp {
        path: String::new(),
        read_only_chosen: false,
        loading: None,
        data: None,
        orig_doc: None,
        reader: None,
        sizes: Vec::new(),
        message: "Open a PDF document to read, search, fill forms or print.".into(),
        foot_note: None,
        dialog: None,
        fit: Fit::Width,
        scale: 1.0,
        turns: 0,
        scroll_x: 0.0,
        scroll_y: 0.0,
        sidebar_open: false,
        sidebar_scroll: 0,
        page_edit: None,
        more_open: false,
        held: None,
        down_pos: None,
        mouse_at: None,
        hover_link: None,
        hover_text: false,
        hover_field: None,
        history: Vec::new(),
        cache: Vec::new(),
        looks: BTreeMap::new(),
        cache_budget: 8 << 20,
        look_budget: 2 << 20,
        pixel_budget: 64 * 64,
        stamp: 1,
        last_area: Rect::default(),
        foot_page_rect: Rect::default(),
        pending_scale_at: None,
        find: FindState::new(),
        selection: Selection::new(),
        slow_draws: BTreeSet::new(),
        slow_looks: BTreeSet::new(),
        pending_copy: None,
        pending_tab: None,
        form: FormState::new(),
        after_apply: None,
        reloading: false,
        reverting: false,
        doc_gen: 0,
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
    fn set_note(&mut self, msg: impl Into<String>) {
        self.foot_note = Some((msg.into(), time_ms().saturating_add(4000)));
    }

    fn is_applying(&self) -> bool {
        self.form.filling || self.reloading || !self.form.pending.is_empty()
    }

    fn look_after_loading(&mut self) -> bool {
        let Some(handle) = self.loading.take_if(|h| h.is_finished()) else {
            return false;
        };
        match handle.join() {
            Ok(doc) => {
                self.orig_doc = Some(doc.clone());
                self.data = Some(doc);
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
        self.looks.clear();
        self.selection.clear();
        self.pending_copy = None;
        self.pending_tab = None;
        self.slow_draws.clear();
        self.slow_looks.clear();
        self.find.close_bar();
        self.form = FormState::new();
        self.after_apply = None;
        self.history.clear();
        self.scroll_x = 0.0;
        self.scroll_y = 0.0;
        self.reloading = false;
        self.reverting = false;
        self.doc_gen = 0;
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

    fn same_group_radios(&self, f: &vayra_user::pdf::FormField) -> Vec<u32> {
        if f.name.is_empty() || !matches!(f.kind, FieldKind::Radio { .. }) {
            return Vec::new();
        }
        let mut ids = Vec::new();
        for cached in self.looks.values() {
            for other in &cached.data.fields {
                if other.id != f.id && other.name == f.name && matches!(other.kind, FieldKind::Radio { .. }) {
                    ids.push(other.id);
                }
            }
        }
        ids
    }

    fn try_activate_field(&mut self, page: usize, f: &vayra_user::pdf::FormField) {
        if let Some(why) = self.reader.as_ref().and_then(Reader::form_lock) {
            self.form.blur(false);
            self.set_note(FormState::fill_error_message(why));
            return;
        }
        let group = self.same_group_radios(f);
        self.form.activate_field(page, f, &group);
    }

    fn open_file(&mut self) {
        if windows::choose().is_err() {
            self.set_note("Could not open the file chooser");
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

    fn go_to_page_y(&mut self, page: usize, y_pt: Option<f32>, area: Rect, remember: bool) {
        if self.sizes.is_empty() {
            return;
        }
        if remember {
            let cur_layout = compute_layout(&self.sizes, self.scale, self.turns);
            let cur_p = page_at(&cur_layout, self.scroll_y + 10.0);
            let y_off = ((self.scroll_y - cur_layout.tops[cur_p] as f64) / self.scale.max(0.01) as f64).max(0.0) as f32;
            if self.history.len() >= MAX_HISTORY {
                self.history.remove(0);
            }
            self.history.push(HistoryPlace { page: cur_p, y_pt: y_off });
        }
        let page = page.min(self.sizes.len() - 1);
        let layout = compute_layout(&self.sizes, self.scale, self.turns);
        let offset = y_pt.unwrap_or(0.0).max(0.0) as f64 * self.scale as f64;
        self.scroll_y = (layout.tops[page] as f64 + offset - GAP as f64).max(0.0);
        self.clamp_scroll(area);
    }

    fn scroll_place_into_view(&mut self, page: usize, place: vayra_user::pdf::Place, area: Rect) {
        if page >= self.sizes.len() {
            return;
        }
        let layout = compute_layout(&self.sizes, self.scale, self.turns);
        let pr = page_rect(&layout, page, area, self.scroll_x, self.scroll_y);
        let r = place_to_rect(self.sizes[page], pr, self.scale, self.turns, place);
        if r.y < area.y + 8 || r.bottom() > area.bottom() - 8 {
            let target_y = self.scroll_y + (r.y - area.y) as f64 - area.h as f64 * 0.35;
            self.scroll_y = target_y;
            self.clamp_scroll(area);
        }
    }

    fn clamp_scroll(&mut self, area: Rect) {
        let layout = compute_layout(&self.sizes, self.scale, self.turns);
        let max_y = layout.total_h.saturating_sub(area.h as i64).max(0) as f64;
        self.scroll_y = self.scroll_y.clamp(0.0, max_y);
        let max_x = (layout.max_w.saturating_add(GAP * 2).saturating_sub(area.w as i64).max(0) as f64) * 0.5;
        self.scroll_x = self.scroll_x.clamp(-max_x, max_x);
    }

    fn target_scale(&self, page: usize, per_page_pixels: usize) -> Option<f32> {
        let &size = self.sizes.get(page)?;
        let limit = self.reader.as_ref().map_or(f32::INFINITY, |r| r.most_scale(page));
        fit_scale_for(size, self.scale.min(limit), per_page_pixels.min(self.pixel_budget))
    }

    fn has_exact(&self, page: usize, scale: f32) -> bool {
        self.cache
            .iter()
            .any(|c| c.page == page && c.turns == self.turns && c.gen == self.doc_gen && scale_matches(c.scale, scale))
    }

    fn touch_cache(&mut self, page: usize) -> Option<&CachedPage> {
        let pos = self.cache.iter().position(|c| c.page == page)?;
        self.stamp += 1;
        self.cache[pos].stamp = self.stamp;
        Some(&self.cache[pos])
    }

    fn insert_cache(&mut self, drawn: Drawn, visible: (usize, usize)) {
        let page = drawn.page;
        self.cache.retain(|c| c.page != page);
        self.stamp += 1;
        self.cache.push(CachedPage {
            page,
            scale: drawn.scale,
            turns: drawn.turns,
            gen: self.doc_gen,
            w: drawn.w,
            h: drawn.h,
            pixels: drawn.pixels,
            stamp: self.stamp,
        });
        self.forget_shown_values(page);
        let budget = self.cache_budget;
        let is_vis = |p: usize| p >= visible.0 && p <= visible.1;
        while self.cache.iter().map(CachedPage::bytes).sum::<usize>() > budget && self.cache.len() > 1 {
            let victim = self
                .cache
                .iter()
                .enumerate()
                .filter(|(_, c)| !is_vis(c.page))
                .min_by_key(|(_, c)| c.stamp)
                .map(|(i, _)| i)
                .or_else(|| {
                    if is_vis(page) {
                        self.cache.iter().enumerate().min_by_key(|(_, c)| c.stamp).map(|(i, _)| i)
                    } else {
                        self.cache.iter().position(|c| c.page == page)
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

    /// The values typed here are needed until both the picture and the fields of the page are of the new version.
    fn forget_shown_values(&mut self, page: usize) {
        let drawn = self.cache.iter().any(|c| c.page == page && c.gen == self.doc_gen);
        if let Some(look) = self.looks.get(&page).filter(|l| drawn && l.gen == self.doc_gen) {
            self.form.clear_drawn_page(&look.data, self.doc_gen);
        }
    }

    fn insert_look(&mut self, look: LookData, visible: (usize, usize)) {
        if self.find.needs_page(look.page) {
            self.find.scan_look(&look);
        }
        let page = look.page;
        self.stamp += 1;
        self.looks.insert(page, CachedLook { data: look, stamp: self.stamp, gen: self.doc_gen });
        self.forget_shown_values(page);
        let budget = self.look_budget;
        let is_vis = |p: usize| p >= visible.0 && p <= visible.1;
        while self.looks.values().map(|c| c.data.approx_bytes()).sum::<usize>() > budget && self.looks.len() > 1 {
            let victim = self
                .looks
                .iter()
                .filter(|(&p, _)| !is_vis(p))
                .min_by_key(|(_, c)| c.stamp)
                .map(|(&p, _)| p)
                .or_else(|| self.looks.iter().min_by_key(|(_, c)| c.stamp).map(|(&p, _)| p));
            match victim {
                Some(p) => {
                    if let Some(ev) = self.looks.remove(&p) {
                        self.selection.keep_if_needed(&ev.data);
                    }
                }
                None => break,
            }
        }
        self.advance_pending_tab(page);
    }

    fn advance_pending_tab(&mut self, arrived_page: usize) {
        let Some((mut want_page, back, origin)) = self.pending_tab else { return };
        if arrived_page != want_page {
            return;
        }
        let n = self.sizes.len();
        if n == 0 {
            self.pending_tab = None;
            return;
        }
        loop {
            if let Some(cached) = self.looks.get(&want_page) {
                if self.form.tab_continue(want_page, back, &cached.data).is_some() {
                    self.pending_tab = None;
                    return;
                }
            }
            let next = if back { (want_page + n - 1) % n } else { (want_page + 1) % n };
            if next == origin {
                self.pending_tab = None;
                return;
            }
            want_page = next;
            self.pending_tab = Some((want_page, back, origin));
            let known = self.looks.contains_key(&want_page);
            let bad = self.reader.as_ref().is_some_and(|r| r.is_look_bad(want_page));
            if !known && !bad {
                return;
            }
        }
    }

    fn try_finish_pending_copy(&mut self) {
        let Some((a, b)) = self.pending_copy else { return };
        let mut failed = false;
        for p in a.page..=b.page {
            let ready = self.looks.contains_key(&p) || self.selection.has_snapshot(p);
            let bad = self.reader.as_ref().is_some_and(|r| r.is_look_bad(p));
            if !ready && !bad {
                return;
            }
            failed |= bad && !ready;
        }
        self.pending_copy = None;
        let looks = &self.looks;
        if let Some(text) = self.selection.copy_text(|p| looks.get(&p).map(|c| &c.data)) {
            let _ = windows::copy(&text);
        }
        if failed {
            self.set_note("Some pages could not be read and were left out.");
        } else if self.foot_note.as_ref().is_some_and(|(m, _)| m == "Copying ...") {
            self.foot_note = None;
        }
    }

    fn poll_reader(&mut self, area: Rect) -> bool {
        let layout = compute_layout(&self.sizes, self.scale, self.turns);
        let vis = visible_range(&layout, self.scroll_y, area.h);
        let Some(reader) = &mut self.reader else { return false };
        match reader.poll() {
            Update::Busy => true,
            Update::Idle => {
                if self.reloading && !reader.is_busy() {
                    self.reloading = false;
                    self.reverting = false;
                    // Keep old looks alive for selection, find and focus; visible stale looks refresh automatically.
                    return true;
                }
                false
            }
            Update::Opened(sizes) => {
                self.sizes = sizes;
                self.cache_budget = cache_budget();
                self.look_budget = look_budget();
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
            Update::Look(look) => {
                self.insert_look(look, vis);
                self.try_finish_pending_copy();
                true
            }
            Update::LookFailed(page) => {
                self.find.mark_page_failed(page);
                self.advance_pending_tab(page);
                self.try_finish_pending_copy();
                true
            }
            Update::Filled(tail) => {
                self.form.filling = false;
                if tail.is_empty() {
                    self.form.in_flight_ids.clear();
                    return true;
                }
                if let Some(ref mut doc) = self.data {
                    if doc.tails_len().saturating_add(tail.len()) > (free_memory() / 4) as usize || doc.tails_len().saturating_add(tail.len()) > MAX_FILL_BYTES {
                        self.form.revert_in_flight();
                        self.after_apply = None;
                        self.set_note("This entry was not kept. Save the file and open it again to go on.");
                    } else {
                        doc.tails.push(tail);
                        self.form.dirty = true;
                        self.doc_gen = self.doc_gen.wrapping_add(1);
                        self.form.mark_applied_gen(self.doc_gen);
                        let cloned = doc.clone();
                        self.reloading = true;
                        self.reverting = false;
                        let started = self.reader.as_mut().is_some_and(|r| r.reload_bytes(cloned));
                        if !started {
                            let _ = doc.tails.pop();
                            self.form.dirty = !doc.tails.is_empty();
                            self.form.revert_in_flight();
                            self.after_apply = None;
                            self.reloading = false;
                            self.set_note("The entry could not be applied");
                        }
                    }
                }
                true
            }
            Update::FillFailed(why) => {
                self.form.filling = false;
                self.form.revert_in_flight();
                self.after_apply = None;
                self.set_note(FormState::fill_error_message(why));
                true
            }
            Update::ReloadFailed => {
                self.form.filling = false;
                self.form.revert_in_flight();
                self.after_apply = None;
                self.reloading = false;
                if !self.reverting {
                    if let Some(ref mut doc) = self.data {
                        let _ = doc.tails.pop();
                        self.form.dirty = !doc.tails.is_empty();
                        self.doc_gen = self.doc_gen.wrapping_add(1);
                        let reverted = doc.clone();
                        self.reverting = true;
                        let started = self.reader.as_mut().is_some_and(|r| r.reload_bytes(reverted));
                        self.reloading = started;
                        if !started {
                            self.reverting = false;
                        }
                    }
                    self.set_note("The entry could not be applied");
                }
                true
            }
        }
    }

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
        let per_vis_px = (budget / 4 / vis_count).min(px_budget).max(64 * 64);

        let mut needed_vis_draw = Vec::new();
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
                needed_vis_draw.push((p, scale));
            }
        }

        let needed_vis_look: Vec<usize> = (first..=last)
            .filter(|&p| self.looks.get(&p).is_none_or(|c| c.gen != self.doc_gen) && self.reader.as_ref().is_some_and(|r| !r.is_look_bad(p)))
            .collect();

        let pending_copy_page = self.pending_copy.and_then(|(a, b)| {
            (a.page..=b.page).find(|&p| {
                !self.looks.contains_key(&p) && !self.selection.has_snapshot(p) && self.reader.as_ref().is_some_and(|r| !r.is_look_bad(p))
            })
        });
        let pending_tab_page = self.pending_tab.map(|(p, _, _)| p).filter(|&p| !self.looks.contains_key(&p) && self.reader.as_ref().is_some_and(|r| !r.is_look_bad(p)));

        // Preempt slow off-screen drawing or background look when a higher-priority job waits.
        if let Some((job, elapsed)) = self.reader.as_ref().and_then(Reader::in_flight) {
            let (Job::Draw(on) | Job::Look(on)) = job else { return Some(40) };
            let looking = matches!(job, Job::Look(_));
            let visible = on >= first && on <= last;
            // What waits for this page to be done. Its own other half does not count, and neither do pages known to be slow.
            let draw_waits = needed_vis_draw.iter().any(|d| (looking || d.0 != on) && !self.slow_draws.contains(&d.0));
            let look_waits = needed_vis_look.iter().any(|&p| p != on && !self.slow_looks.contains(&p));
            let asked_waits = [pending_copy_page, pending_tab_page].into_iter().flatten().any(|p| p != on);
            let search_waits = (visible || looking) && self.find.waits_besides(on);
            let anything = draw_waits || look_waits || asked_waits || search_waits || !self.form.pending.is_empty();
            let should_preempt = anything && elapsed >= PREEMPT_MS;
            if should_preempt {
                if let Some(r) = &mut self.reader {
                    if r.cancel_current() {
                        // It gets its turn again when nothing else is left to do.
                        if looking {
                            self.slow_looks.insert(on);
                            self.find.put_last(on);
                        } else {
                            self.slow_draws.insert(on);
                        }
                        return Some(40);
                    }
                }
            }
        }

        if self.reader.as_ref().is_none_or(|r| r.is_busy() || r.is_dead()) {
            return None;
        }

        // Priority 1: queued form fills.
        if !self.form.pending.is_empty() && !self.reloading {
            let batch = core::mem::take(&mut self.form.pending);
            if let Some(reader) = &mut self.reader {
                if reader.fill(&batch) {
                    self.form.in_flight_ids = batch.iter().map(|(id, _)| *id).collect();
                    self.form.filling = true;
                    return Some(40);
                }
                self.form.pending = batch;
            }
        }

        // Priority 2: visible page bitmaps.
        for &(p, scale) in needed_vis_draw.iter().filter(|d| !self.slow_draws.contains(&d.0)) {
            if let Some(reader) = &mut self.reader {
                if reader.draw(p, scale, self.turns, px_budget) {
                    return Some(40);
                }
            }
        }

        // Priority 3: pending Ctrl+C / Tab looks, then visible page looks.
        if let Some(p) = pending_copy_page.or(pending_tab_page) {
            if let Some(reader) = &mut self.reader {
                if reader.look(p) {
                    return Some(40);
                }
            }
        }
        for &p in needed_vis_look.iter().filter(|p| !self.slow_looks.contains(p)) {
            if let Some(reader) = &mut self.reader {
                if reader.look(p) {
                    return Some(40);
                }
            }
        }

        // Priority 4: prefetch neighbors if they fit in remaining bitmap budget.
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
            if need_bytes <= budget.saturating_sub(used_bytes) {
                if let Some(reader) = &mut self.reader {
                    if reader.draw(p, scale, self.turns, px_budget) {
                        return Some(40);
                    }
                }
            }
        }

        // Priority 5: background search across remaining pages (skipping already-failed pages and borrowing cached looks).
        while let Some(p) = self.find.next_page_to_scan() {
            if self.reader.as_ref().is_some_and(|r| r.is_look_bad(p)) {
                self.find.mark_page_failed(p);
                continue;
            }
            if let Some(cached) = self.looks.get(&p) {
                self.find.scan_look(&cached.data);
                continue;
            }
            if let Some(reader) = &mut self.reader {
                if reader.look(p) {
                    return Some(40);
                }
            }
            break;
        }

        // Priority 6: visible pages that took too long while others waited.
        if let Some(reader) = &mut self.reader {
            let started = needed_vis_draw.iter().any(|&(p, scale)| reader.draw(p, scale, self.turns, px_budget)) || needed_vis_look.iter().any(|&p| reader.look(p));
            if started {
                return Some(40);
            }
        }
        None
    }

    fn request_save(&mut self, after: AfterSave, ui: &mut Ui) {
        self.form.commit_active();
        if self.read_only_chosen {
            self.set_note("Open from Files to save changes.");
            return;
        }
        if self.path.is_empty() || self.data.is_none() {
            return;
        }
        if self.is_applying() {
            self.after_apply = Some(AfterApply::Save(after));
            self.set_note("Saving ...");
            return;
        }
        self.start_save(after, ui);
    }

    fn start_save(&mut self, after: AfterSave, ui: &mut Ui) {
        if self.path.is_empty() || self.data.is_none() {
            return;
        }
        if let Some(ref orig) = self.orig_doc {
            if !file_equals_doc(&self.path, orig) {
                self.dialog = Some(Dialog::ReplaceExternal(after));
                return;
            }
        }
        self.finish_save(after, ui);
    }

    fn finish_save(&mut self, after: AfterSave, ui: &mut Ui) {
        let Some(ref doc) = self.data else { return };
        match save_doc_parts(&self.path, doc) {
            Ok(()) => {
                self.orig_doc = Some(doc.clone());
                self.form.dirty = false;
                self.set_note("Saved");
                match after {
                    AfterSave::Stay => {}
                    AfterSave::Close => ui.quit = true,
                    AfterSave::Print => {
                        let _ = windows::print(&self.path);
                    }
                }
            }
            Err(why) => {
                self.dialog = Some(Dialog::Notice("Could not save".into(), why));
            }
        }
    }

    fn request_print(&mut self) {
        self.form.commit_active();
        if self.path.is_empty() || self.read_only_chosen {
            if self.read_only_chosen {
                self.set_note("Open from Files to print.");
            }
            return;
        }
        if self.is_applying() {
            self.after_apply = Some(AfterApply::Print);
            return;
        }
        self.start_print();
    }

    fn start_print(&mut self) {
        if self.path.is_empty() {
            return;
        }
        if self.form.dirty {
            self.dialog = Some(Dialog::SaveBeforePrint);
        } else {
            let _ = windows::print(&self.path);
        }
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
            Dialog::OpenWeb(url) => {
                let mut inside = ui.dialog(170, "Open this address in the Browser?");
                let row = inside.cut_bottom(34);
                let (l1, l2) = display_url_two_lines(&url, inside.w - 4);
                ui.canvas.label(inside.cut_top(22), &l1, Font::Ui, ui.theme.text);
                if !l2.is_empty() {
                    ui.canvas.label(inside.cut_top(22), &l2, Font::Ui, ui.theme.text);
                }
                let enter = ui.key().is_some_and(|k| k.code == key::ENTER);
                let esc = ui.key().is_some_and(|k| k.code == key::ESC);
                let open = ui.main_button(Rect::new(row.right() - 104, row.y, 104, row.h), "Open", ui.theme.button) || enter;
                let cancel = ui.button(Rect::new(row.right() - 216, row.y, 104, row.h), "Cancel", true) || esc;
                if open {
                    if url_is_safe_to_open(&url) {
                        let _ = windows::launch("browser", &[&url]);
                    } else {
                        self.set_note("This address cannot be opened");
                    }
                    ui.wake_in(0);
                } else if cancel {
                    ui.wake_in(0);
                } else {
                    self.dialog = Some(Dialog::OpenWeb(url));
                }
            }
            Dialog::MailTo(url) => {
                let shown = if url.len() >= 7 && url[..7].eq_ignore_ascii_case("mailto:") { &url[7..] } else { &url };
                match ui.ask("Email address", shown, &["Cancel", "Copy"], false) {
                    Some(1) => {
                        let _ = windows::copy(shown);
                        ui.wake_in(0);
                    }
                    Some(_) => ui.wake_in(0),
                    None => self.dialog = Some(Dialog::MailTo(url)),
                }
            }
            Dialog::UnsavedClose => match ui.ask("Save changes?", "Your form changes are not saved.", &["Cancel", "Discard", "Save"], false) {
                Some(0) => ui.wake_in(0),
                Some(1) => ui.quit = true,
                Some(2) => self.request_save(AfterSave::Close, ui),
                _ => self.dialog = Some(Dialog::UnsavedClose),
            },
            Dialog::SaveBeforePrint => match ui.ask("Save changes?", "Save the changes before printing?", &["Cancel", "Save and print"], false) {
                Some(1) => self.request_save(AfterSave::Print, ui),
                Some(0) => ui.wake_in(0),
                _ => self.dialog = Some(Dialog::SaveBeforePrint),
            },
            Dialog::ReplaceExternal(after) => match ui.ask("Replace the file?", "The file was changed by another program. Replace it?", &["Cancel", "Replace"], true) {
                Some(1) => self.finish_save(after, ui),
                Some(0) => ui.wake_in(0),
                _ => self.dialog = Some(Dialog::ReplaceExternal(after)),
            },
            Dialog::Notice(title, msg) => match ui.ask(&title, &msg, &["OK"], false) {
                Some(_) => ui.wake_in(0),
                None => self.dialog = Some(Dialog::Notice(title, msg)),
            },
        }
        true
    }

    fn update_hover(&mut self, area: Rect) {
        self.hover_link = None;
        self.hover_text = false;
        self.hover_field = None;
        let Some((sx, sy)) = self.mouse_at else { return };
        let layout = compute_layout(&self.sizes, self.scale, self.turns);
        let Some((p, pr)) = hit_page(&layout, area, self.scroll_x, self.scroll_y, sx, sy) else { return };
        let Some(cached) = self.looks.get(&p) else { return };
        let (px, py) = screen_to_pt(self.sizes[p], pr, self.scale, self.turns, sx as f32, sy as f32);
        if let Some(f) = cached.data.fields.iter().find(|f| !f.read_only && rect_contains_pt(f.place, px, py)) {
            self.hover_field = Some((p, f.id));
            return;
        }
        if let Some(link) = cached.data.links.iter().find(|l| rect_contains_pt(l.place, px, py)) {
            self.hover_link = Some(link.clone());
            return;
        }
        if hit_char(&cached.data.places, &cached.data.text, px, py, true).is_some() {
            self.hover_text = true;
        }
    }

    fn extend_selection_at(&mut self, area: Rect, x: i32, y: i32) {
        let layout = compute_layout(&self.sizes, self.scale, self.turns);
        let cx = x.clamp(area.x + 2, area.right().saturating_sub(2).max(area.x + 2));
        let cy = y.clamp(area.y + 2, area.bottom().saturating_sub(2).max(area.y + 2));
        if let Some((p, pr)) = hit_page(&layout, area, self.scroll_x, self.scroll_y, cx, cy) {
            if let Some(cached) = self.looks.get(&p) {
                let (px, py) = screen_to_pt(self.sizes[p], pr, self.scale, self.turns, cx as f32, cy as f32);
                if let Some(idx) = hit_char(&cached.data.places, &cached.data.text, px, py, false) {
                    self.selection.extend_to(p, idx);
                }
            }
        }
    }

    fn handle_mouse(&mut self, ui: &mut Ui, area: Rect) {
        if self.sizes.is_empty() {
            return;
        }
        match ui.event {
            Event::Down { x, y, clicks } if area.contains(x, y) => {
                self.down_pos = Some((x, y));
                self.mouse_at = Some((x, y));
                self.find.active = false;
                let layout = compute_layout(&self.sizes, self.scale, self.turns);
                // Let clicks inside an open choice dropdown reach the menu before blurring.
                if let Some(menu) = &self.form.choice {
                    if menu.page < self.sizes.len() {
                        let mpr = page_rect(&layout, menu.page, area, self.scroll_x, self.scroll_y);
                        if let Some((_, pr)) = self.form.choice_popup_rect(ui.area, self.sizes[menu.page], mpr, self.scale, self.turns) {
                            if pr.contains(x, y) {
                                self.held = None;
                                ui.wake_in(0);
                                return;
                            }
                        }
                    }
                }
                if let Some((p, pr)) = hit_page(&layout, area, self.scroll_x, self.scroll_y, x, y) {
                    if let Some(cached) = self.looks.get(&p) {
                        let (px, py) = screen_to_pt(self.sizes[p], pr, self.scale, self.turns, x as f32, y as f32);
                        // Form field click takes precedence over text selection/pan.
                        if let Some(f) = cached.data.fields.iter().find(|f| !f.read_only && rect_contains_pt(f.place, px, py)).cloned() {
                            self.selection.clear();
                            self.pending_copy = None;
                            self.try_activate_field(p, &f);
                            self.held = None;
                            ui.wake_in(0);
                            return;
                        }
                        self.form.blur(true);
                        if cached.data.links.iter().any(|l| rect_contains_pt(l.place, px, py)) {
                            self.held = None;
                            return;
                        }
                        if let Some(idx) = hit_char(&cached.data.places, &cached.data.text, px, py, true) {
                            let shift = ui.modifiers & windows::SHIFT != 0;
                            self.pending_copy = None;
                            if clicks >= 3 {
                                let (a, b) = line_bounds(&cached.data.text, idx);
                                self.selection.select_range(p, a, b);
                            } else if clicks == 2 {
                                let (a, b) = word_bounds(&cached.data.text, idx);
                                self.selection.select_range(p, a, b);
                            } else if shift {
                                self.selection.shift_click(p, idx);
                            } else {
                                self.selection.begin_drag(p, idx);
                            }
                            self.held = None;
                            ui.wake_in(0);
                            return;
                        }
                    }
                }
                self.form.blur(true);
                self.selection.clear();
                self.pending_copy = None;
                self.held = Some((x, y));
            }
            Event::Drag { x, y } => {
                self.mouse_at = Some((x, y));
                if self.selection.dragging {
                    self.extend_selection_at(area, x, y);
                } else if let Some((ox, oy)) = self.held.replace((x, y)) {
                    self.scroll_x -= (x - ox) as f64;
                    self.scroll_y -= (y - oy) as f64;
                    self.clamp_scroll(area);
                } else {
                    self.held = None;
                }
            }
            Event::Up => {
                if let Some((dx, dy)) = self.down_pos.take() {
                    let moved = self.mouse_at.is_some_and(|(mx, my)| (mx - dx).abs() > 4 || (my - dy).abs() > 4);
                    if !moved && !self.selection.dragging {
                        let layout = compute_layout(&self.sizes, self.scale, self.turns);
                        if let Some((p, pr)) = hit_page(&layout, area, self.scroll_x, self.scroll_y, dx, dy) {
                            if let Some(cached) = self.looks.get(&p) {
                                let (px, py) = screen_to_pt(self.sizes[p], pr, self.scale, self.turns, dx as f32, dy as f32);
                                if let Some(link) = cached.data.links.iter().find(|l| rect_contains_pt(l.place, px, py)).cloned() {
                                    match link.to {
                                        Target::Page { page, y } => self.go_to_page_y(page, y, area, true),
                                        Target::Web(url) if url.len() >= 7 && url[..7].eq_ignore_ascii_case("mailto:") => {
                                            self.dialog = Some(Dialog::MailTo(url));
                                        }
                                        Target::Web(url) if url_is_safe_to_open(&url) => {
                                            self.dialog = Some(Dialog::OpenWeb(url));
                                        }
                                        Target::Web(_) => self.set_note("This address cannot be opened"),
                                    }
                                    ui.wake_in(0);
                                }
                            }
                        }
                    }
                }
                self.selection.dragging = false;
                self.held = None;
            }
            Event::Wheel(steps) => {
                if self.form.choice.is_none() {
                    self.scroll_y += steps as f64 * WHEEL_PX;
                    self.clamp_scroll(area);
                }
            }
            _ => {}
        }
    }

    fn handle_keys(&mut self, ui: &mut Ui, area: Rect) {
        let Some(k) = ui.key() else { return };
        if k.code == key::TAB {
            if let Some(why) = self.reader.as_ref().and_then(Reader::form_lock) {
                if self.looks.values().any(|l| !l.data.fields.is_empty()) {
                    self.set_note(FormState::fill_error_message(why));
                    ui.wake_in(0);
                }
                return;
            }
            let cur = self.current_page(area);
            let origin = self.form.focus.map_or(cur, |f| f.page);
            let looks = &self.looks;
            let reader = self.reader.as_ref();
            let res = self.form.tab_next(
                k.shift(),
                cur,
                self.sizes.len(),
                |p| looks.get(&p).map(|c| &c.data),
                |p| reader.is_some_and(|r| r.is_look_bad(p)),
            );
            match res {
                TabResult::NeedLook(p) => self.pending_tab = Some((p, k.shift(), origin)),
                TabResult::Focused(_) | TabResult::None => self.pending_tab = None,
            }
            ui.wake_in(0);
            return;
        }
        // Global shortcuts allowed even when focus is on a field.
        match k.shortcut() {
            Some(b'f') => {
                self.find.open_bar(self.current_page(area), self.sizes.len());
                self.form.blur(true);
                ui.wake_in(0);
                return;
            }
            Some(b's') => {
                self.request_save(AfterSave::Stay, ui);
                ui.wake_in(0);
                return;
            }
            Some(b'p') => {
                self.request_print();
                ui.wake_in(0);
                return;
            }
            _ => {}
        }
        if k.code == KEY_F3 {
            if self.find.open {
                self.find.step(k.shift());
                ui.wake_in(0);
                return;
            } else if self.find.has_query() {
                self.find.open_bar(self.current_page(area), self.sizes.len());
                self.form.blur(true);
                ui.wake_in(0);
                return;
            }
        }
        // When a text field, choice list, page field, or Find field holds the keyboard, do not run viewer keys.
        if self.form.has_keyboard() || (self.find.open && self.find.active) || self.page_edit.is_some() {
            return;
        }
        if let Some(foc) = self.form.focus {
            if k.typed() == Some(' ') || k.code == key::ENTER {
                if let Some(f) = self.looks.get(&foc.page).and_then(|l| l.data.fields.iter().find(|f| f.id == foc.id)).cloned() {
                    if matches!(f.kind, vayra_user::pdf::FieldKind::Check { .. } | vayra_user::pdf::FieldKind::Radio { .. } | vayra_user::pdf::FieldKind::Choice { .. }) {
                        self.try_activate_field(foc.page, &f);
                        ui.wake_in(0);
                        return;
                    }
                }
            }
        }

        let page_step = (area.h as f64 * 0.9).max(64.0);
        let mut acted = true;
        match (k.code, k.typed()) {
            _ if k.shortcut() == Some(b'g') => {
                self.dialog = Some(Dialog::GoTo { field: Field::new(&format!("{}", self.current_page(area) + 1)) });
            }
            _ if k.shortcut() == Some(b'a') => {
                let p = self.current_page(area);
                if let Some(cached) = self.looks.get(&p) {
                    if cached.data.text.is_empty() {
                        self.set_note("This page has no text");
                    } else {
                        self.selection.select_all_page(p, cached.data.text.len());
                        self.pending_copy = None;
                    }
                } else {
                    self.set_note("This page has no text");
                }
            }
            _ if k.shortcut() == Some(b'c') => {
                let (a, b) = self.selection.ordered();
                if a != b {
                    let mut missing = false;
                    for p in a.page..=b.page {
                        if let Some(c) = self.looks.get(&p) {
                            self.selection.keep_if_needed(&c.data);
                        } else if !self.selection.has_snapshot(p) && self.reader.as_ref().is_some_and(|r| !r.is_look_bad(p)) {
                            missing = true;
                        }
                    }
                    if missing {
                        self.pending_copy = Some((a, b));
                        self.set_note("Copying ...");
                    } else {
                        self.pending_copy = Some((a, b));
                        self.try_finish_pending_copy();
                    }
                }
            }
            (key::LEFT, _) if k.modifiers & ALT != 0 => {
                if let Some(prev) = self.history.pop() {
                    self.go_to_page_y(prev.page, Some(prev.y_pt), area, false);
                }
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

    fn draw_toolbar(&mut self, ui: &mut Ui, area: &mut Rect, cur: usize) -> Option<Tool> {
        let has_pages = !self.sizes.is_empty();
        let can_print = !self.path.is_empty() && !self.read_only_chosen;
        let show_save = !self.read_only_chosen && (self.form.dirty || self.form.has_unsaved_work(self.reloading));
        let t = ui.theme;

        // Narrow windows move actions into the toolkit's automatic overflow menu.
        if area.w < 540 {
            let mut tools: Vec<UiTool<'_>> = Vec::with_capacity(14);
            let mut map: Vec<Tool> = Vec::with_capacity(14);
            tools.push(UiTool::Icon { icon: "sidebar", name: "Sidebar", enabled: has_pages, on: self.sidebar_open });
            map.push(Tool::Sidebar);
            tools.push(UiTool::Line);
            map.push(Tool::Sidebar);
            tools.push(UiTool::Icon { icon: "chevron-up", name: "Previous page  PageUp", enabled: has_pages && cur > 0, on: false });
            map.push(Tool::Prev);
            tools.push(UiTool::Icon { icon: "chevron-down", name: "Next page  PageDown", enabled: has_pages && cur + 1 < self.sizes.len(), on: false });
            map.push(Tool::Next);
            tools.push(UiTool::Line);
            map.push(Tool::Sidebar);
            tools.push(UiTool::Icon { icon: "zoom-out", name: "Zoom out  -", enabled: has_pages, on: false });
            map.push(Tool::ZoomOut);
            tools.push(UiTool::Icon { icon: "zoom-in", name: "Zoom in  +", enabled: has_pages, on: false });
            map.push(Tool::ZoomIn);
            tools.push(UiTool::Icon { icon: "fit", name: "Fit width  W", enabled: has_pages, on: has_pages && matches!(self.fit, Fit::Width) });
            map.push(Tool::Width);
            tools.push(UiTool::Icon { icon: "search", name: "Find  Ctrl+F", enabled: has_pages, on: self.find.open });
            map.push(Tool::Find);
            if show_save {
                tools.push(UiTool::Main { label: "Save", enabled: !self.path.is_empty() });
                map.push(Tool::Save);
            }
            tools.push(UiTool::Icon { icon: "print", name: "Print  Ctrl+P", enabled: can_print, on: false });
            map.push(Tool::Print);
            tools.push(UiTool::Icon { icon: "rotate", name: "Rotate  R", enabled: has_pages, on: false });
            map.push(Tool::Rotate);
            tools.push(UiTool::Text { label: "Fit page", enabled: has_pages });
            map.push(Tool::Page);
            tools.push(UiTool::Text { label: "100%", enabled: has_pages });
            map.push(Tool::Hundred);
            tools.push(UiTool::Text { label: "Go to page", enabled: has_pages });
            map.push(Tool::GoTo);
            tools.push(UiTool::Icon { icon: "open", name: "Open PDF", enabled: true, on: false });
            map.push(Tool::Open);
            return ui.tools(area, &tools).and_then(|i| map.get(i).copied());
        }

        const H: i32 = 46;
        const BTN: i32 = 32;
        const GAP: i32 = 4;
        const PAD: i32 = 8;
        let bar = area.cut_top(H);
        let y = bar.y + (H - BTN) / 2;
        ui.canvas.fill(Rect::new(bar.x, bar.bottom() - 1, bar.w, 1), t.line);

        let more_r = Rect::new(bar.right() - PAD - BTN, y, BTN, BTN);
        let mut chosen = None;
        if self.more_open {
            let pct_is_100 = (self.scale - 1.0).abs() < 0.01;
            let items = [
                MenuItem { label: "Fit width  W", icon: Some("fit"), enabled: has_pages, checked: has_pages && matches!(self.fit, Fit::Width), line: false },
                MenuItem { label: "Fit page  P", icon: None, enabled: has_pages, checked: has_pages && matches!(self.fit, Fit::Page), line: false },
                MenuItem { label: "Actual size (100%)  1", icon: None, enabled: has_pages, checked: has_pages && pct_is_100, line: false },
                MenuItem { label: "Rotate right  R", icon: Some("rotate"), enabled: has_pages, checked: false, line: true },
                MenuItem { label: "Go to page  Ctrl+G", icon: None, enabled: has_pages, checked: false, line: false },
                MenuItem { label: "Save  Ctrl+S", icon: Some("save"), enabled: !self.path.is_empty() && !self.read_only_chosen, checked: false, line: true },
                MenuItem { label: "Print  Ctrl+P", icon: Some("print"), enabled: can_print, checked: false, line: false },
                MenuItem { label: "Show sidebar", icon: Some("sidebar"), enabled: has_pages, checked: self.sidebar_open, line: false },
                MenuItem { label: "Open PDF", icon: Some("open"), enabled: true, checked: false, line: true },
            ];
            if let Some(pick) = ui.menu((more_r.right(), more_r.bottom() + 4), &items) {
                self.more_open = false;
                chosen = match pick {
                    Some(0) => Some(Tool::Width),
                    Some(1) => Some(Tool::Page),
                    Some(2) => Some(Tool::Hundred),
                    Some(3) => Some(Tool::Rotate),
                    Some(4) => Some(Tool::GoTo),
                    Some(5) => Some(Tool::Save),
                    Some(6) => Some(Tool::Print),
                    Some(7) => Some(Tool::Sidebar),
                    Some(8) => Some(Tool::Open),
                    _ => None,
                };
            }
        }

        let sep = |ui: &mut Ui, x: &mut i32| {
            *x += 4;
            ui.canvas.fill(Rect::new(*x, bar.y + (H - 20) / 2, 1, 20), t.line);
            *x += 9;
        };

        let mut x = bar.x + PAD;
        if ui.icon_button(Rect::new(x, y, BTN, BTN), "sidebar", "Sidebar", has_pages, self.sidebar_open) {
            chosen = Some(Tool::Sidebar);
        }
        x += BTN;
        sep(ui, &mut x);

        if ui.icon_button(Rect::new(x, y, BTN, BTN), "chevron-up", "Previous page  PageUp", has_pages && cur > 0, false) {
            chosen = Some(Tool::Prev);
        }
        x += BTN + GAP;

        // Inline editable page field: "3 / 12".
        let page_box = Rect::new(x, y + 2, 42, 28);
        let total_text = if has_pages { format!("/ {}", self.sizes.len()) } else { String::from("/ —") };
        let total_w = Font::Small.width(&total_text);
        if has_pages && ui.pressed(page_box).is_some() && self.page_edit.is_none() {
            self.page_edit = Some(Field::new(&format!("{}", cur + 1)));
            self.form.blur(true);
            self.find.active = false;
        } else if let Event::Down { x: mx, y: my, .. } = ui.event {
            if self.page_edit.is_some() && !page_box.contains(mx, my) {
                self.page_edit = None;
            }
        }
        if let Some(mut field) = self.page_edit.take() {
            let k = ui.key();
            if k.is_some_and(|k| k.code == key::ESC) {
                ui.hold_event();
            } else if ui.field(page_box, &mut field) {
                if let Ok(n) = field.text.trim().parse::<usize>() {
                    if n >= 1 {
                        self.go_to_page(n - 1, area.moved(0, 0));
                    }
                }
                ui.hold_event();
            } else {
                if k.is_some() {
                    ui.hold_event();
                }
                self.page_edit = Some(field);
            }
        } else {
            let over = has_pages && ui.is_over(page_box);
            ui.canvas.round(page_box, 8, if over { t.hover } else { t.card });
            let cur_text = if has_pages { format!("{}", cur + 1) } else { String::from("—") };
            ui.canvas.centered(page_box, &cur_text, Font::Small, if has_pages { t.text } else { t.muted });
        }
        x = page_box.right() + 6;
        ui.canvas.label(Rect::new(x, y, total_w, BTN), &total_text, Font::Small, t.muted);
        x += total_w + GAP;
        if ui.icon_button(Rect::new(x, y, BTN, BTN), "chevron-down", "Next page  PageDown", has_pages && cur + 1 < self.sizes.len(), false) {
            chosen = Some(Tool::Next);
        }
        x += BTN;
        sep(ui, &mut x);

        if ui.icon_button(Rect::new(x, y, BTN, BTN), "zoom-out", "Zoom out  -", has_pages, false) {
            chosen = Some(Tool::ZoomOut);
        }
        x += BTN + GAP;
        let pct_r = Rect::new(x, y, 48, BTN);
        let pct_text = if has_pages { format!("{}%", (self.scale * 100.0 + 0.5) as i32) } else { String::from("—") };
        if has_pages && ui.is_over(pct_r) {
            ui.canvas.round(pct_r, 8, t.hover);
        }
        ui.canvas.centered(pct_r, &pct_text, Font::Small, if has_pages { t.text } else { t.muted });
        if has_pages && ui.pressed(pct_r).is_some() {
            chosen = Some(Tool::Hundred);
        }
        x += 48 + GAP;
        if ui.icon_button(Rect::new(x, y, BTN, BTN), "zoom-in", "Zoom in  +", has_pages, false) {
            chosen = Some(Tool::ZoomIn);
        }
        x += BTN + GAP;
        if ui.icon_button(Rect::new(x, y, BTN, BTN), "fit", "Fit width  W", has_pages, has_pages && matches!(self.fit, Fit::Width)) {
            chosen = Some(Tool::Width);
        }
        x += BTN;
        sep(ui, &mut x);

        if ui.icon_button(Rect::new(x, y, BTN, BTN), "search", "Find  Ctrl+F", has_pages, self.find.open) {
            chosen = Some(Tool::Find);
        }
        x += BTN + GAP;
        if ui.icon_button(Rect::new(x, y, BTN, BTN), "print", "Print  Ctrl+P", can_print, false) {
            chosen = Some(Tool::Print);
        }

        let mut rx = more_r.x - GAP;
        if show_save {
            let save_w = 64;
            let save_r = Rect::new(rx - save_w, y, save_w, BTN);
            if ui.main_button(save_r, "Save", t.button) {
                chosen = Some(Tool::Save);
            }
            rx = save_r.x - GAP;
        }
        let _ = rx;
        if ui.icon_button(more_r, "more", "More", true, self.more_open) {
            self.more_open = !self.more_open;
        }
        chosen
    }

    fn draw_notice_banner(&self, ui: &mut Ui, area: &mut Rect) {
        let notice = if !self.sizes.is_empty() {
            if let Some(why) = self.reader.as_ref().and_then(Reader::form_lock) {
                let icon = match why {
                    FillFailure::Locked | FillFailure::Signed => "lock",
                    _ => "warning",
                };
                Some((icon, FormState::fill_error_message(why)))
            } else if self.reader.as_ref().is_some_and(Reader::is_dead) {
                Some(("warning", "This PDF is damaged or cannot be read"))
            } else {
                None
            }
        } else {
            None
        };
        let Some((icon, text)) = notice else { return };
        let t = ui.theme;
        let room = (area.w - 46).max(60);
        let lines = wrap_notice(text, room);
        let lh = Font::Small.height();
        let h = (lines.len() as i32 * lh + 10).max(30);
        let banner = area.cut_top(h);
        let bg = mix(t.amber, t.window, if t.is_light() { 228 } else { 220 });
        ui.canvas.fill(banner, bg);
        ui.canvas.fill(Rect::new(banner.x, banner.bottom() - 1, banner.w, 1), t.line);
        ui.canvas.symbol(Rect::new(banner.x + 12, banner.y + (h - 16) / 2, 16, 16), icon, t.amber, t.amber);
        let mut y = banner.y + (h - lines.len() as i32 * lh) / 2;
        for line in lines {
            ui.canvas.text(banner.x + 34, y, line, Font::Small, t.text);
            y += lh;
        }
    }

    fn draw_sidebar(&mut self, ui: &mut Ui, side: Rect, main_area: Rect, cur: usize) {
        let t = ui.theme;
        ui.canvas.fill(side, t.sidebar);
        ui.canvas.fill(Rect::new(side.right() - 1, side.y, 1, side.h), t.line);

        let held_wheel = matches!(ui.event, Event::Wheel(_))
            && ui.is_over(side);
        let wheel_steps = match (held_wheel, ui.event) {
            (true, Event::Wheel(s)) => {
                ui.event = Event::None;
                s
            }
            _ => 0,
        };
        let mut inner = Rect::new(side.x, side.y, (side.w - 1).max(0), side.h);
        let card_h = 112;
        let vis = (inner.h / card_h).max(1) as usize;
        let total = self.sizes.len();
        self.sidebar_scroll = self.sidebar_scroll.saturating_add_signed(wheel_steps as isize).min(total.saturating_sub(vis));
        let mut jump = None;
        let clip = ui.canvas.clip();
        ui.canvas.set_clip(inner.intersect(clip));

        for row_i in 0..vis + 1 {
            let p = self.sidebar_scroll + row_i;
            if p >= total {
                break;
            }
            let row_r = Rect::new(inner.x + 6, inner.y + 6 + row_i as i32 * card_h, (inner.w - 14).max(40), card_h - 4);
            if row_r.y >= inner.bottom() {
                break;
            }
            let is_cur = p == cur;
            ui.row(row_r, is_cur);
            if ui.pressed(row_r).is_some() {
                jump = Some(p);
            }
            let (pw, ph) = rotated_pt(self.sizes[p], self.turns);
            let max_w = (row_r.w - 28).clamp(24, 96) as f32;
            let max_h = (row_r.h - 28).clamp(24, 78) as f32;
            let s = (max_w / pw.max(1.0)).min(max_h / ph.max(1.0));
            let tw = (pw * s + 0.5).clamp(16.0, max_w) as i32;
            let th = (ph * s + 0.5).clamp(16.0, max_h) as i32;
            let tr = Rect::new(row_r.x + (row_r.w - tw) / 2, row_r.y + 6 + (max_h as i32 - th) / 2, tw, th);
            ui.canvas.shadow(tr, 2, 4, 35);
            ui.canvas.fill(tr, 0x00FF_FFFF);
            if let Some(c) = self.cache.iter().find(|c| c.page == p && c.turns == self.turns) {
                ui.canvas.picture(tr, &c.pixels, c.w as i32, c.h as i32);
            } else {
                let mut ly = tr.y + 8;
                while ly < tr.bottom() - 6 {
                    ui.canvas.fill(Rect::new(tr.x + 6, ly, (tr.w - 12).max(2), 2), 0x00E5_E7EB);
                    ly += 7;
                }
            }
            ui.canvas.outline(tr, 0, if is_cur { t.accent } else { t.line });
            let num = format!("{}", p + 1);
            ui.canvas.centered(Rect::new(row_r.x, row_r.bottom() - 18, row_r.w, 16), &num, Font::Small, if is_cur { t.accent } else { t.muted });
        }
        ui.canvas.set_clip(clip);
        ui.scrollbar(inner, self.sidebar_scroll, vis, total);
        if let Some(p) = jump {
            self.go_to_page(p, main_area);
            ui.wake_in(0);
        }
        if matches!(ui.event, Event::Down { x, y, .. } if side.contains(x, y)) {
            ui.hold_event();
        }
    }

    fn draw_pages(&mut self, ui: &mut Ui, area: Rect) {
        let t = ui.theme;
        let ground = if t.is_light() { t.card } else { t.sidebar };
        ui.canvas.fill(area, ground);
        if self.sizes.is_empty() {
            if self.dialog.is_none() {
                if self.path.is_empty() {
                    if ui.empty(area, "document", "No PDF open", &self.message, Some("Open PDF")) {
                        self.open_file();
                    }
                } else if self.loading.is_some() || self.reader.is_some() {
                    ui.canvas.centered(area, &self.message, Font::Ui, t.muted);
                } else {
                    let _ = ui.empty(area, "warning", &self.message, "Check that the file is valid and try again.", None);
                }
            }
            return;
        }
        let layout = compute_layout(&self.sizes, self.scale, self.turns);
        if self.hover_field.is_some() {
            // Field cursor is set per field rect below.
        } else if self.hover_link.is_some() {
            ui.cursor(area, Cursor::Pointer);
        } else if self.hover_text {
            ui.cursor(area, Cursor::Text);
        } else if layout.total_h > area.h as i64 || layout.max_w.saturating_add(GAP * 2) > area.w as i64 {
            ui.cursor(area, Cursor::Grab);
        }

        let clip = ui.canvas.clip();
        ui.canvas.set_clip(area.intersect(clip));
        let turns = self.turns;
        let scale = self.scale;
        let dead = self.reader.as_ref().is_some_and(Reader::is_dead);
        let in_flight = self.reader.as_ref().and_then(Reader::in_flight);

        let mut choice_drawn_page: Option<(usize, Rect)> = None;
        for p in 0..self.sizes.len() {
            let r = page_rect(&layout, p, area, self.scroll_x, self.scroll_y);
            if r.bottom() < area.y || r.y >= area.bottom() {
                continue;
            }
            ui.canvas.shadow(r, 0, 8, if t.is_light() { 44 } else { 75 });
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
                } else if in_flight.is_some_and(|(j, ms)| j == Job::Draw(p) && ms >= DRAWING_HINT_MS) {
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
            } else if in_flight.is_some_and(|(j, ms)| j == Job::Draw(p) && ms >= DRAWING_HINT_MS) {
                if !seen.is_empty() {
                    ui.canvas.centered(seen, "Drawing ...", Font::Ui, 0x0077_7777);
                }
            }

            let size = self.sizes[p];
            self.find.draw_highlights(ui, p, size, r, scale, turns);
            if let Some(cached) = self.looks.get_mut(&p) {
                self.stamp += 1;
                cached.stamp = self.stamp;
                self.selection.draw(ui, &cached.data, size, r, scale, turns);
                self.form.draw_page_fields(ui, &cached.data, size, r, scale, turns);
            }
            if self.form.choice.as_ref().is_some_and(|c| c.page == p) {
                choice_drawn_page = Some((p, r));
            }
        }
        if let Some((p, r)) = choice_drawn_page {
            if self.form.draw_choice_menu(ui, self.sizes[p], r, scale, turns, p) {
                ui.wake_in(0);
            }
        }
        ui.canvas.set_clip(clip);
    }
}

impl App for PdfApp {
    fn chosen(&mut self, ui: &mut Ui, file: Chosen) {
        self.path = file.path.clone();
        self.read_only_chosen = true;
        self.message = "Opening ...".into();
        let chosen = Arc::new(file);
        match thread::spawn(move || load_chosen_bytes(chosen)) {
            Ok(handle) => self.loading = Some(handle),
            Err(_) => self.message = "Not enough memory".into(),
        }
        ui.wake_in(0);
    }

    fn moved(&mut self, _ui: &mut Ui, at: Option<(i32, i32)>) -> bool {
        let prev_link = self.hover_link.clone();
        let prev_text = self.hover_text;
        let prev_field = self.hover_field;
        self.mouse_at = at;
        if !self.sizes.is_empty() && !self.last_area.is_empty() {
            self.update_hover(self.last_area);
        }
        self.hover_link != prev_link || self.hover_text != prev_text || self.hover_field != prev_field
    }

    fn close(&mut self, ui: &mut Ui) -> bool {
        if self.form.has_unsaved_work(self.reloading) {
            self.dialog = Some(Dialog::UnsavedClose);
            ui.wake_in(0);
            return false;
        }
        true
    }

    fn frame(&mut self, ui: &mut Ui) {
        ui.follow_mouse();
        let loaded = self.look_after_loading();
        let mut area = ui.area;
        let has_pages = !self.sizes.is_empty();
        let cur = self.current_page(area);
        let pressed = self.draw_toolbar(ui, &mut area, cur);

        let dialog_open = self.dialog.is_some() || self.form.multi_edit.is_some();
        let held_for_dialog = dialog_open.then(|| ui.hold_event());
        let (find_changed, find_step, find_close) = self.find.draw_bar(&mut area, ui);
        if let Some(ev) = held_for_dialog {
            ui.event = ev;
        }
        if find_changed {
            self.find.restart(self.find.field.text.clone(), self.current_page(area), self.sizes.len());
            ui.wake_in(0);
        }
        if let Some(back) = find_step {
            self.find.step(back);
            ui.event = Event::None;
            ui.wake_in(0);
        }
        if find_close {
            self.find.close_bar();
            ui.event = Event::None;
            ui.wake_in(0);
        }

        if has_pages {
            self.draw_notice_banner(ui, &mut area);
        }

        let foot = area.cut_bottom(FOOT_H);
        let side = (self.sidebar_open && has_pages && area.w >= 460).then(|| {
            let sw = if area.w >= 1000 { 160 } else { 148 };
            let r = Rect::new(area.x, area.y, sw, area.h);
            area.x += sw;
            area.w -= sw;
            r
        });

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

        // Do the Save or Print that waited, once all edits have finished applying.
        if !self.is_applying() && self.dialog.is_none() {
            if let Some(next) = self.after_apply.take() {
                match next {
                    AfterApply::Save(after) => self.start_save(after, ui),
                    AfterApply::Print => self.start_print(),
                }
                ui.wake_in(0);
            }
        }

        if self.find.pending_scroll {
            if let Some((page, pl)) = self.find.current_rect() {
                self.scroll_place_into_view(page, pl, area);
                self.find.pending_scroll = false;
            }
        }
        if let Some(foc) = self.form.want_focus_scroll.take() {
            if let Some(f) = self.looks.get(&foc.page).and_then(|l| l.data.fields.iter().find(|f| f.id == foc.id)) {
                self.scroll_place_into_view(foc.page, f.place, area);
            }
        }

        let mut next_wake: Option<u64> = None;
        if !dialog_open {
            if let Some(tool) = pressed {
                match tool {
                    Tool::Sidebar => self.sidebar_open = !self.sidebar_open,
                    Tool::Prev => self.go_to_page(cur.saturating_sub(1), area),
                    Tool::Next => self.go_to_page(cur + 1, area),
                    Tool::ZoomOut => self.zoom_by(1.0 / STEP, area),
                    Tool::ZoomIn => self.zoom_by(STEP, area),
                    Tool::Find => {
                        self.find.open_bar(self.current_page(area), self.sizes.len());
                        self.form.blur(true);
                    }
                    Tool::Save => self.request_save(AfterSave::Stay, ui),
                    Tool::Print => self.request_print(),
                    Tool::Width => self.set_fit(Fit::Width, area),
                    Tool::Page => self.set_fit(Fit::Page, area),
                    Tool::Hundred => self.set_fit(Fit::Fixed(1.0_f32.to_bits()), area),
                    Tool::Rotate => self.rotate(area),
                    Tool::GoTo => {
                        self.dialog = Some(Dialog::GoTo { field: Field::new(&format!("{}", self.current_page(area) + 1)) });
                    }
                    Tool::Open => self.open_file(),
                }
                ui.wake_in(0);
            }
            if has_pages && ui.pressed(self.foot_page_rect).is_some() {
                self.dialog = Some(Dialog::GoTo { field: Field::new(&format!("{}", self.current_page(area) + 1)) });
                ui.wake_in(0);
            } else {
                self.handle_mouse(ui, area);
                self.handle_keys(ui, area);
            }
            // Auto-scroll when dragging a text selection past the top or bottom edge.
            if self.selection.dragging {
                if let Some((mx, my)) = self.mouse_at {
                    if my < area.y {
                        let step = ((area.y - my).max(4) as f64).min(48.0);
                        self.scroll_y -= step;
                        self.clamp_scroll(area);
                        self.extend_selection_at(area, mx, my);
                        next_wake = Some(40);
                    } else if my >= area.bottom() {
                        let step = ((my - area.bottom()).max(4) as f64).min(48.0);
                        self.scroll_y += step;
                        self.clamp_scroll(area);
                        self.extend_selection_at(area, mx, my);
                        next_wake = Some(40);
                    }
                }
            }
            let req_wake = self.request_needed(area);
            next_wake = match (next_wake, req_wake) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            };
        }

        if let Some(side_r) = side {
            let held = dialog_open.then(|| ui.hold_event());
            self.draw_sidebar(ui, side_r, area, cur);
            if let Some(ev) = held {
                ui.event = ev;
            }
        }
        self.draw_pages(ui, area);

        let t = ui.theme;
        let foot_bg = if t.is_light() { t.sidebar } else { t.window };
        ui.canvas.fill(foot, foot_bg);
        ui.canvas.fill(Rect::new(foot.x, foot.y, foot.w, 1), t.line);
        let line = Rect::new(foot.x + 16, foot.y, (foot.w - 32).max(0), foot.h);
        let now = time_ms();
        if self.foot_note.as_ref().is_some_and(|(_, until)| now >= *until) {
            self.foot_note = None;
        }
        if !self.sizes.is_empty() {
            let page_now = self.current_page(area) + 1;
            let page_label = format!("Page {page_now} of {}", self.sizes.len());
            let label_w = Font::Small.width(&page_label) + 4;
            self.foot_page_rect = Rect::new(line.x, foot.y, label_w, foot.h);
            let percent = (self.scale * 100.0 + 0.5) as i32;
            let extra = if let Some((note, _)) = &self.foot_note {
                format!("   {note}")
            } else if let Some(link) = &self.hover_link {
                match &link.to {
                    Target::Web(u) => format!("   {u}"),
                    Target::Page { page, .. } => format!("   Page {}", page + 1),
                }
            } else {
                String::new()
            };
            let text = format!("{page_label}   {percent}%{extra}");
            ui.canvas.label(line, &text, Font::Small, t.muted);
        } else {
            self.foot_page_rect = Rect::default();
            if !self.message.is_empty() {
                ui.canvas.label(line, &self.message, Font::Small, t.muted);
            }
        }

        // Check `self.dialog` before `multi_edit` so UnsavedClose can sit on top without discarding typed text.
        if self.dialog.is_some() {
            self.handle_dialog(ui, area);
        } else if self.form.multi_edit.is_some() {
            if self.form.draw_multi_dialog(ui) == MultiAction::Save {
                self.request_save(AfterSave::Stay, ui);
                ui.wake_in(0);
            }
        }

        if !self.path.is_empty() {
            let title = if self.form.has_unsaved_work(self.reloading) {
                format!("{} \u{2022}", file_name(&self.path))
            } else {
                String::from(file_name(&self.path))
            };
            ui.set_title(&title);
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
