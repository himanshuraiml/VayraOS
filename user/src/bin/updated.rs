//! Online system update server. It has only outgoing network access and `sysd`'s ADMIN
//! label: no files, no windows, no disks, and no power control.
//! Even if compromised by downloaded bytes, it can only stage a validly signed newer image.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

use new_os_hal::update::{self, Manifest, MAX_MANIFEST_LEN};
use vayra_user::http::{self, Download, Extras, Url};
use vayra_user::sync::Mutex;
use vayra_user::system::{self as sys, verify_manifest, Session, MAX_PART, RUNNING_VERSION};
use vayra_user::thread::{self, JoinHandle};
use vayra_user::updates::{self, event, request, role, Phase, State};
use vayra_user::*;

entry!(main);

/// Base release URL built into the system; overridden only at build time (e.g. for tests).
const UPDATE_URL: &str = match option_env!("VAYRA_UPDATE_URL") {
    Some(u) => u,
    None => updates::DEFAULT_URL,
};

const FIRST_CHECK_MS: u64 = 5 * 60_000;
const DAILY_CHECK_MS: u64 = 24 * 60 * 60_000;
const RETRY_CHECK_MS: u64 = 5 * 60_000;
const MAX_RETRY_CHECK_MS: u64 = 60 * 60_000;
const TRYING_RETRY_MS: u64 = 60_000;
const LOOP_SLICE_MS: u64 = 60_000;

/// Total time caps per attempt (in addition to the 30 s idle timeout in `http.rs`/`tls.rs`).
const MANIFEST_TIMEOUT_MS: u64 = 60_000;
const IMAGE_TIMEOUT_MS: u64 = 30 * 60_000;

/// Pauses before retry attempts 2 and 3 after a broken connection.
const RETRY_PAUSES_MS: [u64; 2] = [2_000, 5_000];
/// Minimum believable UTC timestamp (2025-01-01 00:00:00 UTC).
const MIN_VALID_UNIX: u64 = 1_735_689_600;
const MAX_ERR_BYTES: usize = 512;

enum Job {
    /// Automatic check (respects `auto_check`, `auto_download`, and skips `given_up`).
    Auto,
    /// User pressed "Check now".
    Check,
    /// User pressed "Download and install".
    Install,
}

enum FetchErr {
    Transient(String),
    Permanent(String),
}

impl FetchErr {
    fn message(&self) -> &str {
        match self {
            Self::Transient(m) | Self::Permanent(m) => m,
        }
    }
}

struct Shared {
    state: State,
    raw_manifest: Option<Vec<u8>>,
    manifest: Option<Manifest>,
    subscriber: Option<Cap>,
    busy: bool,
    notified_available: Option<u64>,
    notified_ready: Option<u64>,
    last_logged: String,
    failed_checks: u32,
    next_check_at: Option<u64>,
}

struct Context {
    base: Option<Url>,
    base_text: String,
    inner: Mutex<Shared>,
    cancel: AtomicBool,
}

fn main(_: u64) -> u32 {
    match run() {
        Ok(never) => never,
        Err(e) => {
            eprintln!("updated: {e:?}");
            1
        }
    }
}

fn parse_base_url() -> (Option<Url>, String) {
    let trimmed = UPDATE_URL.trim_end_matches('/');
    if trimmed.contains(['?', '#']) {
        return (None, String::from(trimmed));
    }
    (Url::parse(trimmed), String::from(trimmed))
}

fn run() -> Result<u32, SysError> {
    let ready = env::ready().ok_or(SysError::Denied)?;
    let inbox = env::inbox().ok_or(SysError::Denied)?;
    let (base, base_text) = parse_base_url();
    let initial = State {
        has_key: sys::has_update_key(),
        running_number: sys::number(),
        running_version: String::from(RUNNING_VERSION),
        auto_check: true,
        auto_download: true,
        ..State::default()
    };
    let ctx = Arc::new(Context {
        base,
        base_text,
        inner: Mutex::new(Shared {
            state: initial,
            raw_manifest: None,
            manifest: None,
            subscriber: None,
            busy: false,
            notified_available: None,
            notified_ready: None,
            last_logged: String::new(),
            failed_checks: 0,
            next_check_at: Some(time_ms().saturating_add(FIRST_CHECK_MS)),
        }),
        cancel: AtomicBool::new(false),
    });
    let mut worker: Option<JoinHandle<()>> = None;
    ready.send(&[])?;

    let mut buf = [0u8; 64];
    loop {
        if worker.as_ref().is_some_and(JoinHandle::is_finished) {
            worker.take();
        }
        let wait_ms = next_wait_ms(&ctx);
        match inbox.receive_within(&mut buf, wait_ms) {
            Ok(r) => {
                let kept = handle_message(&ctx, &mut worker, inbox, &buf[..r.len], &r);
                if let (false, Some(cap)) = (kept, r.cap) {
                    let _ = cap.close();
                }
            }
            Err(SysError::TimedOut) => maybe_auto_check(&ctx, &mut worker),
            Err(e) => return Err(e),
        }
    }
}

fn next_wait_ms(ctx: &Context) -> u64 {
    let s = ctx.inner.lock();
    let Some(at) = s.next_check_at.filter(|_| s.state.auto_check && !s.busy) else {
        return LOOP_SLICE_MS;
    };
    let now = time_ms();
    if at <= now {
        1
    } else {
        at.saturating_sub(now).min(LOOP_SLICE_MS)
    }
}

fn maybe_auto_check(ctx: &Arc<Context>, worker: &mut Option<JoinHandle<()>>) {
    let should = {
        let mut s = ctx.inner.lock();
        let due = s.state.auto_check && !s.busy && s.next_check_at.is_some_and(|at| time_ms() >= at);
        if due {
            // Set before the start, so that one that fails is not tried again at once.
            s.next_check_at = Some(time_ms().saturating_add(RETRY_CHECK_MS));
        }
        due && s.state.has_key
    };
    if should {
        let _ = start_job(ctx, worker, Job::Auto);
    }
}

/// Returns `true` when `r.cap` was kept and must not be closed by the caller.
fn handle_message(
    ctx: &Arc<Context>,
    worker: &mut Option<JoinHandle<()>>,
    inbox: Cap,
    msg: &[u8],
    r: &Received,
) -> bool {
    let Some((&op, data)) = msg.split_first() else { return false };
    let is_desktop = r.label == 0;
    let is_settings = r.label == role::SETTINGS;
    match (op, r.cap) {
        (request::GRANT, Some(to)) if is_desktop => {
            if let Ok(cap) = inbox.label(role::SETTINGS) {
                let _ = to.try_send_with(&[], cap);
                let _ = cap.close();
            }
        }
        (request::SUBSCRIBE, Some(events)) if is_desktop => {
            services::keep(msg, Some(events));
            let old = ctx.inner.lock().subscriber.replace(events);
            if let Some(old) = old {
                if old != events {
                    let _ = old.close();
                }
            }
            return true;
        }
        (request::PREFS, to) if is_desktop || is_settings => {
            let reply = match data {
                &[c, d] if c <= 1 && d <= 1 => {
                    let (auto_check, auto_download) = (c == 1, d == 1);
                    services::keep(&[request::PREFS, c, d], None);
                    let mut s = ctx.inner.lock();
                    let was_check = s.state.auto_check;
                    s.state.auto_check = auto_check;
                    s.state.auto_download = auto_download;
                    if auto_check && !was_check {
                        s.next_check_at = Some(time_ms().saturating_add(FIRST_CHECK_MS));
                    } else if !auto_check {
                        s.next_check_at = None;
                    }
                    ""
                }
                _ => "invalid update settings",
            };
            if let Some(to) = to {
                let _ = to.try_send(reply.as_bytes());
            }
        }
        (request::STATUS, Some(to)) if is_desktop || is_settings => {
            send_status(ctx, to);
        }
        (request::CHECK, to) if is_settings => {
            let reply = start_job(ctx, worker, Job::Check).err().unwrap_or("");
            if let Some(to) = to {
                let _ = to.try_send(&reply.as_bytes()[..reply.len().min(MAX_ERR_BYTES)]);
            }
        }
        (request::INSTALL, to) if is_settings => {
            let reply = start_job(ctx, worker, Job::Install).err().unwrap_or("");
            if let Some(to) = to {
                let _ = to.try_send(&reply.as_bytes()[..reply.len().min(MAX_ERR_BYTES)]);
            }
        }
        (request::CANCEL, to) if is_settings => {
            ctx.cancel.store(true, Ordering::Release);
            if let Some(to) = to {
                let _ = to.try_send(&[]);
            }
        }
        _ => {}
    }
    false
}

fn send_status(ctx: &Context, to: Cap) {
    let busy = ctx.inner.lock().busy;
    if !busy {
        if let Ok(st) = sys::status() {
            sync_sys_status(ctx, &st);
        }
    }
    let encoded = ctx.inner.lock().state.encode();
    let bytes = encoded.as_bytes();
    if let Ok(shm) = share(bytes) {
        let len = (bytes.len() as u32).to_le_bytes();
        let _ = to.try_send_with(&len, shm);
        let _ = shm.close();
    }
}

fn sync_sys_status(ctx: &Context, st: &sys::Status) {
    let mut s = ctx.inner.lock();
    let running = st.running.unwrap_or(0).max(sys::number());
    s.state.running_number = running;
    s.state.running_version = st
        .version
        .clone()
        .unwrap_or_else(|| String::from(RUNNING_VERSION));
    s.state.trying = st.trying;
    s.state.given_up = st.given_up;
    s.state.given_up_number = st.given_up_number;
    if st.state == sys::State::Ready {
        s.state.phase = Phase::Ready;
        s.state.reason.clear();
    }
}

fn start_job(
    ctx: &Arc<Context>,
    worker: &mut Option<JoinHandle<()>>,
    job: Job,
) -> Result<(), &'static str> {
    if !sys::has_update_key() {
        return Err("no update key is built into this system");
    }
    if ctx.base.is_none() {
        return Err("update address is invalid");
    }
    if worker.as_ref().is_some_and(JoinHandle::is_finished) {
        worker.take();
    }
    {
        let mut s = ctx.inner.lock();
        if s.busy {
            return Err("an update check or download is already running");
        }
        s.busy = true;
        s.state.reason.clear();
        if matches!(job, Job::Install) {
            s.state.phase = Phase::Downloading(0);
        } else {
            s.state.phase = Phase::Checking;
        }
    }
    ctx.cancel.store(false, Ordering::Release);
    let cloned = Arc::clone(ctx);
    match thread::spawn(move || run_job(&cloned, job)) {
        Ok(handle) => {
            *worker = Some(handle);
            Ok(())
        }
        Err(_) => {
            let mut s = ctx.inner.lock();
            s.busy = false;
            s.state.phase = Phase::Failed;
            s.state.reason = String::from("not enough memory to check for updates");
            Err("not enough memory to check for updates")
        }
    }
}

fn run_job(ctx: &Context, job: Job) {
    let result = match job {
        Job::Auto => do_check_and_maybe_install(ctx, true),
        Job::Check => do_check_and_maybe_install(ctx, false),
        Job::Install => do_install(ctx),
    };
    let mut s = ctx.inner.lock();
    s.busy = false;
    match result {
        Ok(()) => {
            s.failed_checks = 0;
            s.last_logged.clear();
            if s.state.auto_check {
                s.next_check_at = Some(time_ms().saturating_add(DAILY_CHECK_MS));
            }
        }
        Err(why) if why == "cancelled" => {
            s.state.reason.clear();
            s.state.phase = if s.raw_manifest.is_some() {
                Phase::Available
            } else {
                Phase::Idle
            };
            // What the user stopped does not start again by itself soon after.
            if s.state.auto_check {
                s.next_check_at = Some(time_ms().saturating_add(DAILY_CHECK_MS));
            }
        }
        Err(why) if why == "trying" => {
            s.state.reason.clear();
            s.state.phase = Phase::Idle;
            if s.state.auto_check {
                s.next_check_at = Some(time_ms().saturating_add(TRYING_RETRY_MS));
            }
        }
        Err(why) => {
            s.state.phase = Phase::Failed;
            s.state.reason = why.clone();
            if s.last_logged != why {
                eprintln!("updated: {why}");
                s.last_logged = why;
            }
            if s.state.auto_check {
                let shift = s.failed_checks.min(4);
                s.failed_checks = s.failed_checks.saturating_add(1);
                let delay = RETRY_CHECK_MS.saturating_mul(1u64 << shift).min(MAX_RETRY_CHECK_MS);
                s.next_check_at = Some(time_ms().saturating_add(delay));
            }
        }
    }
}

fn do_check_and_maybe_install(ctx: &Context, is_auto: bool) -> Result<(), String> {
    let st = sys::status()?;
    sync_sys_status(ctx, &st);
    if st.trying {
        if is_auto {
            return Err(String::from("trying"));
        }
        return Err(String::from(
            "This system version is still being checked. Try again in a minute.",
        ));
    }
    if st.state == sys::State::Ready {
        ctx.inner.lock().state.phase = Phase::Ready;
        return Ok(());
    }
    let running = st.running.unwrap_or(0).max(sys::number());
    let (raw, manifest) = fetch_and_verify_manifest(ctx)?;
    record_checked_time(ctx);

    if manifest.number <= running {
        let mut s = ctx.inner.lock();
        s.raw_manifest = None;
        s.manifest = None;
        s.state.next_version.clear();
        s.state.next_number = 0;
        s.state.next_notes.clear();
        s.state.phase = Phase::UpToDate;
        return Ok(());
    }

    let (auto_download, notify_msg) = {
        let mut s = ctx.inner.lock();
        let notice = if s.notified_available != Some(manifest.number) {
            s.notified_available = Some(manifest.number);
            Some(format!("Update available: VayraOS {}", manifest.version))
        } else {
            None
        };
        s.state.next_version = manifest.version.clone();
        s.state.next_number = manifest.number;
        s.state.next_notes = manifest.notes.clone();
        s.state.phase = Phase::Available;
        s.raw_manifest = Some(raw.clone());
        s.manifest = Some(manifest.clone());
        (s.state.auto_download, notice)
    };
    if let Some(msg) = notify_msg {
        notify(ctx, &msg);
    }

    // Never re-install a given-up release automatically; only a higher one or by user click.
    let skipped_given_up = st.given_up_number.is_some_and(|g| manifest.number <= g);
    if auto_download && !skipped_given_up {
        ctx.inner.lock().state.phase = Phase::Downloading(0);
        download_and_stage(ctx, &raw, &manifest)?;
    }
    Ok(())
}

fn do_install(ctx: &Context) -> Result<(), String> {
    let st = sys::status()?;
    sync_sys_status(ctx, &st);
    if st.trying {
        return Err(String::from(
            "This system version is still being checked. Try again in a minute.",
        ));
    }
    if st.state == sys::State::Ready {
        ctx.inner.lock().state.phase = Phase::Ready;
        return Ok(());
    }
    let running = st.running.unwrap_or(0).max(sys::number());
    let cached = {
        let s = ctx.inner.lock();
        s.raw_manifest.clone().zip(s.manifest.clone())
    };
    let (raw, manifest) = match cached {
        Some((raw, m)) if m.number > running => (raw, m),
        _ => {
            ctx.inner.lock().state.phase = Phase::Checking;
            let (raw, m) = fetch_and_verify_manifest(ctx)?;
            record_checked_time(ctx);
            if m.number <= running {
                let mut s = ctx.inner.lock();
                s.raw_manifest = None;
                s.manifest = None;
                s.state.next_version.clear();
                s.state.next_number = 0;
                s.state.next_notes.clear();
                s.state.phase = Phase::UpToDate;
                return Ok(());
            }
            let mut s = ctx.inner.lock();
            s.state.next_version = m.version.clone();
            s.state.next_number = m.number;
            s.state.next_notes = m.notes.clone();
            s.raw_manifest = Some(raw.clone());
            s.manifest = Some(m.clone());
            (raw, m)
        }
    };
    ctx.inner.lock().state.phase = Phase::Downloading(0);
    download_and_stage(ctx, &raw, &manifest)
}

fn record_checked_time(ctx: &Context) {
    let now = unix_time();
    let mut s = ctx.inner.lock();
    if now >= MIN_VALID_UNIX {
        s.state.checked_at = Some(now);
        s.state.checked_clock_bad = false;
    } else {
        s.state.checked_at = None;
        s.state.checked_clock_bad = true;
    }
}

fn notify(ctx: &Context, text: &str) {
    let sub = ctx.inner.lock().subscriber;
    if let Some(to) = sub {
        let mut msg = Vec::with_capacity(1 + text.len().min(200));
        msg.push(event::NOTICE);
        let end = trim_end(text, 200);
        msg.extend_from_slice(&text.as_bytes()[..end]);
        let _ = to.try_send(&msg);
    }
}

fn trim_end(text: &str, max: usize) -> usize {
    if text.len() <= max {
        return text.len();
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    end
}

fn check_cancel(ctx: &Context) -> Result<(), FetchErr> {
    if ctx.cancel.load(Ordering::Acquire) {
        Err(FetchErr::Permanent(String::from("cancelled")))
    } else {
        Ok(())
    }
}

fn sleep_cancelable(ctx: &Context, ms: u64) -> Result<(), FetchErr> {
    let end = time_ms().saturating_add(ms);
    loop {
        check_cancel(ctx)?;
        let now = time_ms();
        if now >= end {
            return Ok(());
        }
        sleep_ms((end - now).min(100));
    }
}

fn with_retries<T>(ctx: &Context, mut f: impl FnMut() -> Result<T, FetchErr>) -> Result<T, String> {
    let mut attempt = 0usize;
    loop {
        match f() {
            Ok(val) => return Ok(val),
            Err(FetchErr::Transient(msg)) if attempt < RETRY_PAUSES_MS.len() => {
                let pause = RETRY_PAUSES_MS[attempt];
                attempt += 1;
                if let Err(cancel) = sleep_cancelable(ctx, pause) {
                    return Err(String::from(cancel.message()));
                }
                let _ = msg;
            }
            Err(err) => return Err(String::from(err.message())),
        }
    }
}

fn fetch_and_verify_manifest(ctx: &Context) -> Result<(Vec<u8>, Manifest), String> {
    let base = ctx.base.as_ref().ok_or("update address is invalid")?;
    let url_text = format!("{}/latest/download/{}", ctx.base_text, updates::MANIFEST_NAME);
    let url = Url::parse(&url_text).ok_or("update address is invalid")?;
    let raw = with_retries(ctx, || fetch_manifest_once(ctx, base, &url))?;
    // Verify signature using the same shared function as `sysd` before trusting any field.
    let manifest = verify_manifest(&raw).map_err(String::from)?;
    if !update::is_safe_version(&manifest.version) {
        return Err(String::from("update version text is invalid"));
    }
    if manifest.arch != update::ARCH_X86_64 {
        return Err(String::from("update is for another processor"));
    }
    Ok((raw, manifest))
}

fn fetch_manifest_once(ctx: &Context, base: &Url, start: &Url) -> Result<Vec<u8>, FetchErr> {
    let deadline = time_ms().saturating_add(MANIFEST_TIMEOUT_MS);
    let mut dl = open_download(ctx, base, start)?;
    if let Some(len) = dl.length {
        if len == 0 || len > MAX_MANIFEST_LEN as u64 {
            return Err(FetchErr::Permanent(String::from(
                "update description size is invalid",
            )));
        }
    }
    let mut raw = Vec::new();
    while let Some(part) = dl.next().map_err(|e| classify_error(ctx, &e))? {
        check_cancel(ctx)?;
        if time_ms() >= deadline {
            return Err(FetchErr::Transient(String::from(
                "The update server took too long to respond.",
            )));
        }
        let next_len = raw.len().checked_add(part.len()).unwrap_or(usize::MAX);
        if next_len > MAX_MANIFEST_LEN {
            return Err(FetchErr::Permanent(String::from(
                "update description is too large",
            )));
        }
        raw.extend_from_slice(&part);
    }
    if raw.is_empty() {
        return Err(FetchErr::Permanent(String::from("update description is empty")));
    }
    Ok(raw)
}

fn download_and_stage(ctx: &Context, raw: &[u8], manifest: &Manifest) -> Result<(), String> {
    let base = ctx.base.as_ref().ok_or("update address is invalid")?;
    let url_text = format!(
        "{}/download/v{}/{}",
        ctx.base_text, manifest.version, updates::IMAGE_NAME
    );
    let url = Url::parse(&url_text).ok_or("update address is invalid")?;
    with_retries(ctx, || download_stage_once(ctx, base, &url, raw, manifest))?;
    let notice = {
        let mut s = ctx.inner.lock();
        s.state.phase = Phase::Ready;
        if s.notified_ready != Some(manifest.number) {
            s.notified_ready = Some(manifest.number);
            Some(format!(
                "VayraOS {} is ready. Restart to update.",
                manifest.version
            ))
        } else {
            None
        }
    };
    if let Some(msg) = notice {
        notify(ctx, &msg);
    }
    Ok(())
}

fn download_stage_once(
    ctx: &Context,
    base: &Url,
    start: &Url,
    raw: &[u8],
    manifest: &Manifest,
) -> Result<(), FetchErr> {
    let deadline = time_ms().saturating_add(IMAGE_TIMEOUT_MS);
    ctx.inner.lock().state.phase = Phase::Downloading(0);
    let mut dl = open_download(ctx, base, start)?;
    if let Some(len) = dl.length {
        if len != manifest.image_len {
            return Err(FetchErr::Permanent(String::from(
                "The update image size did not match the description.",
            )));
        }
    }
    check_cancel(ctx)?;
    let mut session = Session::open().map_err(FetchErr::Permanent)?;
    session.begin(raw).map_err(FetchErr::Permanent)?;

    let mut chunk = Vec::with_capacity(MAX_PART);
    let mut sent = 0u64;
    let total = manifest.image_len;
    loop {
        if let Err(e) = check_cancel(ctx) {
            let _ = session.cancel();
            return Err(e);
        }
        if time_ms() >= deadline {
            let _ = session.cancel();
            return Err(FetchErr::Transient(String::from(
                "The update download took too long.",
            )));
        }
        let part = match dl.next() {
            Ok(Some(p)) => p,
            Ok(None) => break,
            Err(e) => {
                let _ = session.cancel();
                return Err(classify_error(ctx, &e));
            }
        };
        let buffered = sent
            .checked_add(chunk.len() as u64)
            .and_then(|n| n.checked_add(part.len() as u64));
        if buffered.is_none_or(|n| n > total) {
            let _ = session.cancel();
            return Err(FetchErr::Permanent(String::from(
                "The update image is larger than expected.",
            )));
        }
        let mut rest = part.as_slice();
        while !rest.is_empty() {
            let take = (MAX_PART - chunk.len()).min(rest.len());
            chunk.extend_from_slice(&rest[..take]);
            rest = &rest[take..];
            if chunk.len() == MAX_PART {
                session.part(sent, &chunk).map_err(FetchErr::Permanent)?;
                sent = sent.saturating_add(chunk.len() as u64);
                chunk.clear();
                let pct = (sent.saturating_mul(100) / total.max(1)).min(100) as u8;
                ctx.inner.lock().state.phase = Phase::Downloading(pct);
            }
        }
    }
    if !chunk.is_empty() {
        session.part(sent, &chunk).map_err(FetchErr::Permanent)?;
        sent = sent.saturating_add(chunk.len() as u64);
        chunk.clear();
    }
    if sent != total {
        let _ = session.cancel();
        return Err(FetchErr::Transient(String::from(
            "The connection ended before the update finished downloading.",
        )));
    }
    session.finish().map_err(FetchErr::Permanent)?;
    Ok(())
}

fn open_download(ctx: &Context, base: &Url, start: &Url) -> Result<Download, FetchErr> {
    let mut url = start.clone();
    for _ in 0..=http::MAX_REDIRECTS {
        check_cancel(ctx)?;
        if !url.secure && base.secure {
            return Err(FetchErr::Permanent(String::from(
                "Refused an insecure update address.",
            )));
        }
        if url.secure && unix_time() < MIN_VALID_UNIX {
            ctx.inner.lock().state.checked_clock_bad = true;
            return Err(FetchErr::Permanent(String::from(
                "The computer's clock seems wrong. Will try again later.",
            )));
        }
        // No cookies or identifying headers are sent (`Extras::default()`, `compressed = false`).
        let answer = http::ask(&url, None, false, &Extras::default())
            .map_err(|e| classify_error(ctx, &e))?;
        match (answer.head.status, answer.moved()) {
            (_, Some(to)) => {
                let next = http::follow(&url, to)
                    .map_err(|e| FetchErr::Permanent(String::from(e)))?;
                if !update::redirect_allowed(base, &next) {
                    return Err(FetchErr::Permanent(String::from(
                        "The update redirect leads to another server.",
                    )));
                }
                url = next;
            }
            (200, _) => return Ok(answer),
            (404, _) => {
                return Err(FetchErr::Permanent(String::from(
                    "The update file was not found (404).",
                )));
            }
            (500 | 502 | 503 | 504, _) => {
                return Err(FetchErr::Transient(format!(
                    "The update server answered {}.",
                    answer.head.status
                )));
            }
            (status, _) => {
                return Err(FetchErr::Permanent(format!(
                    "The update server answered {status}."
                )));
            }
        }
    }
    Err(FetchErr::Permanent(String::from(http::TOO_MANY)))
}

fn classify_error(ctx: &Context, err: &str) -> FetchErr {
    if err.contains("is the clock right?") || err.contains("has expired") {
        ctx.inner.lock().state.checked_clock_bad = true;
        return FetchErr::Permanent(String::from(
            "The computer's clock seems wrong, so the update server could not be verified. Will try again later.",
        ));
    }
    if err.contains("not connected to a network") {
        return FetchErr::Permanent(String::from(
            "Not connected to a network. Will try again later.",
        ));
    }
    if err.contains("no computer with this name") {
        return FetchErr::Permanent(String::from(
            "Could not find the update server. Will try again later.",
        ));
    }
    if err.contains("no permission to use the network") {
        return FetchErr::Permanent(String::from(
            "No network is available. Will try again later.",
        ));
    }
    if err.contains("connection was lost")
        || err.contains("ended too early")
        || err.contains("cut off")
        || err.contains("refused the connection")
    {
        return FetchErr::Transient(String::from(err));
    }
    FetchErr::Permanent(String::from(err))
}
