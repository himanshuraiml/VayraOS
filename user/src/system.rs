//! Client protocol for `sysd`, the system update server.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use new_os_hal::update::{self, Manifest, MAX_MANIFEST_LEN};
use ring::signature::{UnparsedPublicKey, ED25519};

use crate::*;

/// Hex-encoded Ed25519 public key supplied at build time; unset refuses all updates.
const UPDATE_KEY: Option<&str> = option_env!("VAYRA_UPDATE_KEY");
/// Version text of the running system, kept out of `Copy` to stay compatible with older drives.
pub const RUNNING_VERSION: &str = match option_env!("VAYRA_VERSION") {
    Some(v) => v,
    None => env!("CARGO_PKG_VERSION"),
};

/// Whether a valid Ed25519 update public key is built into this system.
pub fn has_update_key() -> bool {
    UPDATE_KEY.is_some_and(|hex| update::parse_hex_key(hex).is_some())
}

/// Decodes a signed manifest and verifies its Ed25519 signature against the built-in key.
/// Shared by `sysd` and `updated` so both enforce the exact same check.
pub fn verify_manifest(raw: &[u8]) -> Result<Manifest, &'static str> {
    let decoded = update::decode(raw).map_err(|e| e.as_str())?;
    let Some(hex) = UPDATE_KEY else {
        return Err("no update key is built into this system");
    };
    let key = update::parse_hex_key(hex).ok_or("update key is invalid")?;
    let msg = update::signed_message(decoded.body).ok_or("manifest is too large")?;
    UnparsedPublicKey::new(&ED25519, &key)
        .verify(&msg, &decoded.signature)
        .map_err(|_| "invalid update signature")?;
    Ok(decoded.manifest)
}

/// The number of this system, in the form in which `scripts/release.py` looks for it: a signed
/// description must not name another one.
pub const NUMBER_MARK: &str = concat!("VAYRA-NUMBER:", env!("VAYRA_NUMBER"), ":");

/// The number that is built into this system. What the drive says about it could be older: the
/// first installers always wrote 1.
pub fn number() -> u64 {
    core::hint::black_box(NUMBER_MARK).split(':').nth(1).and_then(|n| n.parse().ok()).unwrap_or(u64::MAX)
}

/// Labels of capabilities sent to `sysd`. Unlabeled capabilities are ignored.
pub mod role {
    /// May query status and install updates. Given only to the serial shell.
    pub const ADMIN: u32 = 1;
    /// May tell `sysd` that the desktop stayed healthy. Held only by `init`.
    pub const INIT: u32 = 2;
}

/// First byte of requests sent to `sysd`.
pub mod request {
    /// From `INIT`: marks the running copy as working.
    pub const DESKTOP_OK: u8 = 1;
    /// From `ADMIN`; attached: reply endpoint receiving encoded [`super::Status`].
    pub const STATUS: u8 = 2;
    /// From `ADMIN`; attached: reply endpoint used for the whole update session.
    pub const OPEN: u8 = 3;
    /// From `ADMIN`; `manifest_len` (`u32` LE), attached: read-only shared memory.
    pub const BEGIN: u8 = 4;
    /// From `ADMIN`; `offset` (`u64` LE) + `len` (`u32` LE), attached: read-only shared memory.
    pub const PART: u8 = 5;
    /// From `ADMIN`: flush, read back, verify SHA-256, then write and flush the new head.
    pub const FINISH: u8 = 6;
    /// From `ADMIN`: abort the active update and leave the other copy without a valid head.
    pub const CANCEL: u8 = 7;
}

/// Reply status bytes on an update session endpoint.
pub const OK: u8 = 0;
pub const ERR: u8 = 1;
/// Maximum payload bytes per `PART` message.
pub const MAX_PART: usize = 256 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    Idle,
    Receiving(u8),
    Ready,
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    pub running: Option<u64>,
    pub version: Option<String>,
    /// True when the running copy has not yet been confirmed working.
    pub trying: bool,
    /// True when the other copy is newer, never worked, and has no attempts left.
    pub given_up: bool,
    /// Release number of the given-up copy, if any.
    pub given_up_number: Option<u64>,
    pub state: State,
}

fn clean_line(text: &str) -> String {
    text.chars().filter(|c| *c != '\n' && *c != '\r').collect()
}

impl Status {
    pub fn encode(&self) -> String {
        let running = self.running.map_or_else(String::new, |n| format!("{n}"));
        let version = self.version.as_deref().map_or_else(String::new, clean_line);
        let given_up_number = self.given_up_number.map_or_else(String::new, |n| format!("{n}"));
        let (state, percent, reason) = match &self.state {
            State::Idle => ("idle", 0, String::new()),
            State::Receiving(p) => ("receiving", (*p).min(100), String::new()),
            State::Ready => ("ready", 100, String::new()),
            State::Failed(why) => ("failed", 0, clean_line(why)),
        };
        format!(
            "running={running}\nversion={version}\ntrying={}\ngiven_up={}\ngiven_up_number={given_up_number}\nstate={state}\npercent={percent}\nreason={reason}\n",
            self.trying as u8,
            self.given_up as u8
        )
    }

    pub fn decode(text: &str) -> Self {
        let mut s = Self {
            running: None,
            version: None,
            trying: false,
            given_up: false,
            given_up_number: None,
            state: State::Idle,
        };
        let mut state = "";
        let mut percent = 0u8;
        let mut reason = String::new();
        for (name, value) in text.lines().filter_map(|l| l.split_once('=')) {
            match name {
                "running" => s.running = value.parse().ok(),
                "version" if !value.is_empty() => s.version = Some(String::from(value)),
                "trying" => s.trying = value == "1",
                "given_up" => s.given_up = value == "1",
                "given_up_number" => s.given_up_number = value.parse().ok(),
                "state" => state = value,
                "percent" => percent = value.parse::<u8>().unwrap_or(0).min(100),
                "reason" => reason = String::from(value),
                _ => {}
            }
        }
        s.state = match state {
            "receiving" => State::Receiving(percent),
            "ready" => State::Ready,
            "failed" => State::Failed(reason),
            _ => State::Idle,
        };
        s
    }
}

const NONE: &str = "system updates are not available";

pub fn status() -> Result<Status, String> {
    let server = env::system().ok_or(NONE)?;
    let mut buf = [0u8; 1024];
    let n = env::request(server, &[request::STATUS], &mut buf).map_err(|_| NONE)?;
    Ok(Status::decode(&String::from_utf8_lossy(&buf[..n])))
}

/// An active update upload session with `sysd`.
pub struct Session {
    server: Cap,
    reply: Cap,
    closed: bool,
}

impl Session {
    pub fn open() -> Result<Self, String> {
        let server = env::system().ok_or(NONE)?;
        let both = endpoint().map_err(|_| NONE)?;
        let sides = both.restrict(Rights::READ).and_then(|reply| {
            both.restrict(Rights::WRITE).map(|send| (reply, send)).inspect_err(|_| {
                let _ = reply.close();
            })
        });
        let _ = both.close();
        let (reply, send) = sides.map_err(|_| NONE)?;
        let sent = server.send_with(&[request::OPEN], send);
        let _ = send.close();
        if sent.is_err() {
            let _ = reply.close();
            return Err(NONE.into());
        }
        let mut session = Self { server, reply, closed: false };
        session.wait_reply()?;
        Ok(session)
    }

    pub fn begin(&mut self, manifest: &[u8]) -> Result<(), String> {
        if self.closed {
            return Err("update session is closed".into());
        }
        if manifest.is_empty() || manifest.len() > MAX_MANIFEST_LEN {
            return Err("manifest length is invalid".into());
        }
        let shm = share(manifest).map_err(|e| format!("cannot share manifest: {e:?}"))?;
        let mut msg = [0u8; 5];
        msg[0] = request::BEGIN;
        msg[1..5].copy_from_slice(&(manifest.len() as u32).to_le_bytes());
        let sent = self.server.send_with(&msg, shm);
        let _ = shm.close();
        if sent.is_err() {
            self.closed = true;
            return Err(NONE.into());
        }
        self.wait_reply()
    }

    pub fn part(&mut self, offset: u64, data: &[u8]) -> Result<(), String> {
        if self.closed {
            return Err("update session is closed".into());
        }
        if data.is_empty() || data.len() > MAX_PART {
            return Err("update part length is invalid".into());
        }
        let shm = share(data).map_err(|e| format!("cannot share update data: {e:?}"))?;
        let mut msg = [0u8; 13];
        msg[0] = request::PART;
        msg[1..9].copy_from_slice(&offset.to_le_bytes());
        msg[9..13].copy_from_slice(&(data.len() as u32).to_le_bytes());
        let sent = self.server.send_with(&msg, shm);
        let _ = shm.close();
        if sent.is_err() {
            self.closed = true;
            return Err(NONE.into());
        }
        self.wait_reply()
    }

    pub fn finish(&mut self) -> Result<(), String> {
        if self.closed {
            return Err("update session is closed".into());
        }
        let sent = self.server.send(&[request::FINISH]);
        if sent.is_err() {
            self.closed = true;
            return Err(NONE.into());
        }
        let result = self.wait_reply();
        self.closed = true;
        result
    }

    pub fn cancel(&mut self) -> Result<(), String> {
        if self.closed {
            return Ok(());
        }
        self.closed = true;
        if self.server.send(&[request::CANCEL]).is_err() {
            return Err(NONE.into());
        }
        self.wait_reply_raw()
    }

    fn wait_reply(&mut self) -> Result<(), String> {
        let result = self.wait_reply_raw();
        if result.is_err() {
            self.closed = true;
        }
        result
    }

    fn wait_reply_raw(&mut self) -> Result<(), String> {
        let mut buf = Vec::new();
        buf.resize(512, 0);
        let r = self.reply.receive(&mut buf).map_err(|_| String::from(NONE))?;
        match buf[..r.len].split_first() {
            Some((&OK, _)) => Ok(()),
            Some((&ERR, reason)) => Err(String::from_utf8_lossy(reason).into_owned()),
            _ => Err("unexpected answer from sysd".into()),
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.reply.close();
    }
}
