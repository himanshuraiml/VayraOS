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
use vayra_user::form::Page;
use vayra_user::gfx::{Font, Rect};
use vayra_user::http::{self, Extras, Form};
use vayra_user::pdf::{fit_scale_for, pixel_budget, DocBytes, Drawn, Failure, Reader, Update};
use vayra_user::sync::Mutex;
use vayra_user::thread::{self, JoinHandle};
use vayra_user::trees;
use vayra_user::ui::{self, key, App, Field, Ui};
use vayra_user::windows;
use vayra_user::*;

entry!(main);

const BLUE: u32 = 0x25_63EB;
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

struct PrintApp {
    path: String,
    loading: Option<JoinHandle<Result<Arc<Vec<u8>>, String>>>,
    data: Option<Arc<Vec<u8>>>,
    reader: Option<Reader>,
    sizes: Vec<(f32, f32)>,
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
    ui::run(windows::PRINT.name, (520, 560), None, &mut app)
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
                Update::PageFailed(page) => {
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
        busy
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

        let mut scroll = self.scroll;
        let area = ui.area;
        let (mut p, _) = Page::new(ui, area, &mut scroll, "Print", false);
        let t = p.theme();

        // File card.
        p.group(1);
        let shown_file = if self.path.is_empty() { "No file" } else { file_name(&self.path) };
        p.value(shown_file, &self.file_message);

        // Printer card.
        p.caption("Printer");
        p.group(2);
        let (row, _) = p.row();
        let btn_w = 88;
        let field_r = Rect::new(row.x, row.y + 6, (row.w - btn_w - 8).max(80), 32);
        let btn_r = Rect::new(field_r.right() + 8, row.y + 6, btn_w, 32);
        if !working && p.ui.pressed(field_r).is_some() {
            self.focus = Focus::Printer;
        }
        let find_enter = if !working && self.focus == Focus::Printer {
            p.ui.field(field_r, &mut self.printer_field)
        } else {
            p.ui.draw_field(field_r, &self.printer_field, false);
            false
        };
        if self.printer_field.text.is_empty() {
            let hint = Rect::new(field_r.x + 8, field_r.y, field_r.w - 16, field_r.h);
            p.ui.canvas.label(hint, "192.168.1.20 or ipp://...", Font::Ui, t.muted);
        }
        let find_clicked = p.ui.button(btn_r, if self.probing.is_some() { "..." } else { "Find out" }, !working && self.probing.is_none());
        let (status_row, _) = p.row();
        let status_color = if self.printer_error { t.amber } else { t.muted };
        p.ui.canvas.label(status_row, &self.printer_status, Font::Ui, status_color);
        if self.printer_status.len() > 54 {
            p.note(&self.printer_status);
        }

        // Options card.
        let has_color = self.printer.as_ref().is_some_and(printer_supports_color);
        let has_duplex = self.printer.as_ref().is_some_and(PrinterInfo::supports_duplex);
        let max_copies = self.printer.as_ref().and_then(|pr| pr.copies_range).map_or(1, |(_, hi)| hi.min(MAX_COPIES));
        let option_rows = 3 + usize::from(has_color) + usize::from(has_duplex);
        p.caption("Options");
        p.group(option_rows);

        let delta = p.stepper("Copies", &format!("{}", self.copies), !working && self.copies > 1, !working && self.copies < max_copies);
        if delta != 0 && !working {
            self.copies = (self.copies as i32 + delta).clamp(1, max_copies as i32) as u32;
        }

        let (pages_row, _) = p.row();
        p.ui.canvas.label(Rect::new(pages_row.x, pages_row.y, 90, pages_row.h), "Pages", Font::Ui, t.text);
        let pages_w = (pages_row.w - 100).min(172);
        let pages_r = Rect::new(pages_row.right() - pages_w, pages_row.y + 6, pages_w, 32);
        if !working && p.ui.pressed(pages_r).is_some() {
            self.focus = Focus::Pages;
        }
        let pages_enter = if !working && self.focus == Focus::Pages {
            p.ui.field(pages_r, &mut self.pages_field)
        } else {
            p.ui.draw_field(pages_r, &self.pages_field, false);
            false
        };
        if pages_enter {
            self.focus = Focus::None;
        }

        if has_color && p.toggle("Color", self.color) && !working {
            self.color ^= true;
        }
        if has_duplex && p.toggle("Both sides", self.duplex) && !working {
            self.duplex ^= true;
        }

        let media_name = self.media_list.get(self.media_idx).map_or(DEFAULT_MEDIA, String::as_str);
        let media_label = ipp::media_label(media_name);
        let m_delta = p.stepper("Paper", media_label, !working && self.media_idx > 0, !working && self.media_idx + 1 < self.media_list.len());
        if m_delta != 0 && !working {
            let next = (self.media_idx as i32 + m_delta).clamp(0, self.media_list.len().saturating_sub(1) as i32) as usize;
            self.media_idx = next;
        }

        // Action row.
        let btn_row = p.button_row();
        let can_print = !self.sizes.is_empty() && self.printer.is_some() && self.address.is_some() && !working;
        let action_r = Rect::new(btn_row.right() - 108, btn_row.y, 108, btn_row.h);
        let msg_r = Rect::new(btn_row.x + 14, btn_row.y, (btn_row.w - 134).max(40), btn_row.h);
        if !self.message.is_empty() {
            p.ui.canvas.label(msg_r, &self.message, Font::Ui, t.text);
        }
        let mut do_print = false;
        let mut do_cancel = false;
        if working {
            do_cancel = p.ui.button(action_r, "Cancel", self.cancelling.is_none());
        } else if can_print {
            do_print = p.ui.main_button(action_r, "Print", BLUE);
        } else {
            let _ = p.ui.button(action_r, "Print", false);
        }

        if self.message.len() > 42 {
            p.note(&self.message);
        }
        if self.split_notice {
            p.note("Large document: sent in parts. Copies are set for each part.");
        }
        p.end();
        self.scroll = scroll;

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
        if do_cancel {
            self.cancel_job();
            ui.wake_in(40);
        }

        if let Some(held) = held {
            ui.event = held;
            self.handle_dialog(ui);
        }

        if busy || self.job.is_some() || self.probing.is_some() || self.loading.is_some() || self.cancelling.is_some() {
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
