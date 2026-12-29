//! Between the PDF viewer and `pdfread`, the isolated program that holds `vayra_pdf`.
//! `pdfread` gets no files, network, sound, windows or link — only console and inbox.
//! Long buffers move in chunks through `send_bytes` / `read_bytes` (shared memory) so
//! neither a large PDF nor a 16-million-pixel page hits `MAX_SHARED`.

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
    /// Ready for the next pixel chunk of `[id: u32 LE]`.
    pub const NEXT: u8 = 4;
}

/// From `pdfread` to the viewer.
pub mod report {
    /// Ask for PDF bytes starting at `[offset: u64 LE]`.
    pub const NEED: u8 = 1;
    /// `[count: u32 LE, (w: f32 LE, h: f32 LE) * count]`.
    pub const OPENED: u8 = 2;
    /// `[code: u8]`.
    pub const FAILED: u8 = 3;
    /// `[id: u32 LE, page: u32 LE, w: u32 LE, h: u32 LE]`.
    pub const PIXELS_HEAD: u8 = 4;
    /// `[id: u32 LE, byte_offset: u32 LE, pixel_bytes...]`.
    pub const PIXELS_PART: u8 = 5;
    /// `[id: u32 LE, page: u32 LE, code: u8]`.
    pub const DRAW_FAILED: u8 = 6;
}

/// Error codes sent across the pipe (matching `vayra_pdf::Trouble`).
pub mod code {
    pub const DAMAGED: u8 = 1;
    pub const NEEDS_PASSWORD: u8 = 2;
    pub const WRONG_PASSWORD: u8 = 3;
    pub const TOO_LARGE: u8 = 4;
}

/// Most pages accepted from the helper.
pub const MAX_PAGES: usize = 100_000;
/// Most pixels drawn for a single page (capped lower when memory is tight).
pub const MAX_PIXELS: usize = 16_000_000;
/// Longest a single page or open may run before the helper is killed and restarted.
pub const TIMEOUT_MS: u64 = 20_000;
/// Upper bound per shared-memory chunk (well below `MAX_SHARED` = 16 MiB).
pub const MAX_CHUNK: usize = 4 << 20;
/// Most consecutive failures on the same page (death or `TOO_LARGE`) before giving up on it.
const MAX_PAGE_TRIES: u8 = 3;
/// Most consecutive silent restarts allowed without a finished page in between.
const MAX_RETRIES: u8 = 3;
/// Longest `poll` spends draining messages before yielding back to the UI loop.
const POLL_BUDGET_MS: u64 = 8;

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
    // Pixels (4 B) plus hayro scratch memory: keep at most 1/4 of free memory for the bitmap itself.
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

/// What happened during [`Reader::poll`].
pub enum Update {
    /// Still working; caller should poll again soon.
    Busy,
    /// Idle with no request in flight.
    Idle,
    /// Document opened with page sizes in points.
    Opened(Vec<(f32, f32)>),
    /// Opening failed (or helper died while opening).
    OpenFailed(Failure),
    /// A requested page finished drawing.
    Page(Drawn),
    /// A page failed, crashed the helper, or timed out (already remembered as bad).
    PageFailed(usize),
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

struct InFlight {
    id: u32,
    page: usize,
    scale: f32,
    turns: u8,
    expected: (usize, usize),
    started_at: u64,
    receiving: Option<Receiving>,
}

struct Receiving {
    w: usize,
    h: usize,
    bytes_got: usize,
    pixels: Vec<u32>,
}

enum Phase {
    /// Sending document bytes to helper (also used when restarting silently).
    Opening { sent: usize, silent: bool, started_at: u64 },
    /// Initial open failed permanently, or silent retries were exhausted.
    Closed,
    /// Document open; ready or drawing.
    Ready(Option<InFlight>),
}

/// Non-blocking handle to an isolated `pdfread` child process.
pub struct Reader {
    data: Arc<Vec<u8>>,
    password: String,
    child: Option<Child>,
    sizes: Vec<(f32, f32)>,
    bad: BTreeSet<usize>,
    /// `(failure_count, max_scale)` for pages that died or returned `TOO_LARGE` at a larger scale.
    page_limits: BTreeMap<usize, (u8, f32)>,
    phase: Phase,
    next_id: u32,
    retries: u8,
    last_cancel_at: u64,
}

impl Reader {
    /// Starts `pdfread` and begins sending `data` and `password`.
    pub fn start(data: Arc<Vec<u8>>, password: String) -> Result<Self, Failure> {
        let mut reader = Self {
            data,
            password,
            child: None,
            sizes: Vec::new(),
            bad: BTreeSet::new(),
            page_limits: BTreeMap::new(),
            phase: Phase::Closed,
            next_id: 1,
            retries: 0,
            last_cancel_at: 0,
        };
        if !reader.spawn_and_open(false) {
            return Err(Failure::Damaged);
        }
        Ok(reader)
    }

    pub fn is_bad(&self, page: usize) -> bool {
        self.bad.contains(&page)
    }

    /// Largest scale allowed for `page` after prior OOM/death/`TOO_LARGE` failures.
    pub fn most_scale(&self, page: usize) -> f32 {
        self.page_limits.get(&page).map_or(f32::INFINITY, |l| l.1)
    }

    /// True once the reader stopped permanently (e.g. exhausted silent restarts).
    pub fn is_dead(&self) -> bool {
        matches!(self.phase, Phase::Closed)
    }

    pub fn is_busy(&self) -> bool {
        matches!(self.phase, Phase::Opening { .. } | Phase::Ready(Some(_)))
    }

    /// The page currently being drawn and how many ms it has run.
    pub fn in_flight(&self) -> Option<(usize, u64)> {
        let Phase::Ready(Some(f)) = &self.phase else { return None };
        Some((f.page, time_ms().saturating_sub(f.started_at)))
    }

    /// Marks `page` as permanently unshowable.
    pub fn mark_bad(&mut self, page: usize) {
        self.bad.insert(page);
    }

    /// Stops and restarts the helper to preempt an off-screen slow page without marking it bad.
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
        self.spawn_and_open(true)
    }

    /// Requests drawing `page` at `scale`, `turns`, and caller's fixed `budget`.
    /// Returns `false` if busy, dead, or bad.
    pub fn draw(&mut self, page: usize, scale: f32, turns: u8, budget: usize) -> bool {
        if !matches!(self.phase, Phase::Ready(None)) || self.bad.contains(&page) {
            return false;
        }
        let Some(&size) = self.sizes.get(page) else { return false };
        let Some(expected) = expected_pixels(size, scale, turns) else {
            return false;
        };
        if expected.0.checked_mul(expected.1).is_none_or(|n| n > budget) {
            return false;
        }
        let Some(child) = &self.child else {
            self.retry_silent();
            return false;
        };
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1).max(1);
        let mut msg = Vec::with_capacity(21);
        msg.extend_from_slice(&id.to_le_bytes());
        msg.extend_from_slice(&(page as u32).to_le_bytes());
        msg.extend_from_slice(&scale.to_le_bytes());
        msg.push(turns & 3);
        msg.extend_from_slice(&(budget as u64).to_le_bytes());
        if send_bytes(child.orders, order::DRAW, &msg, false).is_err() {
            // The idle reader died before receiving the order; restart without blaming this page.
            self.retry_silent();
            return false;
        }
        self.phase = Phase::Ready(Some(InFlight {
            id,
            page,
            scale,
            turns: turns & 3,
            expected,
            started_at: time_ms(),
            receiving: None,
        }));
        true
    }

    /// Drains ready messages without blocking (up to 8 ms) and enforces the 20 s timeout.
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
            Phase::Opening { started_at, silent, .. } if now.saturating_sub(*started_at) > TIMEOUT_MS => {
                let silent = *silent;
                return Step::Done(self.fail_open(silent, Failure::Damaged));
            }
            Phase::Ready(Some(flight)) if now.saturating_sub(flight.started_at) > TIMEOUT_MS => {
                let page = flight.page;
                self.bad.insert(page);
                self.page_limits.remove(&page);
                // A bad page does not count against reader restart retries.
                self.retries = 0;
                self.retry_silent();
                return Step::Done(Update::PageFailed(page));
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

    fn fail_open(&mut self, silent: bool, why: Failure) -> Update {
        self.child = None;
        if silent {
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
        if !self.spawn_and_open(true) {
            self.phase = Phase::Closed;
        }
    }

    /// Halves the allowed scale for `page`; marks it bad only after [`MAX_PAGE_TRIES`] failures.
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
            Phase::Opening { silent, .. } => {
                let silent = *silent;
                self.fail_open(silent, Failure::Damaged)
            }
            Phase::Ready(Some(flight)) => {
                let (page, scale) = (flight.page, flight.scale);
                self.record_page_shrink(page, scale);
                // A death attributed to one page does not count against reader restart retries.
                self.retries = 0;
                self.retry_silent();
                Update::PageFailed(page)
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
            Phase::Opening { sent, silent, .. } => {
                let silent = *silent;
                match what {
                    report::NEED => {
                        let Some(off_bytes) = content.first_chunk::<8>() else {
                            return Step::Done(self.handle_death());
                        };
                        let offset = u64::from_le_bytes(*off_bytes) as usize;
                        if offset != *sent || offset >= self.data.len() {
                            return Step::Done(self.handle_death());
                        }
                        let end = offset.saturating_add(chunk_size()).min(self.data.len());
                        let mut msg = Vec::with_capacity(8 + (end - offset));
                        msg.extend_from_slice(&(offset as u64).to_le_bytes());
                        msg.extend_from_slice(&self.data[offset..end]);
                        let Some(child) = &self.child else { return Step::Done(self.handle_death()) };
                        if send_bytes(child.orders, order::DATA, &msg, false).is_err() {
                            return Step::Done(self.handle_death());
                        }
                        *sent = end;
                        Step::More
                    }
                    report::OPENED => {
                        let Some(sizes) = parse_sizes(content) else {
                            return Step::Done(self.handle_death());
                        };
                        if silent {
                            self.phase = Phase::Ready(None);
                            Step::Done(Update::Idle)
                        } else {
                            self.sizes = sizes.clone();
                            self.phase = Phase::Ready(None);
                            Step::Done(Update::Opened(sizes))
                        }
                    }
                    report::FAILED => {
                        let code = content.first().copied().unwrap_or(code::DAMAGED);
                        Step::Done(self.fail_open(silent, Failure::from_code(code)))
                    }
                    _ => Step::Done(self.handle_death()),
                }
            }
            Phase::Ready(Some(flight)) => match what {
                report::PIXELS_HEAD => {
                    let Some((id, page, w, h)) = parse_pixels_head(content) else {
                        return Step::Done(self.handle_death());
                    };
                    if id != flight.id || page != flight.page || (w, h) != flight.expected || flight.receiving.is_some() {
                        return Step::Done(self.handle_death());
                    }
                    let Some(total) = w.checked_mul(h) else { return Step::Done(self.handle_death()) };
                    let mut pixels = Vec::new();
                    if pixels.try_reserve_exact(total).is_err() {
                        let (bad_page, scale) = (flight.page, flight.scale);
                        self.record_page_shrink(bad_page, scale);
                        self.retries = 0;
                        self.retry_silent();
                        return Step::Done(Update::PageFailed(bad_page));
                    }
                    pixels.resize(total, 0);
                    flight.receiving = Some(Receiving { w, h, bytes_got: 0, pixels });
                    let Some(child) = &self.child else { return Step::Done(self.handle_death()) };
                    if send_bytes(child.orders, order::NEXT, &id.to_le_bytes(), false).is_err() {
                        return Step::Done(self.handle_death());
                    }
                    Step::More
                }
                report::PIXELS_PART => {
                    let Some((id, offset, chunk)) = parse_pixels_part(content) else {
                        return Step::Done(self.handle_death());
                    };
                    if id != flight.id {
                        return Step::Done(self.handle_death());
                    }
                    let Some(rec) = &mut flight.receiving else { return Step::Done(self.handle_death()) };
                    let total_bytes = rec.w * rec.h * 4;
                    if offset != rec.bytes_got || chunk.is_empty() || chunk.len() % 4 != 0 || offset.saturating_add(chunk.len()) > total_bytes {
                        return Step::Done(self.handle_death());
                    }
                    let px_start = offset / 4;
                    // Force opaque alpha (`0xFFRRGGBB`), as `Canvas::picture` expects `0xAARRGGBB`.
                    for (dst, src) in rec.pixels[px_start..].iter_mut().zip(chunk.chunks_exact(4)) {
                        *dst = u32::from_le_bytes([src[0], src[1], src[2], src[3]]) | 0xFF00_0000;
                    }
                    rec.bytes_got += chunk.len();
                    if rec.bytes_got == total_bytes {
                        let Phase::Ready(Some(done)) = core::mem::replace(&mut self.phase, Phase::Ready(None)) else {
                            unreachable!()
                        };
                        let rec = done.receiving.unwrap();
                        self.retries = 0;
                        return Step::Done(Update::Page(Drawn {
                            page: done.page,
                            scale: done.scale,
                            turns: done.turns,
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
                    if id != flight.id || page != flight.page {
                        return Step::Done(self.handle_death());
                    }
                    let err_code = content.get(8).copied().unwrap_or(code::DAMAGED);
                    let scale = flight.scale;
                    if err_code == code::TOO_LARGE {
                        self.record_page_shrink(page, scale);
                    } else {
                        self.bad.insert(page);
                        self.page_limits.remove(&page);
                    }
                    self.phase = Phase::Ready(None);
                    Step::Done(Update::PageFailed(page))
                }
                _ => Step::Done(self.handle_death()),
            },
            _ => Step::Done(Update::Idle),
        }
    }

    fn spawn_and_open(&mut self, silent: bool) -> bool {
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
        // Only the helper holds these now, so its end is noticed.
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
        self.phase = Phase::Opening { sent: 0, silent, started_at: time_ms() };
        true
    }
}

fn parse_sizes(content: &[u8]) -> Option<Vec<(f32, f32)>> {
    let (count_b, rest) = content.split_first_chunk::<4>()?;
    let count = u32::from_le_bytes(*count_b) as usize;
    if count == 0 || count > MAX_PAGES || rest.len() != count * 8 {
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
    Some(sizes)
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

fn parse_pixels_part(content: &[u8]) -> Option<(u32, usize, &[u8])> {
    if content.len() < 8 {
        return None;
    }
    let id = u32::from_le_bytes(content[0..4].try_into().ok()?);
    let offset = u32::from_le_bytes(content[4..8].try_into().ok()?) as usize;
    Some((id, offset, &content[8..]))
}
