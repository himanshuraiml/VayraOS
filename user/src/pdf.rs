//! Between the PDF viewer and `pdfread`, the isolated program that holds `vayra_pdf`.
//! `pdfread` gets no files, network, sound, windows or link — only console and inbox.
//! Long buffers move in chunks through `send_bytes` / `read_bytes` (shared memory) so
//! neither a large PDF, a large page bitmap, nor a large `Look` hits `MAX_SHARED`.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use crate::env::{pipe, Command};
use crate::scripts::{read_bytes, send_bytes};
use crate::{free_memory, kill, receive_any, time_ms, wait, Cap, SysError, Wait, MAX_MESSAGE};

/// From the viewer to `pdfread`.
pub mod order {
    /// `[total_len: u64 LE, password_bytes...]`.
    pub const OPEN: u8 = 1;
    /// `[offset: u64 LE, chunk_bytes...]`.
    pub const DATA: u8 = 2;
    /// `[id: u32 LE, page: u32 LE, scale: f32 LE, quarter_turns: u8, most_pixels: u64 LE]`.
    pub const DRAW: u8 = 3;
    /// Ready for the next chunk of `[id: u32 LE]`.
    pub const NEXT: u8 = 4;
    /// `[id: u32 LE, page: u32 LE]`.
    pub const LOOK: u8 = 5;
    /// `[id: u32 LE, count: u32 LE, entries...]`.
    pub const FILL: u8 = 6;
}

/// From `pdfread` to the viewer.
pub mod report {
    /// Ask for PDF bytes starting at `[offset: u64 LE]`.
    pub const NEED: u8 = 1;
    /// `[count: u32 LE, form_lock: u8 (0=ok, 1=locked, 2=signed, 3=damaged), (w: f32 LE, h: f32 LE) * count]`.
    pub const OPENED: u8 = 2;
    /// `[code: u8]`.
    pub const FAILED: u8 = 3;
    /// `[id: u32 LE, page: u32 LE, w: u32 LE, h: u32 LE]`.
    pub const PIXELS_HEAD: u8 = 4;
    /// `[id: u32 LE, byte_offset: u32 LE, pixel_bytes...]`.
    pub const PIXELS_PART: u8 = 5;
    /// `[id: u32 LE, page: u32 LE, code: u8]`.
    pub const DRAW_FAILED: u8 = 6;
    /// `[id: u32 LE, kind: u8 (1=LOOK, 2=FILL), page: u32 LE, total_len: u32 LE]`.
    pub const BLOB_HEAD: u8 = 7;
    /// `[id: u32 LE, byte_offset: u32 LE, bytes...]`.
    pub const BLOB_PART: u8 = 8;
    /// `[id: u32 LE, page: u32 LE]`.
    pub const LOOK_FAILED: u8 = 9;
    /// `[id: u32 LE, code: u8]`.
    pub const FILL_FAILED: u8 = 10;
}

pub mod blob {
    pub const LOOK: u8 = 1;
    pub const FILL: u8 = 2;
}

/// Error codes sent across the pipe (matching `vayra_pdf::Trouble`).
pub mod code {
    pub const DAMAGED: u8 = 1;
    pub const NEEDS_PASSWORD: u8 = 2;
    pub const WRONG_PASSWORD: u8 = 3;
    pub const TOO_LARGE: u8 = 4;
}

/// Error codes for `FILL_FAILED` (matching `vayra_pdf::NoFill`).
pub mod fill_code {
    pub const LOCKED: u8 = 1;
    pub const SIGNED: u8 = 2;
    pub const DAMAGED: u8 = 3;
    pub const READ_ONLY: u8 = 4;
    pub const TOO_LARGE: u8 = 5;
}

/// Most pages accepted from the helper.
pub const MAX_PAGES: usize = 100_000;
/// Most pixels drawn for a single page (capped lower when memory is tight).
pub const MAX_PIXELS: usize = 16_000_000;
/// Limits matching `vayra_pdf`.
pub const MAX_LOOK_CHARS: usize = 200_000;
pub const MAX_LOOK_LINKS: usize = 5_000;
pub const MAX_LOOK_FIELDS: usize = 5_000;
pub const MAX_LOOK_OPTIONS: usize = 20_000;
pub const MAX_URI_BYTES: usize = 2_000;
pub const MAX_LOOK_BYTES: usize = 16 << 20;
pub const MAX_FILL_BYTES: usize = 16 << 20;
/// Longest a single page, look, fill or open may run before the helper is killed and restarted.
pub const TIMEOUT_MS: u64 = 20_000;
/// Upper bound per shared-memory chunk (well below `MAX_SHARED` = 16 MiB).
pub const MAX_CHUNK: usize = 4 << 20;
/// Most consecutive failures on the same page (death or `TOO_LARGE`) before giving up on it.
const MAX_PAGE_TRIES: u8 = 3;
/// Most consecutive silent restarts allowed without a finished request in between.
const MAX_RETRIES: u8 = 3;
/// Longest `poll` spends draining messages before yielding back to the UI loop.
const POLL_BUDGET_MS: u64 = 8;

/// Document bytes kept as a shared base plus appended incremental-update tails so filling
/// a form never copies a large PDF in memory.
#[derive(Clone)]
pub struct DocBytes {
    pub base: Arc<Vec<u8>>,
    pub tails: Vec<Vec<u8>>,
}

impl DocBytes {
    pub fn new(base: Arc<Vec<u8>>) -> Self {
        Self { base, tails: Vec::new() }
    }

    pub fn len(&self) -> usize {
        self.base.len().saturating_add(self.tails_len())
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn tails_len(&self) -> usize {
        self.tails.iter().fold(0usize, |acc, t| acc.saturating_add(t.len()))
    }

    /// Reads up to `max` bytes starting at `offset` into a contiguous `Vec`.
    pub fn copy_range(&self, mut offset: usize, max: usize) -> Vec<u8> {
        let mut out = Vec::with_capacity(max.min(self.len().saturating_sub(offset)));
        let mut rem = max;
        if offset < self.base.len() {
            let take = (self.base.len() - offset).min(rem);
            out.extend_from_slice(&self.base[offset..offset + take]);
            rem -= take;
            offset = 0;
        } else {
            offset -= self.base.len();
        }
        for tail in &self.tails {
            if rem == 0 {
                break;
            }
            if offset < tail.len() {
                let take = (tail.len() - offset).min(rem);
                out.extend_from_slice(&tail[offset..offset + take]);
                rem -= take;
                offset = 0;
            } else {
                offset -= tail.len();
            }
        }
        out
    }

    /// First 64 bytes for checking whether the file on disk was modified externally.
    pub fn head_sample(&self) -> Vec<u8> {
        self.copy_range(0, 64)
    }

    /// Calls `f` with each contiguous slice in order (used for chunked saving).
    pub fn for_each_part(&self, mut f: impl FnMut(&[u8]) -> Result<(), crate::files::FileError>) -> Result<(), crate::files::FileError> {
        if !self.base.is_empty() {
            f(&self.base)?;
        }
        for t in &self.tails {
            if !t.is_empty() {
                f(t)?;
            }
        }
        Ok(())
    }
}

/// Mirror types decoded strictly from `pdfread` (never trusting the helper).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Place {
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Target {
    Page { page: usize, y: Option<f32> },
    Web(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Link {
    pub place: Place,
    pub to: Target,
}

#[derive(Debug, Clone, PartialEq)]
pub enum FieldKind {
    Text { value: String, lines: bool, secret: bool, most: Option<usize> },
    Check { on: bool },
    Radio { on: bool },
    Choice { options: Vec<String>, chosen: Option<usize>, value: String, free: bool },
}

#[derive(Debug, Clone, PartialEq)]
pub struct FormField {
    pub id: u32,
    pub place: Place,
    pub kind: FieldKind,
    pub name: String,
    pub read_only: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LookData {
    pub page: usize,
    pub text: Vec<char>,
    pub places: Vec<Place>,
    pub links: Vec<Link>,
    pub fields: Vec<FormField>,
}

impl LookData {
    pub fn approx_bytes(&self) -> usize {
        let links: usize = self.links.iter().map(|l| if let Target::Web(url) = &l.to { url.len() } else { 0 }).sum();
        let fields: usize = self.fields.iter().map(|f| f.name.len() + match &f.kind {
            FieldKind::Text { value, .. } => value.len(),
            // Each text also has a place in the list, and the least the heap gives.
            FieldKind::Choice { options, value, .. } => value.len() + options.iter().map(|o| o.len() + 40).sum::<usize>(),
            FieldKind::Check { .. } | FieldKind::Radio { .. } => 0,
        }).sum();
        self.text.len() * 20 + self.links.len() * 64 + links + self.fields.len() * 160 + fields
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FormEntry {
    Text(String),
    On(bool),
    Choose(usize),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FillFailure {
    Locked,
    Signed,
    Damaged,
    ReadOnly,
    TooLarge,
}

impl FillFailure {
    pub fn from_code(c: u8) -> Self {
        match c {
            fill_code::LOCKED => Self::Locked,
            fill_code::SIGNED => Self::Signed,
            fill_code::READ_ONLY => Self::ReadOnly,
            fill_code::TOO_LARGE => Self::TooLarge,
            _ => Self::Damaged,
        }
    }
}

pub fn valid_web_uri(bytes: &[u8]) -> bool {
    if bytes.is_empty() || bytes.len() > MAX_URI_BYTES {
        return false;
    }
    // Refuse spaces, control characters, and zero bytes.
    if !bytes.iter().all(|&b| (0x21..=0x7E).contains(&b)) {
        return false;
    }
    (bytes.len() >= 7 && bytes[..7].eq_ignore_ascii_case(b"http://"))
        || (bytes.len() >= 8 && bytes[..8].eq_ignore_ascii_case(b"https://"))
        || (bytes.len() >= 7 && bytes[..7].eq_ignore_ascii_case(b"mailto:"))
}

pub fn encode_fill_entries(entries: &[(u32, FormEntry)]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&(entries.len() as u32).to_le_bytes());
    for (id, entry) in entries {
        out.extend_from_slice(&id.to_le_bytes());
        match entry {
            FormEntry::Text(s) => {
                out.push(0);
                out.extend_from_slice(&(s.len() as u32).to_le_bytes());
                out.extend_from_slice(s.as_bytes());
            }
            FormEntry::On(on) => {
                out.push(1);
                out.push(*on as u8);
            }
            FormEntry::Choose(idx) => {
                out.push(2);
                out.extend_from_slice(&(*idx as u32).to_le_bytes());
            }
        }
    }
    out
}

pub fn decode_look(page: usize, data: &[u8], page_count: usize) -> Option<LookData> {
    let mut pos = 0usize;
    let take = |pos: &mut usize, n: usize| -> Option<&[u8]> {
        let end = pos.checked_add(n)?;
        let s = data.get(*pos..end)?;
        *pos = end;
        Some(s)
    };
    let read_u8 = |pos: &mut usize| -> Option<u8> { Some(take(pos, 1)?[0]) };
    let read_u32 = |pos: &mut usize| -> Option<u32> { Some(u32::from_le_bytes(take(pos, 4)?.try_into().ok()?)) };
    let read_f32 = |pos: &mut usize| -> Option<f32> {
        let v = f32::from_le_bytes(take(pos, 4)?.try_into().ok()?);
        v.is_finite().then_some(v)
    };
    let read_place = |pos: &mut usize| -> Option<Place> {
        let x0 = read_f32(pos)?;
        let y0 = read_f32(pos)?;
        let x1 = read_f32(pos)?;
        let y1 = read_f32(pos)?;
        (x0 <= x1 && y0 <= y1).then_some(Place { x0, y0, x1, y1 })
    };
    let read_str = |pos: &mut usize, max_len: usize| -> Option<String> {
        let len = read_u32(pos)? as usize;
        if len > max_len {
            return None;
        }
        let s = core::str::from_utf8(take(pos, len)?).ok()?;
        Some(String::from(s))
    };

    let char_count = read_u32(&mut pos)? as usize;
    if char_count > MAX_LOOK_CHARS {
        return None;
    }
    let mut text = Vec::new();
    let mut places = Vec::new();
    text.try_reserve_exact(char_count).ok()?;
    places.try_reserve_exact(char_count).ok()?;
    for _ in 0..char_count {
        let ch = char::from_u32(read_u32(&mut pos)?)?;
        let place = read_place(&mut pos)?;
        text.push(ch);
        places.push(place);
    }

    let link_count = read_u32(&mut pos)? as usize;
    if link_count > MAX_LOOK_LINKS {
        return None;
    }
    let mut links = Vec::with_capacity(link_count.min(64));
    for _ in 0..link_count {
        let place = read_place(&mut pos)?;
        let kind = read_u8(&mut pos)?;
        let to = match kind {
            0 => {
                let target_page = read_u32(&mut pos)? as usize;
                if target_page >= page_count {
                    return None;
                }
                let has_y = read_u8(&mut pos)?;
                let raw_y = read_f32(&mut pos)?;
                if has_y > 1 {
                    return None;
                }
                Target::Page { page: target_page, y: (has_y == 1).then_some(raw_y) }
            }
            1 => {
                let url = read_str(&mut pos, MAX_URI_BYTES)?;
                if !valid_web_uri(url.as_bytes()) {
                    return None;
                }
                Target::Web(url)
            }
            _ => return None,
        };
        links.push(Link { place, to });
    }

    let field_count = read_u32(&mut pos)? as usize;
    if field_count > MAX_LOOK_FIELDS {
        return None;
    }
    let mut fields = Vec::with_capacity(field_count.min(32));
    let mut total_opts = 0usize;
    for _ in 0..field_count {
        let id = read_u32(&mut pos)?;
        let place = read_place(&mut pos)?;
        let read_only = match read_u8(&mut pos)? {
            0 => false,
            1 => true,
            _ => return None,
        };
        let name = read_str(&mut pos, 1024)?;
        let kind = match read_u8(&mut pos)? {
            0 => {
                let lines = match read_u8(&mut pos)? {
                    0 => false,
                    1 => true,
                    _ => return None,
                };
                let secret = match read_u8(&mut pos)? {
                    0 => false,
                    1 => true,
                    _ => return None,
                };
                let has_most = read_u8(&mut pos)?;
                let most_val = read_u32(&mut pos)? as usize;
                if has_most > 1 {
                    return None;
                }
                let value = read_str(&mut pos, 64_000)?;
                FieldKind::Text { value, lines, secret, most: (has_most == 1).then_some(most_val) }
            }
            1 => FieldKind::Check {
                on: match read_u8(&mut pos)? {
                    0 => false,
                    1 => true,
                    _ => return None,
                },
            },
            2 => FieldKind::Radio {
                on: match read_u8(&mut pos)? {
                    0 => false,
                    1 => true,
                    _ => return None,
                },
            },
            3 => {
                let free = match read_u8(&mut pos)? {
                    0 => false,
                    1 => true,
                    _ => return None,
                };
                let has_chosen = read_u8(&mut pos)?;
                let chosen_val = read_u32(&mut pos)? as usize;
                if has_chosen > 1 {
                    return None;
                }
                let value = read_str(&mut pos, 64_000)?;
                let opt_count = read_u32(&mut pos)? as usize;
                total_opts = total_opts.checked_add(opt_count)?;
                if total_opts > MAX_LOOK_OPTIONS {
                    return None;
                }
                let mut options = Vec::with_capacity(opt_count.min(64));
                for _ in 0..opt_count {
                    options.push(read_str(&mut pos, 4096)?);
                }
                let chosen = (has_chosen == 1).then_some(chosen_val);
                if chosen.is_some_and(|i| i >= options.len()) {
                    return None;
                }
                FieldKind::Choice { options, chosen, value, free }
            }
            _ => return None,
        };
        fields.push(FormField { id, place, kind, name, read_only });
    }
    if pos != data.len() {
        return None;
    }
    Some(LookData { page, text, places, links, fields })
}

/// Expected output pixel dimensions for a page drawn at `scale` and rotated clockwise by `turns`.
pub fn expected_pixels(size: (f32, f32), scale: f32, turns: u8) -> Option<(usize, usize)> {
    let (pw, ph) = size;
    if !pw.is_finite() || !ph.is_finite() || pw <= 0.0 || ph <= 0.0 || !scale.is_finite() || scale <= 0.0 {
        return None;
    }
    let wf = pw as f64 * scale as f64;
    let hf = ph as f64 * scale as f64;
    if !wf.is_finite() || !hf.is_finite() || wf <= 0.0 || hf <= 0.0 || wf > u16::MAX as f64 || hf > u16::MAX as f64 {
        return None;
    }
    let (w, h) = ((wf as usize).max(1), (hf as usize).max(1));
    if turns & 1 != 0 { Some((h, w)) } else { Some((w, h)) }
}

/// Largest scale `<= wanted` at which `size` fits within `u16::MAX` per side and `max_pixels` total.
pub fn fit_scale_for(size: (f32, f32), wanted: f32, max_pixels: usize) -> Option<f32> {
    let (pw, ph) = size;
    if !pw.is_finite() || !ph.is_finite() || pw <= 0.0 || ph <= 0.0 || !wanted.is_finite() || wanted <= 0.0 || max_pixels == 0 {
        return None;
    }
    let mut s = wanted as f64;
    let side_cap = u16::MAX as f64 - 1.0;
    s = s.min(side_cap / pw as f64).min(side_cap / ph as f64);
    let area = pw as f64 * ph as f64;
    if area * s * s > max_pixels as f64 {
        s = approx_sqrt(max_pixels as f64 / area);
    }
    for _ in 0..8 {
        let sf = s as f32;
        if let Some((w, h)) = expected_pixels(size, sf, 0) {
            if w.checked_mul(h).is_some_and(|n| n <= max_pixels) {
                return Some(sf);
            }
        }
        s *= 0.98;
        if s <= 0.0 {
            break;
        }
    }
    None
}

fn approx_sqrt(x: f64) -> f64 {
    if x <= 0.0 || !x.is_finite() {
        return 0.0;
    }
    let mut g = x;
    if g > 1.0 {
        g = f64::from_bits((g.to_bits() >> 1) + (0x3ff0_0000_0000_0000 >> 1));
    }
    for _ in 0..12 {
        g = 0.5 * (g + x / g);
    }
    g
}

/// How many pixels are allowed right now based on free memory.
pub fn pixel_budget() -> usize {
    let by_mem = (free_memory() / 16) as usize;
    by_mem.clamp(64 * 64, MAX_PIXELS)
}

/// Chunk size that fits comfortably inside `MAX_SHARED` and free memory.
pub fn chunk_size() -> usize {
    ((free_memory() / 8) as usize).clamp(64 << 10, MAX_CHUNK)
}

/// Why opening or drawing failed on the viewer side.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    Damaged,
    NeedsPassword,
    WrongPassword,
    TooLarge,
}

impl Failure {
    pub fn from_code(c: u8) -> Self {
        match c {
            code::NEEDS_PASSWORD => Self::NeedsPassword,
            code::WRONG_PASSWORD => Self::WrongPassword,
            code::TOO_LARGE => Self::TooLarge,
            _ => Self::Damaged,
        }
    }
}

/// One finished page bitmap (`0xFFRRGGBB`, row-major).
pub struct Drawn {
    pub page: usize,
    pub scale: f32,
    pub turns: u8,
    pub w: usize,
    pub h: usize,
    pub pixels: Vec<u32>,
}

/// What is currently running inside `pdfread`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Job {
    Draw(usize),
    Look(usize),
    Fill,
}

/// What happened during [`Reader::poll`].
pub enum Update {
    Busy,
    Idle,
    Opened(Vec<(f32, f32)>),
    OpenFailed(Failure),
    Page(Drawn),
    PageFailed(usize),
    Look(LookData),
    LookFailed(usize),
    Filled(Vec<u8>),
    FillFailed(FillFailure),
    ReloadFailed,
}

enum Step {
    More,
    Done(Update),
}

struct Child {
    pid: u64,
    reports: Cap,
    orders: Cap,
}

impl Drop for Child {
    fn drop(&mut self) {
        let _ = kill(self.pid);
        let _ = wait(self.pid);
        let _ = self.reports.close();
        let _ = self.orders.close();
    }
}

enum InFlightKind {
    Draw { scale: f32, turns: u8, expected: (usize, usize), receiving: Option<ReceivingPixels> },
    Look { receiving: Option<ReceivingBlob> },
    Fill { receiving: Option<ReceivingBlob> },
}

struct InFlight {
    id: u32,
    page: usize,
    started_at: u64,
    kind: InFlightKind,
}

struct ReceivingPixels {
    w: usize,
    h: usize,
    bytes_got: usize,
    pixels: Vec<u32>,
}

struct ReceivingBlob {
    kind: u8,
    total: usize,
    bytes: Vec<u8>,
}

enum Phase {
    Opening { sent: usize, silent: bool, reloading: bool, started_at: u64 },
    Closed,
    Ready(Option<InFlight>),
}

/// Non-blocking handle to an isolated `pdfread` child process.
pub struct Reader {
    data: DocBytes,
    password: String,
    child: Option<Child>,
    sizes: Vec<(f32, f32)>,
    form_lock: Option<FillFailure>,
    bad: BTreeSet<usize>,
    look_bad: BTreeSet<usize>,
    page_limits: BTreeMap<usize, (u8, f32)>,
    phase: Phase,
    next_id: u32,
    retries: u8,
    last_cancel_at: u64,
}

impl Reader {
    pub fn start(data: DocBytes, password: String) -> Result<Self, Failure> {
        let mut reader = Self {
            data,
            password,
            child: None,
            sizes: Vec::new(),
            form_lock: None,
            bad: BTreeSet::new(),
            look_bad: BTreeSet::new(),
            page_limits: BTreeMap::new(),
            phase: Phase::Closed,
            next_id: 1,
            retries: 0,
            last_cancel_at: 0,
        };
        if !reader.spawn_and_open(false, false) {
            return Err(Failure::Damaged);
        }
        Ok(reader)
    }

    /// Replaces the document bytes (after a fill) and restarts the helper silently.
    pub fn reload_bytes(&mut self, data: DocBytes) -> bool {
        self.data = data;
        self.child = None;
        self.retries = 0;
        self.spawn_and_open(true, true)
    }

    pub fn form_lock(&self) -> Option<FillFailure> {
        self.form_lock
    }

    pub fn is_bad(&self, page: usize) -> bool {
        self.bad.contains(&page)
    }

    pub fn is_look_bad(&self, page: usize) -> bool {
        self.look_bad.contains(&page)
    }

    pub fn most_scale(&self, page: usize) -> f32 {
        self.page_limits.get(&page).map_or(f32::INFINITY, |l| l.1)
    }

    pub fn is_dead(&self) -> bool {
        matches!(self.phase, Phase::Closed)
    }

    pub fn is_busy(&self) -> bool {
        matches!(self.phase, Phase::Opening { .. } | Phase::Ready(Some(_)))
    }

    pub fn in_flight(&self) -> Option<(Job, u64)> {
        let Phase::Ready(Some(f)) = &self.phase else { return None };
        let job = match f.kind {
            InFlightKind::Draw { .. } => Job::Draw(f.page),
            InFlightKind::Look { .. } => Job::Look(f.page),
            InFlightKind::Fill { .. } => Job::Fill,
        };
        Some((job, time_ms().saturating_sub(f.started_at)))
    }

    pub fn mark_bad(&mut self, page: usize) {
        self.bad.insert(page);
    }

    /// Stops and restarts the helper to preempt a slow lower-priority job without blaming its page.
    pub fn cancel_current(&mut self) -> bool {
        let now = time_ms();
        if !matches!(self.phase, Phase::Ready(Some(_))) {
            return false;
        }
        if self.last_cancel_at != 0 && now.saturating_sub(self.last_cancel_at) < 1500 {
            return false;
        }
        self.last_cancel_at = now;
        self.child = None;
        self.spawn_and_open(true, false)
    }

    pub fn draw(&mut self, page: usize, scale: f32, turns: u8, budget: usize) -> bool {
        if !matches!(self.phase, Phase::Ready(None)) || self.bad.contains(&page) {
            return false;
        }
        let Some(&size) = self.sizes.get(page) else { return false };
        let Some(expected) = expected_pixels(size, scale, turns) else { return false };
        if expected.0.checked_mul(expected.1).is_none_or(|n| n > budget) {
            return false;
        }
        let Some(orders) = self.child.as_ref().map(|c| c.orders) else {
            self.retry_silent();
            return false;
        };
        let id = self.take_id();
        let mut msg = Vec::with_capacity(21);
        msg.extend_from_slice(&id.to_le_bytes());
        msg.extend_from_slice(&(page as u32).to_le_bytes());
        msg.extend_from_slice(&scale.to_le_bytes());
        msg.push(turns & 3);
        msg.extend_from_slice(&(budget as u64).to_le_bytes());
        if send_bytes(orders, order::DRAW, &msg, false).is_err() {
            self.retry_silent();
            return false;
        }
        self.phase = Phase::Ready(Some(InFlight {
            id,
            page,
            started_at: time_ms(),
            kind: InFlightKind::Draw { scale, turns: turns & 3, expected, receiving: None },
        }));
        true
    }

    pub fn look(&mut self, page: usize) -> bool {
        if !matches!(self.phase, Phase::Ready(None)) || self.look_bad.contains(&page) || page >= self.sizes.len() {
            return false;
        }
        let Some(orders) = self.child.as_ref().map(|c| c.orders) else {
            self.retry_silent();
            return false;
        };
        let id = self.take_id();
        let mut msg = Vec::with_capacity(8);
        msg.extend_from_slice(&id.to_le_bytes());
        msg.extend_from_slice(&(page as u32).to_le_bytes());
        if send_bytes(orders, order::LOOK, &msg, false).is_err() {
            self.retry_silent();
            return false;
        }
        self.phase = Phase::Ready(Some(InFlight {
            id,
            page,
            started_at: time_ms(),
            kind: InFlightKind::Look { receiving: None },
        }));
        true
    }

    pub fn fill(&mut self, entries: &[(u32, FormEntry)]) -> bool {
        if !matches!(self.phase, Phase::Ready(None)) || entries.is_empty() {
            return false;
        }
        let Some(orders) = self.child.as_ref().map(|c| c.orders) else {
            self.retry_silent();
            return false;
        };
        let id = self.take_id();
        let body = encode_fill_entries(entries);
        let mut msg = Vec::with_capacity(4 + body.len());
        msg.extend_from_slice(&id.to_le_bytes());
        msg.extend_from_slice(&body);
        if send_bytes(orders, order::FILL, &msg, false).is_err() {
            self.retry_silent();
            return false;
        }
        self.phase = Phase::Ready(Some(InFlight {
            id,
            page: 0,
            started_at: time_ms(),
            kind: InFlightKind::Fill { receiving: None },
        }));
        true
    }

    fn take_id(&mut self) -> u32 {
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1).max(1);
        id
    }

    pub fn poll(&mut self) -> Update {
        let deadline = time_ms().saturating_add(POLL_BUDGET_MS);
        loop {
            match self.poll_one() {
                Step::More if time_ms() < deadline => continue,
                Step::More => return Update::Busy,
                Step::Done(u) => return u,
            }
        }
    }

    fn poll_one(&mut self) -> Step {
        let now = time_ms();
        match &self.phase {
            Phase::Closed => return Step::Done(Update::Idle),
            Phase::Opening { started_at, silent, reloading, .. } if now.saturating_sub(*started_at) > TIMEOUT_MS => {
                let (silent, reloading) = (*silent, *reloading);
                return Step::Done(self.fail_open(silent, reloading, Failure::Damaged));
            }
            Phase::Ready(Some(flight)) if now.saturating_sub(flight.started_at) > TIMEOUT_MS => {
                let page = flight.page;
                let update = match flight.kind {
                    InFlightKind::Draw { .. } => {
                        self.bad.insert(page);
                        self.page_limits.remove(&page);
                        Update::PageFailed(page)
                    }
                    InFlightKind::Look { .. } => {
                        self.look_bad.insert(page);
                        Update::LookFailed(page)
                    }
                    InFlightKind::Fill { .. } => Update::FillFailed(FillFailure::Damaged),
                };
                self.retries = 0;
                self.retry_silent();
                return Step::Done(update);
            }
            Phase::Ready(None) => return Step::Done(Update::Idle),
            _ => {}
        }

        let Some(child) = &self.child else {
            self.phase = Phase::Closed;
            return Step::Done(Update::Idle);
        };
        let mut buf = [0u8; MAX_MESSAGE];
        let received = match receive_any(child.reports, child.reports, &mut buf, Wait::Never) {
            Ok((r, _)) => r,
            Err(SysError::TimedOut) => return Step::Done(Update::Busy),
            Err(_) => return Step::Done(self.handle_death()),
        };
        let parsed = read_bytes(&buf[..received.len], received.cap);
        if let Some(cap) = received.cap {
            let _ = cap.close();
        }
        let Some((what, content)) = parsed else {
            return Step::Done(self.handle_death());
        };
        self.handle_message(what, &content)
    }

    fn fail_open(&mut self, silent: bool, reloading: bool, why: Failure) -> Update {
        self.child = None;
        if reloading {
            self.phase = Phase::Closed;
            Update::ReloadFailed
        } else if silent {
            self.retry_silent();
            Update::Idle
        } else {
            self.phase = Phase::Closed;
            Update::OpenFailed(why)
        }
    }

    fn retry_silent(&mut self) {
        self.child = None;
        if self.retries >= MAX_RETRIES {
            self.phase = Phase::Closed;
            return;
        }
        self.retries += 1;
        if !self.spawn_and_open(true, false) {
            self.phase = Phase::Closed;
        }
    }

    fn record_page_shrink(&mut self, page: usize, tried_scale: f32) {
        let count = self.page_limits.get(&page).map_or(0, |l| l.0).saturating_add(1);
        let half = tried_scale * 0.5;
        if count >= MAX_PAGE_TRIES || !half.is_finite() || half <= 0.0 {
            self.bad.insert(page);
            self.page_limits.remove(&page);
        } else {
            self.page_limits.insert(page, (count, half));
        }
    }

    fn handle_death(&mut self) -> Update {
        match &self.phase {
            Phase::Opening { silent, reloading, .. } => {
                let (silent, reloading) = (*silent, *reloading);
                self.fail_open(silent, reloading, Failure::Damaged)
            }
            Phase::Ready(Some(flight)) => {
                let page = flight.page;
                let update = match &flight.kind {
                    InFlightKind::Draw { scale, .. } => {
                        let s = *scale;
                        self.record_page_shrink(page, s);
                        Update::PageFailed(page)
                    }
                    InFlightKind::Look { .. } => {
                        self.look_bad.insert(page);
                        Update::LookFailed(page)
                    }
                    InFlightKind::Fill { .. } => Update::FillFailed(FillFailure::Damaged),
                };
                self.retries = 0;
                self.retry_silent();
                update
            }
            Phase::Ready(None) => {
                self.retry_silent();
                Update::Idle
            }
            Phase::Closed => Update::Idle,
        }
    }

    fn handle_message(&mut self, what: u8, content: &[u8]) -> Step {
        match &mut self.phase {
            Phase::Opening { sent, silent, reloading, .. } => {
                let (silent, reloading) = (*silent, *reloading);
                match what {
                    report::NEED => {
                        let Some(off_bytes) = content.first_chunk::<8>() else {
                            return Step::Done(self.handle_death());
                        };
                        let offset = u64::from_le_bytes(*off_bytes) as usize;
                        let total = self.data.len();
                        if offset != *sent || offset >= total {
                            return Step::Done(self.handle_death());
                        }
                        let take = chunk_size().min(total - offset);
                        let mut msg = Vec::with_capacity(8 + take);
                        msg.extend_from_slice(&(offset as u64).to_le_bytes());
                        msg.extend_from_slice(&self.data.copy_range(offset, take));
                        let Some(child) = &self.child else { return Step::Done(self.handle_death()) };
                        if send_bytes(child.orders, order::DATA, &msg, false).is_err() {
                            return Step::Done(self.handle_death());
                        }
                        *sent = offset + take;
                        Step::More
                    }
                    report::OPENED => {
                        let Some((sizes, form_lock)) = parse_opened(content) else {
                            return Step::Done(self.handle_death());
                        };
                        if reloading {
                            if sizes != self.sizes {
                                self.child = None;
                                self.phase = Phase::Closed;
                                return Step::Done(Update::ReloadFailed);
                            }
                            self.form_lock = form_lock;
                            self.phase = Phase::Ready(None);
                            Step::Done(Update::Idle)
                        } else if silent {
                            if sizes != self.sizes {
                                return Step::Done(self.handle_death());
                            }
                            self.form_lock = form_lock;
                            self.phase = Phase::Ready(None);
                            Step::Done(Update::Idle)
                        } else {
                            self.sizes = sizes.clone();
                            self.form_lock = form_lock;
                            self.phase = Phase::Ready(None);
                            Step::Done(Update::Opened(sizes))
                        }
                    }
                    report::FAILED => {
                        let code = content.first().copied().unwrap_or(code::DAMAGED);
                        Step::Done(self.fail_open(silent, reloading, Failure::from_code(code)))
                    }
                    _ => Step::Done(self.handle_death()),
                }
            }
            Phase::Ready(Some(flight)) => match what {
                report::PIXELS_HEAD => {
                    let Some((id, page, w, h)) = parse_pixels_head(content) else {
                        return Step::Done(self.handle_death());
                    };
                    let InFlightKind::Draw { expected, receiving, scale, .. } = &mut flight.kind else {
                        return Step::Done(self.handle_death());
                    };
                    if id != flight.id || page != flight.page || (w, h) != *expected || receiving.is_some() {
                        return Step::Done(self.handle_death());
                    }
                    let Some(total) = w.checked_mul(h) else { return Step::Done(self.handle_death()) };
                    let mut pixels = Vec::new();
                    if pixels.try_reserve_exact(total).is_err() {
                        let (bad_page, s) = (flight.page, *scale);
                        self.record_page_shrink(bad_page, s);
                        self.retries = 0;
                        self.retry_silent();
                        return Step::Done(Update::PageFailed(bad_page));
                    }
                    pixels.resize(total, 0);
                    *receiving = Some(ReceivingPixels { w, h, bytes_got: 0, pixels });
                    let Some(child) = &self.child else { return Step::Done(self.handle_death()) };
                    if send_bytes(child.orders, order::NEXT, &id.to_le_bytes(), false).is_err() {
                        return Step::Done(self.handle_death());
                    }
                    Step::More
                }
                report::PIXELS_PART => {
                    let Some((id, offset, chunk)) = parse_id_off_chunk(content) else {
                        return Step::Done(self.handle_death());
                    };
                    if id != flight.id {
                        return Step::Done(self.handle_death());
                    }
                    let InFlightKind::Draw { receiving: Some(rec), .. } = &mut flight.kind else {
                        return Step::Done(self.handle_death());
                    };
                    let total_bytes = rec.w * rec.h * 4;
                    if offset != rec.bytes_got || chunk.is_empty() || chunk.len() % 4 != 0 || offset.saturating_add(chunk.len()) > total_bytes {
                        return Step::Done(self.handle_death());
                    }
                    let px_start = offset / 4;
                    for (dst, src) in rec.pixels[px_start..].iter_mut().zip(chunk.chunks_exact(4)) {
                        *dst = u32::from_le_bytes([src[0], src[1], src[2], src[3]]) | 0xFF00_0000;
                    }
                    rec.bytes_got += chunk.len();
                    if rec.bytes_got == total_bytes {
                        let Phase::Ready(Some(done)) = core::mem::replace(&mut self.phase, Phase::Ready(None)) else {
                            unreachable!()
                        };
                        let InFlightKind::Draw { scale, turns, receiving: Some(rec), .. } = done.kind else {
                            unreachable!()
                        };
                        self.retries = 0;
                        return Step::Done(Update::Page(Drawn {
                            page: done.page,
                            scale,
                            turns,
                            w: rec.w,
                            h: rec.h,
                            pixels: rec.pixels,
                        }));
                    }
                    let Some(child) = &self.child else { return Step::Done(self.handle_death()) };
                    if send_bytes(child.orders, order::NEXT, &id.to_le_bytes(), false).is_err() {
                        return Step::Done(self.handle_death());
                    }
                    Step::More
                }
                report::DRAW_FAILED => {
                    let (Some(id_b), Some(page_b)) = (content.get(..4), content.get(4..8)) else {
                        return Step::Done(self.handle_death());
                    };
                    let id = u32::from_le_bytes(id_b.try_into().unwrap());
                    let page = u32::from_le_bytes(page_b.try_into().unwrap()) as usize;
                    let InFlightKind::Draw { scale, .. } = &flight.kind else {
                        return Step::Done(self.handle_death());
                    };
                    if id != flight.id || page != flight.page {
                        return Step::Done(self.handle_death());
                    }
                    let err_code = content.get(8).copied().unwrap_or(code::DAMAGED);
                    let s = *scale;
                    if err_code == code::TOO_LARGE {
                        self.record_page_shrink(page, s);
                    } else {
                        self.bad.insert(page);
                        self.page_limits.remove(&page);
                    }
                    self.phase = Phase::Ready(None);
                    Step::Done(Update::PageFailed(page))
                }
                report::BLOB_HEAD => {
                    let Some((id, kind, page, total)) = parse_blob_head(content) else {
                        return Step::Done(self.handle_death());
                    };
                    if id != flight.id {
                        return Step::Done(self.handle_death());
                    }
                    let (max_len, rec_slot) = match (&mut flight.kind, kind) {
                        (InFlightKind::Look { receiving }, blob::LOOK) if page == flight.page => (MAX_LOOK_BYTES, receiving),
                        (InFlightKind::Fill { receiving }, blob::FILL) if page == 0 => (MAX_FILL_BYTES, receiving),
                        _ => return Step::Done(self.handle_death()),
                    };
                    if total > max_len || rec_slot.is_some() {
                        return Step::Done(self.handle_death());
                    }
                    let mut bytes = Vec::new();
                    if bytes.try_reserve_exact(total).is_err() {
                        let page = flight.page;
                        let update = match kind {
                            blob::LOOK => {
                                self.look_bad.insert(page);
                                Update::LookFailed(page)
                            }
                            _ => Update::FillFailed(FillFailure::TooLarge),
                        };
                        // The child already sent BLOB_HEAD and is waiting for NEXT, so restart it.
                        self.retries = 0;
                        self.retry_silent();
                        return Step::Done(update);
                    }
                    if total == 0 {
                        let Phase::Ready(Some(done)) = core::mem::replace(&mut self.phase, Phase::Ready(None)) else {
                            unreachable!()
                        };
                        self.retries = 0;
                        return Step::Done(match kind {
                            blob::LOOK => match decode_look(done.page, &[], self.sizes.len()) {
                                Some(l) => Update::Look(l),
                                None => {
                                    self.look_bad.insert(done.page);
                                    Update::LookFailed(done.page)
                                }
                            },
                            _ => Update::Filled(Vec::new()),
                        });
                    }
                    *rec_slot = Some(ReceivingBlob { kind, total, bytes });
                    let Some(child) = &self.child else { return Step::Done(self.handle_death()) };
                    if send_bytes(child.orders, order::NEXT, &id.to_le_bytes(), false).is_err() {
                        return Step::Done(self.handle_death());
                    }
                    Step::More
                }
                report::BLOB_PART => {
                    let Some((id, offset, chunk)) = parse_id_off_chunk(content) else {
                        return Step::Done(self.handle_death());
                    };
                    if id != flight.id {
                        return Step::Done(self.handle_death());
                    }
                    let rec = match &mut flight.kind {
                        InFlightKind::Look { receiving: Some(r) } | InFlightKind::Fill { receiving: Some(r) } => r,
                        _ => return Step::Done(self.handle_death()),
                    };
                    if offset != rec.bytes.len() || chunk.is_empty() || offset.saturating_add(chunk.len()) > rec.total {
                        return Step::Done(self.handle_death());
                    }
                    rec.bytes.extend_from_slice(chunk);
                    if rec.bytes.len() == rec.total {
                        let Phase::Ready(Some(done)) = core::mem::replace(&mut self.phase, Phase::Ready(None)) else {
                            unreachable!()
                        };
                        let rec = match done.kind {
                            InFlightKind::Look { receiving: Some(r) } | InFlightKind::Fill { receiving: Some(r) } => r,
                            _ => unreachable!(),
                        };
                        self.retries = 0;
                        return Step::Done(match rec.kind {
                            blob::LOOK => match decode_look(done.page, &rec.bytes, self.sizes.len()) {
                                Some(l) => Update::Look(l),
                                None => {
                                    self.look_bad.insert(done.page);
                                    Update::LookFailed(done.page)
                                }
                            },
                            _ => Update::Filled(rec.bytes),
                        });
                    }
                    let Some(child) = &self.child else { return Step::Done(self.handle_death()) };
                    if send_bytes(child.orders, order::NEXT, &id.to_le_bytes(), false).is_err() {
                        return Step::Done(self.handle_death());
                    }
                    Step::More
                }
                report::LOOK_FAILED => {
                    if content.len() != 8 {
                        return Step::Done(self.handle_death());
                    }
                    let id = u32::from_le_bytes(content[0..4].try_into().unwrap());
                    let page = u32::from_le_bytes(content[4..8].try_into().unwrap()) as usize;
                    if !matches!(flight.kind, InFlightKind::Look { .. }) || id != flight.id || page != flight.page {
                        return Step::Done(self.handle_death());
                    }
                    self.look_bad.insert(page);
                    self.phase = Phase::Ready(None);
                    Step::Done(Update::LookFailed(page))
                }
                report::FILL_FAILED => {
                    if content.len() != 5 {
                        return Step::Done(self.handle_death());
                    }
                    let id = u32::from_le_bytes(content[0..4].try_into().unwrap());
                    if !matches!(flight.kind, InFlightKind::Fill { .. }) || id != flight.id {
                        return Step::Done(self.handle_death());
                    }
                    let why = FillFailure::from_code(content[4]);
                    self.phase = Phase::Ready(None);
                    Step::Done(Update::FillFailed(why))
                }
                _ => Step::Done(self.handle_death()),
            },
            _ => Step::Done(Update::Idle),
        }
    }

    fn spawn_and_open(&mut self, silent: bool, reloading: bool) -> bool {
        let Ok((theirs, reports)) = pipe() else { return false };
        let Ok((orders, inbox)) = pipe() else {
            let _ = (theirs.close(), reports.close());
            return false;
        };
        let command = Command {
            console: Some(theirs),
            inbox: Some(inbox),
            files: None,
            network: None,
            sound: None,
            link: None,
            windows: None,
            ..Command::new("pdfread", &[])
        };
        let pid = command.start();
        let _ = (theirs.close(), inbox.close());
        let Ok(pid) = pid else {
            let _ = (reports.close(), orders.close());
            return false;
        };
        let mut msg = Vec::with_capacity(8 + self.password.len());
        msg.extend_from_slice(&(self.data.len() as u64).to_le_bytes());
        msg.extend_from_slice(self.password.as_bytes());
        if send_bytes(orders, order::OPEN, &msg, false).is_err() {
            let _ = kill(pid);
            let _ = wait(pid);
            let _ = (reports.close(), orders.close());
            return false;
        }
        self.child = Some(Child { pid, reports, orders });
        self.phase = Phase::Opening { sent: 0, silent, reloading, started_at: time_ms() };
        true
    }
}

fn parse_opened(content: &[u8]) -> Option<(Vec<(f32, f32)>, Option<FillFailure>)> {
    if content.len() < 5 {
        return None;
    }
    let count = u32::from_le_bytes(content[0..4].try_into().ok()?) as usize;
    let lock_code = content[4];
    let form_lock = match lock_code {
        0 => None,
        1 => Some(FillFailure::Locked),
        2 => Some(FillFailure::Signed),
        3 => Some(FillFailure::Damaged),
        _ => return None,
    };
    let rest = &content[5..];
    if count == 0 || count > MAX_PAGES || rest.len() != count.checked_mul(8)? {
        return None;
    }
    let mut sizes = Vec::with_capacity(count);
    for pair in rest.chunks_exact(8) {
        let w = f32::from_le_bytes(pair[..4].try_into().ok()?);
        let h = f32::from_le_bytes(pair[4..8].try_into().ok()?);
        if !w.is_finite() || !h.is_finite() || w <= 0.0 || h <= 0.0 {
            return None;
        }
        sizes.push((w, h));
    }
    Some((sizes, form_lock))
}

fn parse_pixels_head(content: &[u8]) -> Option<(u32, usize, usize, usize)> {
    if content.len() != 16 {
        return None;
    }
    let id = u32::from_le_bytes(content[0..4].try_into().ok()?);
    let page = u32::from_le_bytes(content[4..8].try_into().ok()?) as usize;
    let w = u32::from_le_bytes(content[8..12].try_into().ok()?) as usize;
    let h = u32::from_le_bytes(content[12..16].try_into().ok()?) as usize;
    if w == 0 || h == 0 || w > u16::MAX as usize || h > u16::MAX as usize {
        return None;
    }
    Some((id, page, w, h))
}

fn parse_blob_head(content: &[u8]) -> Option<(u32, u8, usize, usize)> {
    if content.len() != 13 {
        return None;
    }
    let id = u32::from_le_bytes(content[0..4].try_into().ok()?);
    let kind = content[4];
    let page = u32::from_le_bytes(content[5..9].try_into().ok()?) as usize;
    let total = u32::from_le_bytes(content[9..13].try_into().ok()?) as usize;
    Some((id, kind, page, total))
}

fn parse_id_off_chunk(content: &[u8]) -> Option<(u32, usize, &[u8])> {
    if content.len() < 8 {
        return None;
    }
    let id = u32::from_le_bytes(content[0..4].try_into().ok()?);
    let offset = u32::from_le_bytes(content[4..8].try_into().ok()?) as usize;
    Some((id, offset, &content[8..]))
}
