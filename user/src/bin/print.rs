//! Print: sends one PDF file to a network printer using IPP and PWG/Apple raster.
//! Opened by the focused app with a single read-only file path.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

use new_os_hal::ipp::{self, Address, ColorMode, JobOptions, PageHead, PrinterInfo, Raster, RasterKind, SheetBack};
use vayra_user::files::{self, file_name, full_path};
use vayra_user::form::{grounds, lines, ROW};
use vayra_user::gfx::{Font, Rect};
use vayra_user::http::{self, Extras, Form};
use vayra_user::pdf::{fit_scale_for, pixel_budget, DocBytes, Drawn, Failure, Reader, Update};
use vayra_user::sync::Mutex;
use vayra_user::thread::{self, JoinHandle};
use vayra_user::trees;
use vayra_user::ui::{self, key, App, Event, Field, Ui};
use vayra_user::windows;
use vayra_user::*;

entry!(main);

const PREVIEW_MAX_PIXELS: usize = 200_000;
const WHEEL: i32 = 48;
const MAX_COPIES: u32 = 99;
const MAX_JOB_PAGES: usize = 10_000;
const POLL_JOB_MS: u64 = 1000;
const MAX_POLL_ROUNDS: usize = 600;
const RETRY_WAIT_MS: u64 = 2_000;
const RETRY_STEP_MS: u64 = 100;
const RETRY_LIMIT_MS: u64 = 30 * 60 * 1000;
/// A3 with 600 dots per inch has 70 million.
const MAX_PAPER_PIXELS: f64 = 150e6;
const SEND_CHUNK: usize = 16 * 1024;
const DEFAULT_MEDIA: &str = "iso_a4_210x297mm";
const LETTER_MEDIA: &str = "na_letter_8.5x11in";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Focus {
    Printer,
    Pages,
    None,
}

enum Dialog {
    Password { field: Field, wrong: bool },
    BadPage { page: usize },
}

enum JobPhase {
    Rendering,
    SendingPart,
    Monitoring,
}

struct PrintJob {
    phase: JobPhase,
    pages: Vec<usize>,
    next_idx: usize,
    addr: Address,
    printer: PrinterInfo,
    printer_name: String,
    kind: RasterKind,
    format: &'static str,
    dpi: (u32, u32),
    paper_pt: (f32, f32),
    media: String,
    color: bool,
    duplex: bool,
    sheet_back: SheetBack,
    copies: u32,
    mem_limit: usize,
    raster: Option<Raster>,
    encoded_in_part: usize,
    part_pages: usize,
    sent_pages: usize,
    sent_job_ids: Vec<u32>,
    drawing: bool,
    cancel: Arc<AtomicBool>,
    shared: Arc<Mutex<SharedJob>>,
    thread: Option<JoinHandle<Result<SendOutcome, String>>>,
}

struct SharedJob {
    status: String,
    job_id: Option<u32>,
}

enum SendOutcome {
    PartSent(Option<u32>),
    Finished(String),
    Cancelled,
}

struct PreviewPage {
    page: usize,
    w: usize,
    h: usize,
    color: Vec<u32>,
    mono: Vec<u32>,
}

struct PrintApp {
    path: String,
    loading: Option<JoinHandle<Result<Arc<Vec<u8>>, String>>>,
    data: Option<Arc<Vec<u8>>>,
    reader: Option<Reader>,
    sizes: Vec<(f32, f32)>,
    preview_page: usize,
    preview: Option<PreviewPage>,
    preview_drawing: bool,
    file_message: String,
    printer_field: Field,
    pages_field: Field,
    focus: Focus,
    probing: Option<JoinHandle<Result<(Address, PrinterInfo), String>>>,
    probed_text: String,
    address: Option<Address>,
    printer: Option<PrinterInfo>,
    printer_status: String,
    printer_error: bool,
    copies: u32,
    color: bool,
    duplex: bool,
    media_list: Vec<String>,
    media_idx: usize,
    job: Option<PrintJob>,
    cancelling: Option<JoinHandle<String>>,
    message: String,
    split_notice: bool,
    dialog: Option<Dialog>,
    scroll: i32,
    titled: bool,
}

fn main(_: u64) -> u32 {
    let saved = load_saved_address();
    let mut app = PrintApp {
        path: String::new(),
        loading: None,
        data: None,
        reader: None,
        sizes: Vec::new(),
        preview_page: 0,
        preview: None,
        preview_drawing: false,
        file_message: "No file selected".into(),
        printer_field: Field::holding(&saved, false),
        pages_field: Field::holding("All", false),
        focus: Focus::Printer,
        probing: None,
        probed_text: String::new(),
        address: None,
        printer: None,
        printer_status: if saved.is_empty() { "Enter a printer address".into() } else { "Press Find out to check the printer".into() },
        printer_error: false,
        copies: 1,
        color: true,
        duplex: false,
        media_list: vec![DEFAULT_MEDIA.into(), LETTER_MEDIA.into()],
        media_idx: 0,
        job: None,
        cancelling: None,
        message: String::new(),
        split_notice: false,
        dialog: None,
        scroll: 0,
        titled: false,
    };
    if let Some(arg) = env::args().get(1) {
        let path = full_path(arg);
        app.path = path.clone();
        app.file_message = "Opening ...".into();
        match thread::spawn(move || load_file_bytes(&path)) {
            Ok(h) => app.loading = Some(h),
            Err(_) => app.file_message = "Not enough memory".into(),
        }
    }
    if !saved.is_empty() {
        app.find_out();
    }
    ui::run(windows::PRINT.name, (760, 540), None, &mut app)
}

fn saved_addr_path() -> String {
    format!("{}/printer", windows::PRINT.own_folder())
}

fn load_saved_address() -> String {
    files::read_all(&saved_addr_path())
        .ok()
        .and_then(|b| String::from_utf8(b).ok())
        .map(|s| s.trim().to_string())
        .filter(|s| s.len() <= ipp::MAX_URI)
        .unwrap_or_default()
}

fn save_address(addr: &str) {
    let folder = windows::PRINT.own_folder();
    if trees::make_folders(&folder).is_ok() {
        let _ = trees::save(&saved_addr_path(), addr.trim().as_bytes());
    }
}

fn load_file_bytes(path: &str) -> Result<Arc<Vec<u8>>, String> {
    let size = files::stat(path).map_err(|e| format!("{e}"))?.size;
    if size > free_memory() / 4 {
        return Err("This PDF is too large for the free memory".into());
    }
    files::read_all(path).map(Arc::new).map_err(|e| format!("{e}"))
}

fn round_usize(v: f64) -> usize {
    if v <= 0.0 || !v.is_finite() { 0 } else { (v + 0.5) as usize }
}

fn round_u32(v: f64) -> u32 {
    if v <= 0.0 || !v.is_finite() { 0 } else { (v + 0.5) as u32 }
}

fn abs_f32(v: f32) -> f32 {
    if v < 0.0 { -v } else { v }
}

fn friendly_reason(reason: &str) -> &str {
    match reason {
        "media-empty" | "media-needed" => "The printer has no paper",
        "media-low" => "The printer is low on paper",
        "media-jam" => "Paper jam",
        "toner-empty" | "marker-supply-empty" => "Out of toner or ink",
        "toner-low" | "marker-supply-low" => "Low on toner or ink",
        "door-open" | "cover-open" => "Printer cover is open",
        "output-area-full" => "Output tray is full",
        "offline" | "shutdown" => "Printer is offline",
        "paused" => "Printer is paused",
        "connecting-to-device" => "Connecting to printer",
        "job-canceled-by-user" | "job-canceled-at-device" => "Cancelled",
        "aborted-by-system" => "Stopped by the printer",
        "printer-stopped" => "Printer is stopped",
        "job-printing" => "Printing",
        "job-completed-successfully" => "Done",
        "none" => "",
        other => other,
    }
}

fn format_reasons(reasons: &[String]) -> String {
    let mut parts = Vec::new();
    for r in reasons {
        let base = r.strip_suffix("-error").or_else(|| r.strip_suffix("-warning")).or_else(|| r.strip_suffix("-report")).unwrap_or(r);
        let text = friendly_reason(base);
        if !text.is_empty() && !parts.contains(&text) {
            parts.push(text);
        }
    }
    parts.join(", ")
}

fn printer_display_name(info: &PrinterInfo, addr: &Address) -> String {
    if !info.printer_name.is_empty() {
        info.printer_name.clone()
    } else if !info.make_and_model.is_empty() {
        info.make_and_model.clone()
    } else {
        addr.url.host.clone()
    }
}

fn describe_printer(info: &PrinterInfo, addr: &Address) -> String {
    let name = printer_display_name(info, addr);
    let state = match info.printer_state {
        Some(3) => "Ready",
        Some(4) => "Busy",
        Some(5) => "Stopped",
        _ => "Connected",
    };
    let reasons = format_reasons(&info.printer_state_reasons);
    if reasons.is_empty() {
        format!("{name} — {state}")
    } else {
        format!("{name} — {state}: {reasons}")
    }
}

fn friendly_net_error(err: &str, secure: bool) -> String {
    if secure
        && (err.contains("nobody trustworthy")
            || err.contains("not safe")
            || err.contains("certificate")
            || err.contains("belongs to another"))
    {
        return "The printer's certificate was refused (printers often use self-signed certificates). You can use ipp:// instead, which is not encrypted.".into();
    }
    if err.contains("refused") {
        return "No printer answered at that address".into();
    }
    if err.contains("no computer with this name") {
        return "No printer found with that name".into();
    }
    if err.contains("no permission") || err.contains("no network") {
        return "No network available".into();
    }
    if err.contains("lost") || err.contains("ended too early") {
        return "The connection to the printer was lost".into();
    }
    err.to_string()
}

fn ipp_status_error(status: u16) -> String {
    match status {
        0x0400 => "The printer could not understand the request".into(),
        0x0401 | 0x0402 | 0x0403 => "This printer wants a user name and password, which is not possible yet".into(),
        0x0404 => "The printer cannot do that right now".into(),
        0x0405 => "The printer timed out".into(),
        0x0406 => "The printer could not find this job".into(),
        0x0408 => "This print job is too large for the printer".into(),
        0x040A => "The printer does not support this document format".into(),
        0x040B => "The printer does not support one of the chosen options".into(),
        0x0500 => "The printer had an internal error".into(),
        0x0501 => "The printer does not support this operation".into(),
        0x0502 => "The printer service is not available".into(),
        0x0503 => "The printer does not support this IPP version".into(),
        0x0504 => "The printer reported a device error".into(),
        0x0505 => "The printer had a temporary error, try again".into(),
        0x0506 => "The printer is not accepting jobs right now".into(),
        0x0507 => "The printer is busy, try again".into(),
        _ => format!("The printer refused the request (0x{status:04x})"),
    }
}

fn ipp_post_raw(addr: &Address, body: &[u8]) -> Result<ipp::Response, String> {
    // Stream from `body` in small chunks so retries never allocate a second full copy.
    let extras = Extras {
        method: "POST".into(),
        form: Some(Form {
            kind: "application/ipp".into(),
            data: Vec::new(),
            files: vec![(0, body.len() as u64)],
        }),
        raw: true,
        ..Extras::default()
    };
    let mut dl = http::ask_with(&addr.url, None, false, &extras, &mut |_, off| {
        let start = usize::try_from(off).ok()?;
        let end = start.saturating_add(SEND_CHUNK).min(body.len());
        (start < end).then(|| body[start..end].to_vec())
    })
    .map_err(|e| friendly_net_error(&e, addr.url.secure))?;
    match dl.head.status {
        200 => {}
        426 => return Err("This printer requires an encrypted connection (ipps://)".into()),
        301 | 302 | 303 | 307 | 308 => {
            let to = dl.head.location.as_deref().unwrap_or("another address");
            return Err(format!("The printer redirected to {to} — enter that address directly"));
        }
        status => return Err(format!("The printer answered HTTP {status}")),
    }
    let mut raw = Vec::new();
    while let Some(chunk) = dl.next().map_err(|e| friendly_net_error(&e, addr.url.secure))? {
        if raw.len().saturating_add(chunk.len()) > ipp::MAX_RESPONSE {
            return Err("The printer's answer is too large".into());
        }
        raw.extend_from_slice(&chunk);
    }
    ipp::decode_response(&raw).map_err(|_| "The printer sent an unreadable answer".to_string())
}

fn ipp_post(addr: &Address, body: &[u8]) -> Result<ipp::Response, String> {
    let resp = ipp_post_raw(addr, body)?;
    if resp.status >= 0x0100 {
        return Err(ipp_status_error(resp.status));
    }
    Ok(resp)
}

fn partial_error(sent: usize, total: usize, why: &str) -> String {
    if sent == 0 {
        why.to_string()
    } else if sent == 1 {
        format!("The first 1 of {total} pages was sent. The rest failed: {why}")
    } else {
        format!("The first {sent} of {total} pages were sent. The rest failed: {why}")
    }
}

fn is_retryable_status(status: u16) -> bool {
    matches!(status, 0x0505 | 0x0506 | 0x0507)
}

fn describe_job_state(printer_name: &str, info: &PrinterInfo) -> String {
    let reasons = format_reasons(&info.job_state_reasons);
    match info.job_state {
        Some(9) if reasons.is_empty() => format!("Printed on {printer_name}"),
        Some(9) => format!("{printer_name}: {reasons}"),
        Some(7) => "Cancelled".into(),
        Some(8) if reasons.is_empty() => "Stopped by the printer".into(),
        Some(8) => format!("Stopped: {reasons}"),
        Some(6) if reasons.is_empty() => format!("{printer_name} — Stopped"),
        Some(6) => format!("{printer_name} — {reasons}"),
        Some(5) if reasons.is_empty() => format!("Sent to {printer_name} — Printing"),
        Some(5) => format!("{printer_name} — {reasons}"),
        Some(3 | 4) if reasons.is_empty() => format!("Sent to {printer_name} — Waiting"),
        Some(3 | 4) => format!("{printer_name} — {reasons}"),
        _ => "The job was already finished".into(),
    }
}

fn cancel_job_on_printer(addr: &Address, printer_name: &str, job_id: u32, req_id: u32) -> SendOutcome {
    match ipp_post_raw(addr, &ipp::cancel_job(req_id, &addr.uri, job_id)) {
        Ok(resp) if resp.status < 0x0100 => SendOutcome::Cancelled,
        Ok(resp) if resp.status == 0x0404 => match ipp_post(addr, &ipp::get_job_attributes(req_id.saturating_add(1), &addr.uri, job_id)) {
            Ok(job_resp) => SendOutcome::Finished(describe_job_state(printer_name, &job_resp.info)),
            Err(_) => SendOutcome::Finished("The job was already finished".into()),
        },
        Ok(resp) => SendOutcome::Finished(ipp_status_error(resp.status)),
        Err(why) => SendOutcome::Finished(why),
    }
}

fn cancel_jobs_on_printer(addr: &Address, printer_name: &str, job_ids: &[u32], first_req_id: u32) -> String {
    let mut last_msg = String::from("Cancelled");
    let mut any_cancelled = false;
    let mut req_id = first_req_id;
    for &id in job_ids {
        if let Ok(job_resp) = ipp_post(addr, &ipp::get_job_attributes(req_id, &addr.uri, id)) {
            req_id = req_id.saturating_add(1);
            if matches!(job_resp.info.job_state, Some(7 | 8 | 9)) {
                last_msg = describe_job_state(printer_name, &job_resp.info);
                continue;
            }
        } else {
            req_id = req_id.saturating_add(1);
        }
        match cancel_job_on_printer(addr, printer_name, id, req_id) {
            SendOutcome::Cancelled | SendOutcome::PartSent(_) => any_cancelled = true,
            SendOutcome::Finished(msg) => last_msg = msg,
        }
        req_id = req_id.saturating_add(2);
    }
    if any_cancelled { "Cancelled".into() } else { last_msg }
}

fn build_media_list(info: &PrinterInfo) -> Vec<String> {
    let mut list = Vec::new();
    let mut add = |name: &str| {
        if ipp::media_size_pt(name).is_some() && !list.iter().any(|x: &String| x == name) {
            list.push(name.to_string());
        }
    };
    if let Some(def) = &info.media_default {
        add(def);
    }
    let source = if !info.media_ready.is_empty() { &info.media_ready } else { &info.media_supported };
    for want in [DEFAULT_MEDIA, LETTER_MEDIA] {
        if source.iter().any(|m| m == want) {
            add(want);
        }
    }
    if list.is_empty() {
        list.push(DEFAULT_MEDIA.into());
        list.push(LETTER_MEDIA.into());
    }
    list
}

fn choose_format(info: &PrinterInfo) -> Result<(RasterKind, &'static str), &'static str> {
    if info.supports_pwg() || info.document_formats.is_empty() {
        Ok((RasterKind::Pwg, "image/pwg-raster"))
    } else if info.supports_urf() {
        Ok((RasterKind::Apple, "image/urf"))
    } else {
        Err("This printer does not support PWG or Apple raster printing")
    }
}

fn choose_dpi(info: &PrinterInfo, kind: RasterKind, paper_pt: (f32, f32), budget: usize) -> Option<(u32, u32)> {
    let supported = match kind {
        RasterKind::Pwg => info.pwg_resolutions.clone(),
        RasterKind::Apple => info.urf_resolutions(),
    };
    let mut candidates: Vec<(u32, u32)> = [300u32, 200, 150]
        .into_iter()
        .filter(|&d| supported.is_empty() || supported.contains(&(d, d)))
        .map(|d| (d, d))
        .collect();
    if candidates.is_empty() {
        let mut sorted = supported;
        sorted.sort_by_key(|&(x, y)| x.max(y));
        if let Some(&best) = sorted.iter().rev().find(|&&(x, y)| x.max(y) <= 300).or_else(|| sorted.first()) {
            candidates.push(best);
        } else {
            candidates.push((150, 150));
        }
    }
    for &(dx, dy) in &candidates {
        let pw = round_usize(paper_pt.0 as f64 * dx as f64 / 72.0).max(1);
        let ph = round_usize(paper_pt.1 as f64 * dy as f64 / 72.0).max(1);
        if pw.checked_mul(ph).is_some_and(|n| n <= budget) {
            return Some((dx, dy));
        }
    }
    // Lines are made one by one, so the paper may have more points than fit in memory, but not any number.
    candidates.into_iter().rev().find(|&(dx, dy)| {
        (paper_pt.0 as f64 * dx as f64 / 72.0) * (paper_pt.1 as f64 * dy as f64 / 72.0) <= MAX_PAPER_PIXELS
    })
}

fn printer_supports_color(info: &PrinterInfo) -> bool {
    choose_format(info).ok().is_some_and(|(kind, _)| info.supports_color_raster(kind))
}

fn parse_pages(text: &str, total: usize) -> Result<Vec<usize>, String> {
    if total == 0 {
        return Err("This PDF has no pages".into());
    }
    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("all") {
        if total > MAX_JOB_PAGES {
            return Err(format!("Too many pages ({total}); enter a range of at most {MAX_JOB_PAGES} pages"));
        }
        return Ok((0..total).collect());
    }
    let mut out = Vec::new();
    for part in trimmed.split(',') {
        let p = part.trim();
        if p.is_empty() {
            return Err(format!("Enter \"All\" or pages between 1 and {total} (like 1-3, 5)"));
        }
        if let Some((a_s, b_s)) = p.split_once('-') {
            let a = a_s.trim().parse::<usize>().map_err(|_| format!("Enter \"All\" or pages between 1 and {total} (like 1-3, 5)"))?;
            let b = b_s.trim().parse::<usize>().map_err(|_| format!("Enter \"All\" or pages between 1 and {total} (like 1-3, 5)"))?;
            if a == 0 || b < a || b > total {
                return Err(format!("Enter \"All\" or pages between 1 and {total} (like 1-3, 5)"));
            }
            for page in a..=b {
                if out.len() >= MAX_JOB_PAGES {
                    return Err(format!("Select at most {MAX_JOB_PAGES} pages at a time"));
                }
                out.push(page - 1);
            }
        } else {
            let n = p.parse::<usize>().map_err(|_| format!("Enter \"All\" or pages between 1 and {total} (like 1-3, 5)"))?;
            if n == 0 || n > total {
                return Err(format!("Enter \"All\" or pages between 1 and {total} (like 1-3, 5)"));
            }
            if out.len() >= MAX_JOB_PAGES {
                return Err(format!("Select at most {MAX_JOB_PAGES} pages at a time"));
            }
            out.push(n - 1);
        }
    }
    if out.is_empty() {
        return Err(format!("Enter \"All\" or pages between 1 and {total} (like 1-3, 5)"));
    }
    Ok(out)
}

fn page_placement(src_pt: (f32, f32), paper_pt: (f32, f32), dpi: (u32, u32)) -> (u8, f32, usize, usize, usize, usize, usize, usize) {
    let page_wide = src_pt.0 > src_pt.1;
    let paper_tall = paper_pt.1 > paper_pt.0;
    let turns = if page_wide == paper_tall && abs_f32(src_pt.0 - src_pt.1) > 1.0 && abs_f32(paper_pt.0 - paper_pt.1) > 1.0 {
        1u8
    } else {
        0u8
    };
    let (eff_w, eff_h) = if turns == 1 { (src_pt.1, src_pt.0) } else { src_pt };
    let fit = (paper_pt.0 / eff_w.max(1.0)).min(paper_pt.1 / eff_h.max(1.0)).min(1.0);
    let paper_w = round_usize(paper_pt.0 as f64 * dpi.0 as f64 / 72.0).max(1);
    let paper_h = round_usize(paper_pt.1 as f64 * dpi.1 as f64 / 72.0).max(1);
    let dst_w = round_usize(eff_w as f64 * fit as f64 * dpi.0 as f64 / 72.0).clamp(1, paper_w);
    let dst_h = round_usize(eff_h as f64 * fit as f64 * dpi.1 as f64 / 72.0).clamp(1, paper_h);
    let off_x = (paper_w - dst_w) / 2;
    let off_y = (paper_h - dst_h) / 2;
    (turns, fit, paper_w, paper_h, dst_w, dst_h, off_x, off_y)
}

/// Adds a page. `false` if it takes too much memory.
fn encode_page(
    raster: &mut Raster,
    drawn: &Drawn,
    src_pt: (f32, f32),
    paper_pt: (f32, f32),
    dpi: (u32, u32),
    use_color: bool,
    duplex: bool,
    is_back: bool,
    sheet_back: SheetBack,
    media: &str,
) -> bool {
    let (_, _, paper_w, paper_h, dst_w, dst_h, off_x, off_y) = page_placement(src_pt, paper_pt, dpi);
    let ((cross_feed_transform, feed_transform), (flip_x, flip_y)) = ipp::back_transform(duplex, is_back, sheet_back);
    let color = if use_color { ColorMode::Srgb } else { ColorMode::Sgray };
    let head = PageHead {
        width: paper_w as u32,
        height: paper_h as u32,
        x_dpi: dpi.0,
        y_dpi: dpi.1,
        page_size_pt: (round_u32(paper_pt.0 as f64), round_u32(paper_pt.1 as f64)),
        color,
        total_pages: 0,
        duplex,
        tumble: false,
        copies: 0,
        cross_feed_transform,
        feed_transform,
        media_name: media.to_string(),
    };
    raster.page(&head);
    let bpp = color.bytes_per_pixel();
    let line_bytes = paper_w * bpp;
    let white_row = vec![0xFFu8; line_bytes];
    let mut row = vec![0xFFu8; line_bytes];

    // The page before it is there, too, and growing takes a second copy.
    let most = raster.len() + (free_memory() / 4) as usize;
    for y in 0..paper_h {
        if raster.len() > most {
            return false;
        }
        let orig_y = if flip_y { paper_h - 1 - y } else { y };
        if orig_y < off_y || orig_y >= off_y + dst_h || drawn.w == 0 || drawn.h == 0 {
            raster.line(&white_row);
            continue;
        }
        row.fill(0xFF);
        let sy = ((orig_y - off_y) as u64 * drawn.h as u64 / dst_h.max(1) as u64).min(drawn.h.saturating_sub(1) as u64) as usize;
        let src_row_start = sy * drawn.w;
        for x in 0..paper_w {
            let orig_x = if flip_x { paper_w - 1 - x } else { x };
            if orig_x < off_x || orig_x >= off_x + dst_w {
                continue;
            }
            let dx = orig_x - off_x;
            let sx = (dx as u64 * drawn.w as u64 / dst_w.max(1) as u64).min(drawn.w.saturating_sub(1) as u64) as usize;
            let px = drawn.pixels.get(src_row_start + sx).copied().unwrap_or(0x00FF_FFFF);
            let r = ((px >> 16) & 0xFF) as u8;
            let g = ((px >> 8) & 0xFF) as u8;
            let b = (px & 0xFF) as u8;
            let at = x * bpp;
            if bpp == 3 {
                row[at] = r;
                row[at + 1] = g;
                row[at + 2] = b;
            } else {
                row[at] = ((r as u32 * 77 + g as u32 * 150 + b as u32 * 29 + 128) >> 8) as u8;
            }
        }
        raster.line(&row);
    }
    true
}

fn spawn_send_thread(
    addr: Address,
    printer: PrinterInfo,
    printer_name: String,
    kind: RasterKind,
    doc_format: &'static str,
    job_name: String,
    copies: u32,
    sides: Option<&'static str>,
    media: String,
    color_mode: Option<&'static str>,
    document: Vec<u8>,
    final_part: bool,
    cancel: Arc<AtomicBool>,
    shared: Arc<Mutex<SharedJob>>,
) -> Result<JoinHandle<Result<SendOutcome, String>>, SysError> {
    thread::spawn(move || {
        if cancel.load(Ordering::Acquire) {
            return Ok(SendOutcome::Cancelled);
        }
        let opts = JobOptions {
            job_name: &job_name,
            document_format: doc_format,
            copies: Some(copies),
            sides,
            media: Some(&media),
            color_mode,
        };
        let req = ipp::print_job(1, &addr.uri, &opts, &printer, kind, &document);
        drop(document);
        let retry_deadline = time_ms().saturating_add(RETRY_LIMIT_MS);
        let resp = loop {
            if cancel.load(Ordering::Acquire) {
                return Ok(SendOutcome::Cancelled);
            }
            let r = ipp_post_raw(&addr, &req)?;
            if r.status < 0x0100 {
                break r;
            }
            if !is_retryable_status(r.status) || time_ms() >= retry_deadline {
                return Err(ipp_status_error(r.status));
            }
            shared.lock().status = "Waiting for the printer".into();
            for _ in 0..(RETRY_WAIT_MS / RETRY_STEP_MS) {
                if cancel.load(Ordering::Acquire) {
                    return Ok(SendOutcome::Cancelled);
                }
                sleep_ms(RETRY_STEP_MS);
            }
        };
        drop(req);
        let job_id = resp.info.job_id;
        {
            let mut st = shared.lock();
            st.job_id = job_id;
            st.status = format!("Sent to {printer_name}");
        }
        if cancel.load(Ordering::Acquire) {
            return Ok(match job_id {
                Some(id) => cancel_job_on_printer(&addr, &printer_name, id, 2),
                None => SendOutcome::Cancelled,
            });
        }
        if !final_part {
            return Ok(SendOutcome::PartSent(job_id));
        }
        let Some(id) = job_id else {
            return Ok(SendOutcome::Finished(format!("Sent to {printer_name}")));
        };
        for round in 0..MAX_POLL_ROUNDS {
            if cancel.load(Ordering::Acquire) {
                return Ok(cancel_job_on_printer(&addr, &printer_name, id, 3 + round as u32));
            }
            sleep_ms(POLL_JOB_MS);
            if cancel.load(Ordering::Acquire) {
                return Ok(cancel_job_on_printer(&addr, &printer_name, id, 3 + round as u32));
            }
            let poll_req = ipp::get_job_attributes(10 + round as u32, &addr.uri, id);
            let Ok(poll_resp) = ipp_post(&addr, &poll_req) else {
                continue;
            };
            let job_reasons = &poll_resp.info.job_state_reasons;
            let reasons = format_reasons(job_reasons);
            let need_printer_reasons = poll_resp.info.job_state == Some(6)
                || job_reasons.is_empty()
                || job_reasons.iter().any(|r| matches!(r.as_str(), "none" | "printer-stopped" | "job-printing"));
            let printer_reasons = if need_printer_reasons && !matches!(poll_resp.info.job_state, Some(7 | 8 | 9)) {
                ipp_post(&addr, &ipp::get_printer_attributes(1000 + round as u32, &addr.uri))
                    .ok()
                    .map(|pr| format_reasons(&pr.info.printer_state_reasons))
                    .unwrap_or_default()
            } else {
                String::new()
            };
            let shown_reasons = match (reasons.as_str(), printer_reasons.as_str()) {
                ("", p) | ("Printing", p) | ("Printer is stopped", p) if !p.is_empty() => p.to_string(),
                (j, _) if !j.is_empty() => j.to_string(),
                (_, p) => p.to_string(),
            };
            match poll_resp.info.job_state {
                Some(9) => {
                    let msg = if reasons.is_empty() { format!("Printed on {printer_name}") } else { format!("{printer_name}: {reasons}") };
                    return Ok(SendOutcome::Finished(msg));
                }
                Some(7) => return Ok(SendOutcome::Cancelled),
                Some(8) => {
                    let msg = if shown_reasons.is_empty() { "Stopped by the printer".into() } else { format!("Stopped: {shown_reasons}") };
                    return Ok(SendOutcome::Finished(msg));
                }
                Some(6) => {
                    let mut st = shared.lock();
                    st.status = if shown_reasons.is_empty() {
                        format!("{printer_name} — Stopped")
                    } else {
                        format!("{printer_name} — {shown_reasons}")
                    };
                }
                Some(5) => {
                    let mut st = shared.lock();
                    st.status = if shown_reasons.is_empty() {
                        format!("Sent to {printer_name} — Printing")
                    } else {
                        format!("{printer_name} — {shown_reasons}")
                    };
                }
                Some(3 | 4) => {
                    let mut st = shared.lock();
                    st.status = if shown_reasons.is_empty() {
                        format!("Sent to {printer_name} — Waiting")
                    } else {
                        format!("{printer_name} — {shown_reasons}")
                    };
                }
                _ => {}
            }
        }
        Ok(SendOutcome::Finished(format!("Sent to {printer_name}, still waiting")))
    })
}

impl PrintApp {
    fn open_with_password(&mut self, password: String) {
        let Some(data) = self.data.clone() else { return };
        self.sizes.clear();
        self.preview_page = 0;
        self.preview = None;
        self.preview_drawing = false;
        match Reader::start(DocBytes::new(data), password) {
            Ok(r) => {
                self.reader = Some(r);
                self.file_message = "Opening ...".into();
            }
            Err(_) => {
                self.reader = None;
                self.file_message = "Cannot start the PDF reader".into();
            }
        }
    }

    fn find_out(&mut self) {
        if self.probing.is_some() || self.job.is_some() {
            return;
        }
        let text = self.printer_field.text.clone();
        let Some(addr) = ipp::parse_address(&text) else {
            self.address = None;
            self.printer = None;
            self.probed_text.clear();
            self.printer_status = "That is not a valid printer address".into();
            self.printer_error = true;
            return;
        };
        self.probed_text = text.trim().to_string();
        self.printer_status = "Looking up printer ...".into();
        self.printer_error = false;
        let query_addr = addr.clone();
        match thread::spawn(move || {
            let req = ipp::get_printer_attributes(1, &query_addr.uri);
            let resp = ipp_post(&query_addr, &req)?;
            Ok((query_addr, resp.info))
        }) {
            Ok(h) => self.probing = Some(h),
            Err(_) => {
                self.printer_status = "Not enough memory".into();
                self.printer_error = true;
            }
        }
    }

    fn start_print(&mut self) {
        if self.job.is_some() || self.sizes.is_empty() {
            return;
        }
        if self.preview_drawing {
            self.preview_drawing = false;
            if let Some(r) = &mut self.reader {
                let _ = r.cancel_current();
            }
        }
        let (Some(addr), Some(printer)) = (self.address.clone(), self.printer.clone()) else {
            self.message = "Press Find out to check the printer first".into();
            return;
        };
        let pages = match parse_pages(&self.pages_field.text, self.sizes.len()) {
            Ok(p) => p,
            Err(why) => {
                self.message = why;
                return;
            }
        };
        let (kind, format) = match choose_format(&printer) {
            Ok(f) => f,
            Err(why) => {
                self.message = why.into();
                return;
            }
        };
        let media = self.media_list.get(self.media_idx).cloned().unwrap_or_else(|| DEFAULT_MEDIA.into());
        let paper_pt = ipp::media_size_pt(&media).unwrap_or((595.28, 841.89));
        let budget = pixel_budget();
        let Some(dpi) = choose_dpi(&printer, kind, paper_pt, budget) else {
            self.message = "This paper is too large to print on".into();
            return;
        };
        let mem_limit = ((free_memory() / 8) as usize).min(32 << 20).max(64 << 10);
        let name = printer_display_name(&printer, &addr);
        self.split_notice = false;
        self.message = format!("Page 1 of {}", pages.len());
        let use_color = self.color && printer.supports_color_raster(kind);
        let use_duplex = self.duplex && printer.supports_duplex();
        let sheet_back = printer.sheet_back_mode(kind);
        self.job = Some(PrintJob {
            phase: JobPhase::Rendering,
            pages,
            next_idx: 0,
            addr,
            printer,
            printer_name: name,
            kind,
            format,
            dpi,
            paper_pt,
            media,
            color: use_color,
            duplex: use_duplex,
            sheet_back,
            copies: self.copies.clamp(1, MAX_COPIES),
            mem_limit,
            raster: Some(Raster::new(kind)),
            encoded_in_part: 0,
            part_pages: 0,
            sent_pages: 0,
            sent_job_ids: Vec::new(),
            drawing: false,
            cancel: Arc::new(AtomicBool::new(false)),
            shared: Arc::new(Mutex::new(SharedJob { status: String::new(), job_id: None })),
            thread: None,
        });
    }

    fn cancel_job(&mut self) {
        let Some(job) = self.job.take() else { return };
        job.cancel.store(true, Ordering::Release);
        let mut prev_ids = job.sent_job_ids;
        let cur_id = job.shared.lock().job_id;
        let (addr, name, sent_pages, total_pages) = (job.addr, job.printer_name, job.sent_pages, job.pages.len());
        if let Some(t) = job.thread {
            // The thread checks `cancel` and cancels its own part if accepted; we also cancel earlier parts.
            self.message = "Cancelling ...".into();
            if let Ok(h) = thread::spawn(move || {
                let mut msg = match t.join() {
                    Ok(SendOutcome::Finished(m)) => m,
                    Ok(SendOutcome::Cancelled) => "Cancelled".into(),
                    Ok(SendOutcome::PartSent(Some(id))) => {
                        if !prev_ids.contains(&id) {
                            prev_ids.push(id);
                        }
                        return cancel_jobs_on_printer(&addr, &name, &prev_ids, 200);
                    }
                    Ok(SendOutcome::PartSent(None)) => "Cancelled".into(),
                    Err(why) => partial_error(sent_pages, total_pages, &why),
                };
                if !prev_ids.is_empty() {
                    let prev_msg = cancel_jobs_on_printer(&addr, &name, &prev_ids, 200);
                    if msg == "Cancelled" {
                        msg = prev_msg;
                    }
                }
                msg
            }) {
                self.cancelling = Some(h);
            }
        } else {
            if let Some(id) = cur_id {
                if !prev_ids.contains(&id) {
                    prev_ids.push(id);
                }
            }
            if !prev_ids.is_empty() {
                self.message = "Cancelling ...".into();
                if let Ok(h) = thread::spawn(move || cancel_jobs_on_printer(&addr, &name, &prev_ids, 99)) {
                    self.cancelling = Some(h);
                }
            } else {
                self.message = "Cancelled".into();
            }
        }
        if job.drawing {
            if let Some(r) = &mut self.reader {
                let _ = r.cancel_current();
            }
        }
    }

    fn dispatch_raster(&mut self, final_part: bool) {
        let Some(job) = &mut self.job else { return };
        let Some(raster) = job.raster.take() else { return };
        let doc = raster.finish();
        job.part_pages = job.encoded_in_part;
        job.encoded_in_part = 0;
        if !final_part {
            self.split_notice = true;
        }
        let sides = if job.duplex { Some("two-sided-long-edge") } else { Some("one-sided") };
        let color_mode = if job.color { Some("color") } else { Some("monochrome") };
        let job_name = if self.path.is_empty() { "Document".into() } else { file_name(&self.path).to_string() };
        let status = format!("Sending to {} ...", job.printer_name);
        {
            let mut st = job.shared.lock();
            st.job_id = None;
            st.status = status.clone();
        }
        self.message = status;
        match spawn_send_thread(
            job.addr.clone(),
            job.printer.clone(),
            job.printer_name.clone(),
            job.kind,
            job.format,
            job_name,
            job.copies,
            sides,
            job.media.clone(),
            color_mode,
            doc,
            final_part,
            job.cancel.clone(),
            job.shared.clone(),
        ) {
            Ok(h) => {
                job.thread = Some(h);
                job.phase = if final_part { JobPhase::Monitoring } else { JobPhase::SendingPart };
            }
            Err(_) => {
                self.message = partial_error(job.sent_pages, job.pages.len(), "Not enough memory to send the job");
                self.job = None;
            }
        }
    }

    fn tick_background(&mut self) -> bool {
        let mut busy = false;
        if let Some(h) = self.cancelling.take_if(|h| h.is_finished()) {
            self.message = h.join();
        }
        busy |= self.cancelling.is_some();

        if let Some(h) = self.loading.take_if(|h| h.is_finished()) {
            match h.join() {
                Ok(data) => {
                    self.data = Some(data);
                    self.open_with_password(String::new());
                }
                Err(why) => self.file_message = why,
            }
        }
        busy |= self.loading.is_some();

        if let Some(h) = self.probing.take_if(|h| h.is_finished()) {
            match h.join() {
                Ok((addr, info)) => {
                    if self.printer_field.text.trim() == self.probed_text {
                        save_address(&self.printer_field.text);
                        self.printer_status = describe_printer(&info, &addr);
                        self.printer_error = info.printer_state == Some(5);
                        let max_copies = info.copies_range.map_or(1, |(_, hi)| hi.min(MAX_COPIES));
                        self.copies = self.copies.clamp(1, max_copies);
                        self.color = printer_supports_color(&info);
                        self.duplex = self.duplex && info.supports_duplex();
                        self.media_list = build_media_list(&info);
                        self.media_idx = 0;
                        self.address = Some(addr);
                        self.printer = Some(info);
                    } else {
                        self.address = None;
                        self.printer = None;
                        self.probed_text.clear();
                        self.printer_status = "Press Find out to check the printer".into();
                        self.printer_error = false;
                    }
                }
                Err(why) => {
                    let same = self.printer_field.text.trim() == self.probed_text;
                    self.address = None;
                    self.printer = None;
                    self.probed_text.clear();
                    if same {
                        self.printer_status = why;
                        self.printer_error = true;
                    } else {
                        self.printer_status = "Press Find out to check the printer".into();
                        self.printer_error = false;
                    }
                }
            }
        }
        busy |= self.probing.is_some();

        if let Some(reader) = &mut self.reader {
            match reader.poll() {
                Update::Busy => busy = true,
                Update::Idle | Update::Look(_) | Update::LookFailed(_) | Update::Filled(_) | Update::FillFailed(_) | Update::ReloadFailed => {}
                Update::Opened(sizes) => {
                    let count = sizes.len();
                    self.sizes = sizes;
                    self.preview_page = 0;
                    self.preview = None;
                    self.file_message = if count == 1 { "1 page".into() } else { format!("{count} pages") };
                }
                Update::OpenFailed(Failure::NeedsPassword) => {
                    self.reader = None;
                    self.file_message = "Password required".into();
                    self.dialog = Some(Dialog::Password { field: Field::secret(), wrong: false });
                }
                Update::OpenFailed(Failure::WrongPassword) => {
                    self.reader = None;
                    self.file_message = "Wrong password".into();
                    self.dialog = Some(Dialog::Password { field: Field::secret(), wrong: true });
                }
                Update::OpenFailed(Failure::TooLarge) => {
                    self.reader = None;
                    self.file_message = "This PDF is too large for the free memory".into();
                }
                Update::OpenFailed(Failure::Damaged) => {
                    self.reader = None;
                    self.file_message = "This PDF is damaged or cannot be read".into();
                }
                Update::Page(drawn) => {
                    let is_job_draw = self.job.as_ref().is_some_and(|j| j.drawing);
                    if !is_job_draw {
                        if self.preview_drawing {
                            self.preview_drawing = false;
                            let mono = drawn.pixels.iter().map(|&px| {
                                let r = (px >> 16) & 0xFF;
                                let g = (px >> 8) & 0xFF;
                                let b = px & 0xFF;
                                let y = (r * 77 + g * 150 + b * 29 + 128) >> 8;
                                0xFF00_0000 | (y << 16) | (y << 8) | y
                            }).collect();
                            self.preview = Some(PreviewPage {
                                page: drawn.page,
                                w: drawn.w,
                                h: drawn.h,
                                color: drawn.pixels,
                                mono,
                            });
                        }
                    } else {
                        let mut flush_split = false;
                        let mut flush_final = false;
                        let mut too_large = None;
                        if let Some(job) = &mut self.job {
                            if job.drawing {
                                job.drawing = false;
                                let src_pt = self.sizes.get(drawn.page).copied().unwrap_or((595.28, 841.89));
                                if let Some(mut raster) = job.raster.take() {
                                    let is_back = job.next_idx % 2 == 1;
                                    let fits = encode_page(
                                        &mut raster,
                                        &drawn,
                                        src_pt,
                                        job.paper_pt,
                                        job.dpi,
                                        job.color,
                                        job.duplex,
                                        is_back,
                                        job.sheet_back,
                                        &job.media,
                                    );
                                    if !fits {
                                        too_large = Some(partial_error(job.sent_pages, job.pages.len(), "Not enough memory for this page"));
                                    }
                                    job.raster = Some(raster);
                                    job.encoded_in_part += 1;
                                }
                                job.next_idx += 1;
                                let can_split = !job.duplex || job.next_idx % 2 == 0;
                                if job.next_idx >= job.pages.len() {
                                    flush_final = true;
                                } else if can_split && job.raster.as_ref().is_some_and(|r| r.len() > job.mem_limit) {
                                    flush_split = true;
                                } else {
                                    self.message = format!("Page {} of {}", job.next_idx + 1, job.pages.len());
                                }
                            }
                        }
                        if let Some(why) = too_large {
                            self.message = why;
                            self.job = None;
                        } else if flush_final {
                            self.dispatch_raster(true);
                        } else if flush_split {
                            self.dispatch_raster(false);
                        }
                    }
                }
                Update::PageFailed(page) => {
                    let is_job_draw = self.job.as_ref().is_some_and(|j| j.drawing);
                    if !is_job_draw {
                        self.preview_drawing = false;
                    } else {
                        let ask = self.reader.as_ref().is_none_or(|r| r.is_bad(page) || r.is_dead());
                        if let Some(job) = &mut self.job {
                            if job.drawing {
                                job.drawing = false;
                                if ask {
                                    self.dialog = Some(Dialog::BadPage { page });
                                } else {
                                    busy = true;
                                }
                            }
                        }
                    }
                }
            }
        }

        if let Some(job) = &mut self.job {
            match job.phase {
                JobPhase::Rendering => {
                    if !job.drawing && self.dialog.is_none() {
                        if job.next_idx >= job.pages.len() {
                            if job.raster.as_ref().is_some_and(|r| !r.is_empty()) {
                                self.dispatch_raster(true);
                            } else {
                                self.message = "Nothing to print".into();
                                self.job = None;
                            }
                        } else if let Some(&page_idx) = job.pages.get(job.next_idx) {
                            let src_pt = self.sizes.get(page_idx).copied().unwrap_or((595.28, 841.89));
                            let (turns, fit, ..) = page_placement(src_pt, job.paper_pt, job.dpi);
                            let wanted = (fit * job.dpi.0.max(job.dpi.1) as f32 / 72.0).max(0.01);
                            let budget = pixel_budget();
                            let limit = self.reader.as_ref().map_or(f32::INFINITY, |r| r.most_scale(page_idx));
                            let Some(scale) = fit_scale_for(src_pt, wanted.min(limit), budget) else {
                                self.dialog = Some(Dialog::BadPage { page: page_idx });
                                return true;
                            };
                            if let Some(r) = &mut self.reader {
                                if r.is_bad(page_idx) || r.is_dead() {
                                    self.dialog = Some(Dialog::BadPage { page: page_idx });
                                } else if r.is_busy() {
                                    busy = true;
                                } else if r.draw(page_idx, scale, turns, budget) {
                                    job.drawing = true;
                                    self.message = format!("Page {} of {}", job.next_idx + 1, job.pages.len());
                                    busy = true;
                                }
                            }
                        }
                    } else {
                        busy = true;
                    }
                }
                JobPhase::SendingPart | JobPhase::Monitoring => {
                    let live = job.shared.lock().status.clone();
                    if !live.is_empty() {
                        self.message = live;
                    }
                    if job.thread.as_ref().is_some_and(JoinHandle::is_finished) {
                        let t = job.thread.take().unwrap();
                        match t.join() {
                            Ok(SendOutcome::PartSent(maybe_id)) => {
                                if let Some(id) = maybe_id {
                                    job.sent_job_ids.push(id);
                                }
                                job.sent_pages = job.sent_pages.saturating_add(job.part_pages);
                                job.part_pages = 0;
                                job.shared.lock().job_id = None;
                                job.raster = Some(Raster::new(job.kind));
                                job.phase = JobPhase::Rendering;
                                self.message = format!("Page {} of {}", job.next_idx + 1, job.pages.len());
                                busy = true;
                            }
                            Ok(SendOutcome::Finished(msg)) => {
                                self.message = msg;
                                self.job = None;
                            }
                            Ok(SendOutcome::Cancelled) => {
                                self.message = "Cancelled".into();
                                self.job = None;
                            }
                            Err(why) => {
                                self.message = partial_error(job.sent_pages, job.pages.len(), &why);
                                self.job = None;
                            }
                        }
                    } else {
                        busy = true;
                    }
                }
            }
        }
        if self.job.is_none() && !self.preview_drawing && !self.sizes.is_empty() {
            let need = self.preview.as_ref().is_none_or(|p| p.page != self.preview_page);
            if need {
                if let Some(&src_pt) = self.sizes.get(self.preview_page) {
                    let limit = self.reader.as_ref().map_or(f32::INFINITY, |r| r.most_scale(self.preview_page));
                    let budget = pixel_budget().min(PREVIEW_MAX_PIXELS);
                    if let Some(scale) = fit_scale_for(src_pt, (280.0 / src_pt.0.max(1.0)).min(360.0 / src_pt.1.max(1.0)).min(limit).max(0.05), budget) {
                        if let Some(r) = &mut self.reader {
                            if !r.is_bad(self.preview_page) && !r.is_dead() && !r.is_busy() && r.draw(self.preview_page, scale, 0, budget) {
                                self.preview_drawing = true;
                                busy = true;
                            }
                        }
                    }
                }
            }
        }
        busy
    }

    fn draw_preview(&mut self, ui: &mut Ui, area: Rect) {
        let t = ui.theme;
        let bg = if t.is_light() { t.card } else { t.sidebar };
        ui.canvas.fill(area, bg);
        ui.canvas.fill(Rect::new(area.right() - 1, area.y, 1, area.h), t.line);

        let mut inner = Rect::new(area.x, area.y, (area.w - 1).max(0), area.h);
        let nav = inner.cut_bottom(42);
        let stage = inner.inset(20);

        if self.sizes.is_empty() {
            let title = if self.loading.is_some() || self.reader.is_some() { "Loading preview ..." } else { "No preview" };
            let _ = ui.empty(stage, "document", title, &self.file_message, None);
            return;
        }

        let idx = self.preview_page.min(self.sizes.len() - 1);
        let (pw, ph) = self.sizes[idx];
        let s = (stage.w.max(1) as f32 / pw.max(1.0)).min(stage.h.max(1) as f32 / ph.max(1.0));
        let dw = (pw * s + 0.5).max(1.0) as i32;
        let dh = (ph * s + 0.5).max(1.0) as i32;
        let page_r = Rect::new(stage.x + (stage.w - dw) / 2, stage.y + (stage.h - dh) / 2, dw, dh);
        ui.canvas.shadow(page_r, 0, 10, if t.is_light() { 45 } else { 78 });
        ui.canvas.fill(page_r, 0x00FF_FFFF);
        if let Some(prev) = self.preview.as_ref().filter(|p| p.page == idx) {
            let pixels = if self.color { &prev.color } else { &prev.mono };
            ui.canvas.picture(page_r, pixels, prev.w as i32, prev.h as i32);
        } else if self.reader.as_ref().is_some_and(|r| r.is_bad(idx)) {
            ui.canvas.centered(page_r, "No preview", Font::Small, 0x0066_6666);
        } else {
            ui.canvas.centered(page_r, "Drawing ...", Font::Small, 0x0066_6666);
        }

        let label = format!("{} of {}", idx + 1, self.sizes.len());
        let lw = Font::Small.width(&label).max(46);
        let total_w = 28 + 8 + lw + 8 + 28;
        let nx = nav.x + (nav.w - total_w) / 2;
        let ny = nav.y + (nav.h - 28) / 2;
        if self.sizes.len() > 1 {
            if ui.icon_button(Rect::new(nx, ny, 28, 28), "chevron-left", "Previous page", idx > 0, false) {
                self.preview_page = idx.saturating_sub(1);
                ui.wake_in(0);
            }
            ui.canvas.centered(Rect::new(nx + 36, ny, lw, 28), &label, Font::Small, t.muted);
            if ui.icon_button(Rect::new(nx + 44 + lw, ny, 28, 28), "chevron-right", "Next page", idx + 1 < self.sizes.len(), false) {
                self.preview_page = (idx + 1).min(self.sizes.len() - 1);
                ui.wake_in(0);
            }
        } else {
            ui.canvas.centered(nav, "1 page", Font::Small, t.muted);
        }
    }

    fn draw_settings(&mut self, ui: &mut Ui, area: Rect, working: bool) -> (bool, bool) {
        let t = ui.theme;
        let (outer_bg, card_bg) = grounds(t);
        ui.canvas.fill(area, outer_bg);

        let pad_x = if area.w < 340 { 10 } else { 16 };
        let inner_w = (area.w - 2 * pad_x).max(120);
        let card_x = area.x + pad_x;

        if matches!(ui.event, Event::Wheel(_)) && (ui.is_over(area) || area.w == ui.area.w) {
            if let Event::Wheel(steps) = ui.event {
                self.scroll = (self.scroll + steps * WHEEL).max(0);
            }
        }
        self.scroll += match ui.event {
            Event::Key(k) if k.code == key::PAGE_DOWN => area.h - WHEEL,
            Event::Key(k) if k.code == key::PAGE_UP => WHEEL - area.h,
            _ => 0,
        };
        self.scroll = self.scroll.max(0);

        let held_outside = match ui.event {
            Event::Down { x, y, .. } if !area.contains(x, y) => Some(ui.hold_event()),
            _ => None,
        };
        let clip = ui.canvas.clip();
        ui.canvas.set_clip(area.intersect(clip));

        let mut y = area.y + 12 - self.scroll;
        let mut find_enter = false;
        let card_pad = 12;

        // Card 1: Printer address and state row.
        ui.canvas.label(Rect::new(card_x + card_pad, y, inner_w - card_pad, 20), "Printer", Font::Small, t.muted);
        y += 24;
        let printer_card_h = ROW + 48;
        let printer_card = Rect::new(card_x, y, inner_w, printer_card_h);
        ui.canvas.round(printer_card, 12, card_bg);

        let row1_in = Rect::new(printer_card.x + card_pad, printer_card.y, (printer_card.w - 2 * card_pad).max(60), ROW);
        let btn_w = if row1_in.w < 240 { 68 } else { 84 };
        let field_r = Rect::new(row1_in.x, row1_in.y + 6, (row1_in.w - btn_w - 8).max(60), 32);
        let btn_r = Rect::new(field_r.right() + 8, row1_in.y + 6, btn_w, 32);
        if !working && ui.pressed(field_r).is_some() {
            self.focus = Focus::Printer;
        }
        if !working && self.focus == Focus::Printer {
            find_enter = ui.field(field_r, &mut self.printer_field);
        } else {
            ui.draw_field(field_r, &self.printer_field, false);
        }
        if self.printer_field.text.is_empty() {
            let hint = Rect::new(field_r.x + 8, field_r.y, (field_r.w - 16).max(0), field_r.h);
            ui.canvas.label(hint, "192.168.1.20 or ipp://...", Font::Ui, t.muted);
        }
        let find_clicked = ui.button(btn_r, if self.probing.is_some() { "..." } else { "Find out" }, !working && self.probing.is_none());

        // Hairline separator before printer row.
        let sep_y = printer_card.y + ROW;
        ui.canvas.fill(Rect::new(printer_card.x + card_pad, sep_y, (printer_card.w - 2 * card_pad).max(0), 1), t.line);
        let row2 = Rect::new(printer_card.x, sep_y, printer_card.w, 48);
        let r2_in = Rect::new(row2.x + card_pad, row2.y, (row2.w - 2 * card_pad).max(60), row2.h);
        if let (Some(info), Some(addr)) = (&self.printer, &self.address) {
            ui.row(row2, true);
            ui.canvas.symbol(Rect::new(r2_in.x, r2_in.y + 15, 18, 18), "print", t.accent, t.accent);
            let name = printer_display_name(info, addr);
            let (dot_color, state_label) = match info.printer_state {
                Some(3) => (t.green, "Ready"),
                Some(4) => (t.amber, "Busy"),
                Some(5) => (t.amber, "Stopped"),
                _ => (t.muted, "Connected"),
            };
            let reasons = format_reasons(&info.printer_state_reasons);
            let state_line = if reasons.is_empty() {
                String::from(state_label)
            } else {
                format!("{state_label}: {reasons}")
            };
            let tx = r2_in.x + 26;
            let tw = (r2_in.right() - tx).max(20);
            ui.canvas.label(Rect::new(tx, r2_in.y + 6, tw, 18), &name, Font::Strong, t.text);
            ui.canvas.circle(tx + 4, r2_in.y + 34, 4, dot_color);
            ui.canvas.label(Rect::new(tx + 14, r2_in.y + 24, (tw - 14).max(10), 18), &state_line, Font::Small, t.muted);
        } else {
            let icon = if self.printer_error { "warning" } else { "print" };
            let ic = if self.printer_error { t.amber } else { t.muted };
            ui.canvas.symbol(Rect::new(r2_in.x, r2_in.y + 15, 18, 18), icon, ic, ic);
            let text_color = if self.printer_error { t.amber } else { t.muted };
            ui.canvas.label(Rect::new(r2_in.x + 26, r2_in.y, (r2_in.w - 26).max(20), r2_in.h), &self.printer_status, Font::Small, text_color);
        }
        y += printer_card_h + 6;
        if self.printer_status.len() > 48 {
            for line in lines(&self.printer_status, inner_w - 2 * card_pad) {
                ui.canvas.label(Rect::new(card_x + card_pad, y, inner_w - 2 * card_pad, 16), line, Font::Small, if self.printer_error { t.amber } else { t.muted });
                y += 16;
            }
        }
        y += 12;

        // Card 2: Copies & Pages.
        ui.canvas.label(Rect::new(card_x + card_pad, y, inner_w - card_pad, 20), "Copies & Pages", Font::Small, t.muted);
        y += 24;
        let cp_card_h = ROW * 2;
        let cp_card = Rect::new(card_x, y, inner_w, cp_card_h);
        ui.canvas.round(cp_card, 12, card_bg);

        let max_copies = self.printer.as_ref().and_then(|pr| pr.copies_range).map_or(1, |(_, hi)| hi.min(MAX_COPIES));
        let cr = Rect::new(cp_card.x + card_pad, cp_card.y, (cp_card.w - 2 * card_pad).max(60), ROW);
        ui.canvas.label(cr, "Copies", Font::Ui, t.text);
        let sy = cr.y + (ROW - 30) / 2;
        let less = ui.button(Rect::new(cr.right() - 122, sy, 32, 30), "-", !working && self.copies > 1);
        let more = ui.button(Rect::new(cr.right() - 32, sy, 32, 30), "+", !working && self.copies < max_copies);
        ui.canvas.centered(Rect::new(cr.right() - 88, sy, 54, 30), &format!("{}", self.copies), Font::Ui, t.text);
        if (less || more) && !working {
            let delta = more as i32 - less as i32;
            self.copies = (self.copies as i32 + delta).clamp(1, max_copies as i32) as u32;
        }

        let sep2_y = cp_card.y + ROW;
        ui.canvas.fill(Rect::new(cp_card.x + card_pad, sep2_y, (cp_card.w - 2 * card_pad).max(0), 1), t.line);
        let pr = Rect::new(cp_card.x + card_pad, sep2_y, (cp_card.w - 2 * card_pad).max(60), ROW);
        ui.canvas.label(Rect::new(pr.x, pr.y, 70, pr.h), "Pages", Font::Ui, t.text);
        let pages_w = (pr.w - 80).clamp(80, 172);
        let pages_r = Rect::new(pr.right() - pages_w, pr.y + 6, pages_w, 32);
        if !working && ui.pressed(pages_r).is_some() {
            self.focus = Focus::Pages;
        }
        let pages_enter = if !working && self.focus == Focus::Pages {
            ui.field(pages_r, &mut self.pages_field)
        } else {
            ui.draw_field(pages_r, &self.pages_field, false);
            false
        };
        if pages_enter {
            self.focus = Focus::None;
        }
        y += cp_card_h + 16;

        // Card 3: Options.
        let has_color = self.printer.as_ref().is_some_and(printer_supports_color);
        let has_duplex = self.printer.as_ref().is_some_and(PrinterInfo::supports_duplex);
        let opt_rows = 1 + usize::from(has_color) + usize::from(has_duplex);
        ui.canvas.label(Rect::new(card_x + card_pad, y, inner_w - card_pad, 20), "Options", Font::Small, t.muted);
        y += 24;
        let opt_h = opt_rows as i32 * ROW;
        let opt_card = Rect::new(card_x, y, inner_w, opt_h);
        ui.canvas.round(opt_card, 12, card_bg);
        let mut oy = opt_card.y;
        let mut drawn_opt = false;

        let mut next_opt = |ui: &mut Ui, drawn: &mut bool| -> Rect {
            if *drawn {
                ui.canvas.fill(Rect::new(opt_card.x + card_pad, oy, (opt_card.w - 2 * card_pad).max(0), 1), t.line);
            }
            *drawn = true;
            let r = Rect::new(opt_card.x + card_pad, oy, (opt_card.w - 2 * card_pad).max(60), ROW);
            oy += ROW;
            r
        };

        if has_color {
            let r = next_opt(ui, &mut drawn_opt);
            ui.canvas.label(Rect::new(r.x, r.y, (r.w - 52).max(20), r.h), "Color", Font::Ui, t.text);
            let tog_r = Rect::new(r.right() - 44, r.y + (ROW - 24) / 2, 44, 24);
            if ui.toggle(tog_r, self.color) && !working {
                self.color ^= true;
            }
        }
        if has_duplex {
            let r = next_opt(ui, &mut drawn_opt);
            ui.canvas.label(Rect::new(r.x, r.y, (r.w - 52).max(20), r.h), "Both sides", Font::Ui, t.text);
            let tog_r = Rect::new(r.right() - 44, r.y + (ROW - 24) / 2, 44, 24);
            if ui.toggle(tog_r, self.duplex) && !working {
                self.duplex ^= true;
            }
        }
        let mr = next_opt(ui, &mut drawn_opt);
        ui.canvas.label(mr, "Paper", Font::Ui, t.text);
        let media_name = self.media_list.get(self.media_idx).map_or(DEFAULT_MEDIA, String::as_str);
        let media_label = ipp::media_label(media_name);
        let my = mr.y + (ROW - 30) / 2;
        let m_less = ui.button(Rect::new(mr.right() - 166, my, 32, 30), "-", !working && self.media_idx > 0);
        let m_more = ui.button(Rect::new(mr.right() - 32, my, 32, 30), "+", !working && self.media_idx + 1 < self.media_list.len());
        ui.canvas.centered(Rect::new(mr.right() - 130, my, 94, 30), media_label, Font::Ui, t.text);
        if (m_less || m_more) && !working {
            let delta = m_more as i32 - m_less as i32;
            self.media_idx = (self.media_idx as i32 + delta).clamp(0, self.media_list.len().saturating_sub(1) as i32) as usize;
        }
        y += opt_h + 12;

        if self.split_notice {
            for line in lines("Large document: sent in parts. Copies are set for each part.", inner_w - 2 * card_pad) {
                ui.canvas.label(Rect::new(card_x + card_pad, y, inner_w - 2 * card_pad, 16), line, Font::Small, t.muted);
                y += 16;
            }
        }

        let total_h = (y + self.scroll - area.y + 12).max(0);
        self.scroll = self.scroll.min((total_h - area.h).max(0));
        ui.scrollbar(area.inset(2), self.scroll as usize, area.h.max(1) as usize, total_h as usize);
        ui.canvas.set_clip(clip);
        if let Some(held) = held_outside {
            ui.event = held;
        }
        (find_enter, find_clicked)
    }

    fn handle_dialog(&mut self, ui: &mut Ui) {
        let Some(dialog) = self.dialog.take() else { return };
        match dialog {
            Dialog::Password { mut field, wrong } => {
                let title = if wrong { "Wrong password — try again" } else { "Password required" };
                match ui.ask_name(title, &mut field, "Open") {
                    Some(Some(pw)) => {
                        self.open_with_password(pw);
                        ui.wake_in(0);
                    }
                    Some(None) => self.file_message = "Password required".into(),
                    None => self.dialog = Some(Dialog::Password { field, wrong }),
                }
            }
            Dialog::BadPage { page } => {
                let text = format!("Page {} cannot be drawn. Print the others?", page + 1);
                match ui.ask("Page cannot be drawn", &text, &["Cancel", "Print others"], false) {
                    Some(1) => {
                        let mut flush = false;
                        if let Some(job) = &mut self.job {
                            job.next_idx += 1;
                            if job.next_idx >= job.pages.len() {
                                if job.raster.as_ref().is_some_and(|r| !r.is_empty()) {
                                    flush = true;
                                } else {
                                    self.message = "No pages could be printed".into();
                                    self.job = None;
                                }
                            }
                        }
                        if flush {
                            self.dispatch_raster(true);
                        }
                        ui.wake_in(0);
                    }
                    Some(_) => self.cancel_job(),
                    None => self.dialog = Some(Dialog::BadPage { page }),
                }
            }
        }
    }
}

impl App for PrintApp {
    fn frame(&mut self, ui: &mut Ui) {
        if !self.titled {
            ui.set_title(windows::PRINT.title);
            self.titled = true;
        }
        let busy = self.tick_background();
        let held = self.dialog.is_some().then(|| ui.hold_event());
        let working = self.job.is_some() || self.cancelling.is_some();

        if !working && ui.key().is_some_and(|k| k.code == key::TAB) {
            self.focus = match self.focus {
                Focus::Printer => Focus::Pages,
                _ => Focus::Printer,
            };
        }

        let t = ui.theme;
        let mut area = ui.area;
        let bar_bg = if t.is_light() { t.sidebar } else { t.window };

        // Header bar with title, file name and page count.
        let head = area.cut_top(48);
        ui.canvas.fill(head, bar_bg);
        ui.canvas.fill(Rect::new(head.x, head.bottom() - 1, head.w, 1), t.line);
        let head_in = Rect::new(head.x + 16, head.y, (head.w - 32).max(0), head.h);
        ui.canvas.label(head_in, "Print", Font::Title, t.text);
        let shown_file = if self.path.is_empty() { "No file" } else { file_name(&self.path) };
        let meta = format!("{shown_file}  \u{2022}  {}", self.file_message);
        let mw = Font::Small.width(&meta).min((head_in.w - 90).max(0));
        if mw > 24 {
            ui.canvas.label(Rect::new(head_in.right() - mw, head_in.y, mw, head_in.h), &meta, Font::Small, t.muted);
        }

        // Bottom action bar kept clear of rounded lower window corners.
        let foot = area.cut_bottom(56);
        ui.canvas.fill(foot, bar_bg);
        ui.canvas.fill(Rect::new(foot.x, foot.y, foot.w, 1), t.line);
        let foot_pad = if foot.w < 320 { 12 } else { 16 };
        let btn_w = if foot.w < 320 { 78 } else { 94 };
        let btn_y = foot.y + (foot.h - 34) / 2;
        let print_r = Rect::new(foot.right() - foot_pad - btn_w, btn_y, btn_w, 34);
        let cancel_r = Rect::new(print_r.x - 8 - btn_w, btn_y, btn_w, 34);

        let msg_w = (cancel_r.x - foot.x - foot_pad - 12).max(0);
        if !self.message.is_empty() && msg_w > 24 {
            ui.canvas.label(Rect::new(foot.x + foot_pad, foot.y, msg_w, foot.h), &self.message, Font::Small, t.text);
        }

        let can_print = !self.sizes.is_empty() && self.printer.is_some() && self.address.is_some() && !working;
        let cancel_clicked = ui.button(cancel_r, "Cancel", self.cancelling.is_none());
        let do_print = if can_print {
            ui.main_button(print_r, "Print", t.button)
        } else {
            let _ = ui.button(print_r, "Print", false);
            false
        };

        // Preview on the left when wide enough; settings cards on the right.
        let (find_enter, find_clicked) = if area.w >= 560 {
            let prev_w = (area.w * 42 / 100).clamp(220, 340);
            let prev_r = Rect::new(area.x, area.y, prev_w, area.h);
            let right_r = Rect::new(prev_r.right(), area.y, (area.w - prev_w).max(0), area.h);
            self.draw_preview(ui, prev_r);
            self.draw_settings(ui, right_r, working)
        } else {
            self.draw_settings(ui, area, working)
        };

        if !working && self.probing.is_none() && (self.printer.is_some() || self.address.is_some()) && self.printer_field.text.trim() != self.probed_text {
            self.address = None;
            self.printer = None;
            self.probed_text.clear();
            self.printer_status = "Press Find out to check the printer".into();
            self.printer_error = false;
        }

        if find_enter || find_clicked {
            self.find_out();
            ui.wake_in(40);
        }
        if do_print {
            self.start_print();
            ui.wake_in(40);
        }
        if cancel_clicked {
            if working {
                self.cancel_job();
                ui.wake_in(40);
            } else {
                ui.quit = true;
            }
        }

        if let Some(held) = held {
            ui.event = held;
            self.handle_dialog(ui);
        }

        if busy || self.job.is_some() || self.probing.is_some() || self.loading.is_some() || self.cancelling.is_some() || self.preview_drawing {
            ui.wake_in(80);
        }
    }

    fn close(&mut self, _ui: &mut Ui) -> bool {
        if let Some(job) = &self.job {
            job.cancel.store(true, Ordering::Release);
        }
        true
    }
}
