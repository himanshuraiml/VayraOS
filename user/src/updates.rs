//! Client protocol for `updated`, the online system update server.

use alloc::format;
use alloc::string::String;

use new_os_hal::update::MAX_NOTES_LEN;

use crate::*;

pub const DEFAULT_URL: &str = "https://github.com/himanshuraiml/VayraOS/releases";
pub const MANIFEST_NAME: &str = "vayraos-x86_64.manifest";
pub const IMAGE_NAME: &str = "vayraos-x86_64.image";

/// Upper bound on an encoded [`State`] shared by `updated`.
const MAX_STATE_BYTES: usize = 16 * 1024;
const PATIENCE_MS: u64 = 3_000;
const NONE: &str = "updates are not available on this device";

/// Labels of capabilities sent to `updated`. Unlabeled (0) is held only by `wm`.
pub mod role {
    /// May look, check, install, cancel, and change the two update switches. For Settings.
    pub const SETTINGS: u32 = 1;
}

/// First byte of requests sent to `updated`.
pub mod request {
    /// From label 0: reply carries a capability labeled `role::SETTINGS`.
    pub const GRANT: u8 = 1;
    /// From label 0; attached: endpoint receiving [`super::event`] messages.
    pub const SUBSCRIBE: u8 = 2;
    /// From label 0 or `SETTINGS`: `[auto_check, auto_download]` (`0` or `1`).
    pub const PREFS: u8 = 3;
    /// From label 0 or `SETTINGS`; attached: reply endpoint receiving `len` (`u32` LE) + shm.
    pub const STATUS: u8 = 4;
    /// From `SETTINGS`; attached: reply endpoint (empty on success, else error text).
    pub const CHECK: u8 = 5;
    /// From `SETTINGS`; attached: reply endpoint (empty on success, else error text).
    pub const INSTALL: u8 = 6;
    /// From `SETTINGS`; attached: reply endpoint (empty on success, else error text).
    pub const CANCEL: u8 = 7;
}

/// Events sent to the desktop subscriber.
pub mod event {
    /// Followed by UTF-8 notification text.
    pub const NOTICE: u8 = 1;
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    #[default]
    Idle,
    Checking,
    UpToDate,
    Available,
    Downloading(u8),
    Ready,
    Failed,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct State {
    pub has_key: bool,
    pub running_number: u64,
    pub running_version: String,
    pub trying: bool,
    pub given_up: bool,
    pub given_up_number: Option<u64>,
    pub auto_check: bool,
    pub auto_download: bool,
    pub checked_at: Option<u64>,
    pub checked_clock_bad: bool,
    pub phase: Phase,
    pub reason: String,
    pub next_version: String,
    pub next_number: u64,
    pub next_notes: String,
}

fn clean_line(text: &str) -> String {
    text.chars().filter(|c| *c != '\n' && *c != '\r').collect()
}

fn trim_utf8(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

impl State {
    pub fn encode(&self) -> String {
        let given_up_number = self.given_up_number.map_or_else(String::new, |n| format!("{n}"));
        let checked_at = self.checked_at.map_or_else(String::new, |n| format!("{n}"));
        let (phase, percent) = match self.phase {
            Phase::Idle => ("idle", 0),
            Phase::Checking => ("checking", 0),
            Phase::UpToDate => ("up_to_date", 0),
            Phase::Available => ("available", 0),
            Phase::Downloading(p) => ("downloading", p.min(100)),
            Phase::Ready => ("ready", 100),
            Phase::Failed => ("failed", 0),
        };
        let notes = trim_utf8(&self.next_notes, MAX_NOTES_LEN);
        format!(
            "has_key={}\nrunning_number={}\nrunning_version={}\ntrying={}\ngiven_up={}\ngiven_up_number={given_up_number}\nauto_check={}\nauto_download={}\nchecked_at={checked_at}\nchecked_clock_bad={}\nphase={phase}\npercent={percent}\nreason={}\nnext_version={}\nnext_number={}\nnotes={notes}",
            self.has_key as u8,
            self.running_number,
            clean_line(&self.running_version),
            self.trying as u8,
            self.given_up as u8,
            self.auto_check as u8,
            self.auto_download as u8,
            self.checked_clock_bad as u8,
            clean_line(&self.reason),
            clean_line(&self.next_version),
            self.next_number,
        )
    }

    pub fn decode(text: &str) -> Self {
        let (head, notes) = match text.split_once("\nnotes=") {
            Some((h, n)) => (h, trim_utf8(n, MAX_NOTES_LEN)),
            None => (text, ""),
        };
        let mut s = Self {
            auto_check: true,
            auto_download: true,
            next_notes: String::from(notes),
            ..Self::default()
        };
        let mut phase = "";
        let mut percent = 0u8;
        for (name, value) in head.lines().filter_map(|l| l.split_once('=')) {
            match name {
                "has_key" => s.has_key = value == "1",
                "running_number" => s.running_number = value.parse().unwrap_or(0),
                "running_version" => s.running_version = String::from(value),
                "trying" => s.trying = value == "1",
                "given_up" => s.given_up = value == "1",
                "given_up_number" => s.given_up_number = value.parse().ok(),
                "auto_check" => s.auto_check = value != "0",
                "auto_download" => s.auto_download = value != "0",
                "checked_at" => s.checked_at = value.parse().ok(),
                "checked_clock_bad" => s.checked_clock_bad = value == "1",
                "phase" => phase = value,
                "percent" => percent = value.parse::<u8>().unwrap_or(0).min(100),
                "reason" => s.reason = String::from(value),
                "next_version" => s.next_version = String::from(value),
                "next_number" => s.next_number = value.parse().unwrap_or(0),
                _ => {}
            }
        }
        s.phase = match phase {
            "checking" => Phase::Checking,
            "up_to_date" => Phase::UpToDate,
            "available" => Phase::Available,
            "downloading" => Phase::Downloading(percent),
            "ready" => Phase::Ready,
            "failed" => Phase::Failed,
            _ => Phase::Idle,
        };
        s
    }
}

/// Asks `updated` for a restricted `SETTINGS` capability (only `wm` may call this).
pub fn grant_settings(server: Cap) -> Option<Cap> {
    env::request_within(server, &[request::GRANT], &mut [0; 1], PATIENCE_MS).ok()?.cap
}

/// Tells `updated` where to send desktop notifications (only `wm` may call this).
pub fn subscribe(server: Cap, events: Cap) {
    let _ = server.try_send_with(&[request::SUBSCRIBE], events);
}

/// Sends the two update switches to `server`.
pub fn set_prefs_on(server: Cap, auto_check: bool, auto_download: bool) -> Result<(), String> {
    let msg = [request::PREFS, auto_check as u8, auto_download as u8];
    let mut buf = [0u8; 256];
    let r = env::request_within(server, &msg, &mut buf, PATIENCE_MS).map_err(|_| String::from(NONE))?;
    if let Some(cap) = r.cap {
        let _ = cap.close();
    }
    if r.len == 0 {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&buf[..r.len]).into_owned())
    }
}

pub fn set_prefs(auto_check: bool, auto_download: bool) -> Result<(), String> {
    set_prefs_on(env::updates().ok_or(NONE)?, auto_check, auto_download)
}

pub fn status() -> Result<State, String> {
    let server = env::updates().ok_or(NONE)?;
    let mut buf = [0u8; 8];
    let r = env::request_within(server, &[request::STATUS], &mut buf, PATIENCE_MS)
        .map_err(|_| String::from(NONE))?;
    let Some(cap) = r.cap else {
        return Err(NONE.into());
    };
    let len = buf.get(..4).and_then(|b| b.try_into().ok()).map_or(0, u32::from_le_bytes) as usize;
    let decoded = if r.len == 4 && len <= MAX_STATE_BYTES {
        read_shared(cap, len).map(|bytes| State::decode(&String::from_utf8_lossy(&bytes)))
    } else {
        None
    };
    let _ = cap.close();
    decoded.ok_or_else(|| String::from(NONE))
}

fn command(op: u8) -> Result<(), String> {
    let server = env::updates().ok_or(NONE)?;
    let mut buf = [0u8; 512];
    let r = env::request_within(server, &[op], &mut buf, PATIENCE_MS)
        .map_err(|_| String::from(NONE))?;
    if let Some(cap) = r.cap {
        let _ = cap.close();
    }
    if r.len == 0 {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&buf[..r.len]).into_owned())
    }
}

pub fn check() -> Result<(), String> {
    command(request::CHECK)
}

pub fn install() -> Result<(), String> {
    command(request::INSTALL)
}

pub fn cancel() -> Result<(), String> {
    command(request::CANCEL)
}
