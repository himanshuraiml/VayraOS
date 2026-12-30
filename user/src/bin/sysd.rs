//! The system update server: the only program with access to the two system partitions.
//! It has no files and no network. Only `init` may mark the running copy as working, and
//! only a caller holding the admin label may query status or stage a signed update.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use new_os_hal::crc::{crc32, extend};
use new_os_hal::system::{self as hal_system, Copy, HEAD, TRIES};
use new_os_hal::update::{self, Manifest};
use ring::digest::{Context, SHA256};
use ring::signature::{UnparsedPublicKey, ED25519};
use vayra_user::system::{request, role, State, Status, ERR, MAX_PART, OK};
use vayra_user::*;

entry!(main);

/// Hex-encoded Ed25519 public key supplied at build time; unset refuses all updates.
const UPDATE_KEY: Option<&str> = option_env!("VAYRA_UPDATE_KEY");
/// Version text of the running system, kept out of `Copy` to stay compatible with older drives.
const RUNNING_VERSION: &str = match option_env!("VAYRA_VERSION") {
    Some(v) => v,
    None => env!("CARGO_PKG_VERSION"),
};
/// How often to check whether an active update client disconnected.
const POLL_MS: u64 = 500;
const SECTOR_SIZE: u64 = 512;
const IO_CHUNK: usize = MAX_DISK_RUN * DISK_BLOCK;
const WORKS_OFFSET: usize = 48;

struct Receiving {
    manifest: Manifest,
    /// Bytes accepted from the client so far.
    received: u64,
    /// Bytes already written to whole blocks on `other` (starting after the head page).
    flushed: u64,
    /// Trailing bytes not yet forming a full `DISK_BLOCK`.
    partial: [u8; DISK_BLOCK],
    partial_len: usize,
}

struct Session {
    owner: u64,
    answer: Cap,
    /// True once the head page of `other` has been erased for this session.
    head_erased: bool,
    receiving: Option<Receiving>,
}

struct Server {
    current: Cap,
    other: Cap,
    other_sectors: u64,
    state: State,
    session: Option<Session>,
    /// Reusable I/O buffer so images are streamed without holding them in memory.
    scratch: Vec<u8>,
}

fn main(_: u64) -> u32 {
    match run() {
        Ok(never) => never,
        Err(e) => {
            eprintln!("sysd: {e:?}");
            1
        }
    }
}

fn run() -> Result<u32, SysError> {
    let (current, other) = env::system_copies().ok_or(SysError::Denied)?;
    let ready = env::ready().ok_or(SysError::Denied)?;
    let inbox = env::inbox().ok_or(SysError::Denied)?;
    let cur_sectors = current.disk_sectors()?;
    let other_sectors = other.disk_sectors()?;
    if cur_sectors < (HEAD as u64 / SECTOR_SIZE) || other_sectors < (HEAD as u64 / SECTOR_SIZE) {
        return Err(SysError::Invalid);
    }
    let mut s = Server {
        current,
        other,
        other_sectors,
        state: State::Idle,
        session: None,
        scratch: vec![0u8; IO_CHUNK],
    };
    ready.send(&[])?;

    let mut buf = [0u8; 64];
    loop {
        let wait = if s.session.is_some() { POLL_MS } else { 0 };
        match inbox.receive_within(&mut buf, wait) {
            Ok(r) => {
                s.check_session();
                s.request(&buf[..r.len], &r);
                if let Some(cap) = r.cap {
                    let _ = cap.close();
                }
            }
            Err(SysError::TimedOut) => s.check_session(),
            Err(e) => return Err(e),
        }
    }
}

fn read_head(cap: Cap) -> Option<[u8; HEAD]> {
    let mut page = [0u8; HEAD];
    cap.disk_read(0, &mut page).ok()?;
    Some(page)
}

fn read_copy(cap: Cap) -> Option<Copy> {
    Copy::decode(&read_head(cap)?)
}

fn verify_signature(body: &[u8], signature: &[u8; update::SIGNATURE_LEN]) -> Result<(), &'static str> {
    let Some(hex) = UPDATE_KEY else {
        return Err("no update key is built into this system");
    };
    let key = update::parse_hex_key(hex).ok_or("update key is invalid")?;
    let msg = update::signed_message(body).ok_or("manifest is too large")?;
    UnparsedPublicKey::new(&ED25519, &key)
        .verify(&msg, signature)
        .map_err(|_| "invalid update signature")
}

fn read_shm(cap: Cap, len: usize, mut f: impl FnMut(&[u8]) -> Result<(), &'static str>) -> Result<(), &'static str> {
    let (ptr, size) = cap.map_raw(false).map_err(|_| "cannot map shared memory")?;
    let result = if len > size {
        Err("shared memory is smaller than requested length")
    } else {
        // Safe for the length check above; caller unmaps before returning.
        let bytes = unsafe { core::slice::from_raw_parts(ptr, len) };
        f(bytes)
    };
    let _ = unsafe { unmap(ptr) };
    result
}

fn reply_ok(to: Cap) -> bool {
    to.try_send(&[OK]) != Err(SysError::Closed)
}

fn reply_err(to: Cap, why: &str) {
    let mut msg = Vec::with_capacity(1 + why.len().min(255));
    msg.push(ERR);
    msg.extend_from_slice(&why.as_bytes()[..why.len().min(255)]);
    let _ = to.try_send(&msg);
}

fn percent(done: u64, total: u64) -> u8 {
    (done.saturating_mul(100) / total.max(1)).min(100) as u8
}

impl Server {
    fn running_copy(&self) -> Option<Copy> {
        let copy = read_copy(self.current)?;
        if let Some(wanted) = env::option("drive") {
            if hal_system::drive_option(&copy.drive) != wanted {
                return None;
            }
        }
        Some(copy)
    }

    fn status(&self) -> Status {
        let cur = self.running_copy();
        let other = read_copy(self.other);
        let given_up = cur.is_some_and(|c| {
            other.is_some_and(|o| o.drive == c.drive && o.number > c.number && !o.works && o.tries == 0)
        });
        Status {
            running: cur.map(|c| c.number.max(vayra_user::system::number())),
            version: cur.map(|_| String::from(RUNNING_VERSION)),
            given_up,
            state: self.state.clone(),
        }
    }

    /// Marks the running copy as working. This is the only place `self.current` is ever written.
    fn mark_working(&mut self) -> Result<(), &'static str> {
        let mut page = read_head(self.current).ok_or("cannot read running copy header")?;
        let copy = Copy::decode(&page).ok_or("running copy header is invalid")?;
        if let Some(wanted) = env::option("drive") {
            if hal_system::drive_option(&copy.drive) != wanted {
                return Err("running copy does not match drive");
            }
        }
        if copy.works {
            return Ok(());
        }
        // Change only the `works` field and the trailing checksum.
        page[WORKS_OFFSET..WORKS_OFFSET + 4].copy_from_slice(&1u32.to_le_bytes());
        let sum = crc32(&page[..HEAD - 4]);
        page[HEAD - 4..].copy_from_slice(&sum.to_le_bytes());
        self.current.disk_write(0, &page).map_err(|_| "cannot write running copy header")?;
        self.current.disk_flush().map_err(|_| "cannot flush running copy header")?;
        let back = read_head(self.current).ok_or("cannot read back running copy header")?;
        if back != page {
            return Err("running copy header read-back mismatch");
        }
        Ok(())
    }

    fn erase_other_head(&self) -> Result<(), &'static str> {
        let zeros = [0u8; HEAD];
        self.other.disk_write(0, &zeros).map_err(|_| "cannot erase other copy header")?;
        self.other.disk_flush().map_err(|_| "cannot flush other copy header")?;
        Ok(())
    }

    fn check_session(&mut self) {
        let gone = self.session.as_ref().is_some_and(|s| {
            processes().is_ok_and(|running| !running.iter().any(|p| p.pid as u64 == s.owner))
        });
        if gone {
            self.abort_session("client disconnected");
        }
    }

    fn abort_session(&mut self, reason: &str) {
        if let Some(s) = self.session.take() {
            if s.head_erased {
                let _ = self.erase_other_head();
            }
            let _ = s.answer.close();
            self.state = State::Failed(String::from(reason));
        }
    }

    fn fail_session(&mut self, reason: &str) {
        if let Some(s) = self.session.take() {
            if s.head_erased {
                let _ = self.erase_other_head();
            }
            reply_err(s.answer, reason);
            let _ = s.answer.close();
        }
        self.state = State::Failed(String::from(reason));
    }

    fn request(&mut self, m: &[u8], r: &Received) {
        let Some((&op, data)) = m.split_first() else { return };
        match (r.label, op) {
            (role::INIT, request::DESKTOP_OK) => {
                if let Err(e) = self.mark_working() {
                    eprintln!("sysd: cannot mark running copy as working: {e}");
                }
            }
            (role::ADMIN, request::STATUS) => {
                if let Some(answer) = r.cap {
                    let _ = answer.try_send(self.status().encode().as_bytes());
                }
            }
            (role::ADMIN, request::OPEN) => self.handle_open(r.sender, r.cap),
            (role::ADMIN, request::BEGIN) => {
                if self.session.as_ref().is_some_and(|s| s.owner == r.sender) {
                    if let Err(why) = self.handle_begin(data, r.cap) {
                        self.fail_session(why);
                    } else if self.session.as_ref().is_some_and(|s| !reply_ok(s.answer)) {
                        self.abort_session("client disconnected");
                    }
                }
            }
            (role::ADMIN, request::PART) => {
                if self.session.as_ref().is_some_and(|s| s.owner == r.sender) {
                    if let Err(why) = self.handle_part(data, r.cap) {
                        self.fail_session(why);
                    } else if self.session.as_ref().is_some_and(|s| !reply_ok(s.answer)) {
                        self.abort_session("client disconnected");
                    }
                }
            }
            (role::ADMIN, request::FINISH) => {
                if self.session.as_ref().is_some_and(|s| s.owner == r.sender) {
                    match self.handle_finish() {
                        Ok(()) => {
                            if let Some(s) = self.session.take() {
                                let _ = reply_ok(s.answer);
                                let _ = s.answer.close();
                            }
                            self.state = State::Ready;
                        }
                        Err(why) => self.fail_session(why),
                    }
                }
            }
            (role::ADMIN, request::CANCEL) => {
                if self.session.as_ref().is_some_and(|s| s.owner == r.sender) {
                    if let Some(s) = self.session.take() {
                        if s.head_erased {
                            let _ = self.erase_other_head();
                        }
                        let _ = reply_ok(s.answer);
                        let _ = s.answer.close();
                    }
                    self.state = State::Idle;
                }
            }
            _ => {}
        }
    }

    fn handle_open(&mut self, sender: u64, cap: Option<Cap>) {
        let Some(answer) = cap else { return };
        if self.session.is_some() {
            reply_err(answer, "an update is already in progress");
            return;
        }
        // Keep our own reference until the session ends; caller closes `r.cap`.
        let Ok(kept) = answer.restrict(Rights::WRITE) else {
            reply_err(answer, "cannot keep reply channel");
            return;
        };
        if !reply_ok(kept) {
            let _ = kept.close();
            return;
        }
        self.session = Some(Session {
            owner: sender,
            answer: kept,
            head_erased: false,
            receiving: None,
        });
    }

    fn handle_begin(&mut self, data: &[u8], shm: Option<Cap>) -> Result<(), &'static str> {
        if self.session.as_ref().is_some_and(|s| s.receiving.is_some()) {
            return Err("update already started");
        }
        let len_bytes: [u8; 4] = data.try_into().map_err(|_| "bad BEGIN message")?;
        let len = u32::from_le_bytes(len_bytes) as usize;
        if len == 0 || len > update::MAX_MANIFEST_LEN {
            return Err("manifest length is invalid");
        }
        let shm = shm.ok_or("manifest shared memory is missing")?;
        let mut raw = Vec::new();
        raw.try_reserve_exact(len).map_err(|_| "not enough memory")?;
        read_shm(shm, len, |bytes| {
            raw.extend_from_slice(bytes);
            Ok(())
        })?;

        let decoded = update::decode(&raw).map_err(|e| e.as_str())?;
        // Verify signature before rejecting fields or touching either partition.
        verify_signature(decoded.body, &decoded.signature)?;
        if decoded.manifest.arch != update::ARCH_X86_64 {
            return Err("update is for another processor");
        }
        let cur = self.running_copy().ok_or("running system copy is unknown")?;
        // The other copy may be the only one that is known to work: it stays until this one is, too.
        if !cur.works {
            return Err("the running system is still being tried; wait half a minute");
        }
        // Both: an old system that was signed once must not come back, whatever the drive says.
        if decoded.manifest.number <= cur.number.max(vayra_user::system::number()) {
            return Err("update is not newer than the running system");
        }
        if let Some(other) = read_copy(self.other) {
            if other.drive == cur.drive && other.works && decoded.manifest.number <= other.number {
                return Err("update is not newer than a working system copy");
            }
        }
        let room = self.other_sectors.checked_mul(SECTOR_SIZE).ok_or("invalid partition size")?;
        let needed = (HEAD as u64)
            .checked_add(decoded.manifest.image_len)
            .ok_or("update image does not fit")?;
        if needed > room {
            return Err("update image does not fit");
        }

        // Only after every check succeeds do we invalidate the other copy's header.
        self.erase_other_head()?;
        if let Some(s) = self.session.as_mut() {
            s.head_erased = true;
            s.receiving = Some(Receiving {
                manifest: decoded.manifest,
                received: 0,
                flushed: 0,
                partial: [0u8; DISK_BLOCK],
                partial_len: 0,
            });
        }
        self.state = State::Receiving(0);
        Ok(())
    }

    fn handle_part(&mut self, data: &[u8], shm: Option<Cap>) -> Result<(), &'static str> {
        if data.len() != 12 {
            return Err("bad PART message");
        }
        let offset = u64::from_le_bytes(data[0..8].try_into().expect("8 bytes"));
        let len = u32::from_le_bytes(data[8..12].try_into().expect("4 bytes")) as usize;
        if len == 0 || len > MAX_PART {
            return Err("update part length is invalid");
        }
        let shm = shm.ok_or("update part shared memory is missing")?;
        let r = self
            .session
            .as_mut()
            .and_then(|s| s.receiving.as_mut())
            .ok_or("no update in progress")?;
        if offset != r.received {
            return Err("update part is out of order");
        }
        let end = offset.checked_add(len as u64).ok_or("update part overflows")?;
        if end > r.manifest.image_len {
            return Err("update part exceeds image length");
        }
        let other = self.other;
        let scratch = &mut self.scratch;
        let image_len = r.manifest.image_len;
        read_shm(shm, len, |bytes| {
            write_stream(other, scratch, r, bytes)
        })?;
        r.received = end;
        self.state = State::Receiving(percent(end, image_len));
        Ok(())
    }

    fn handle_finish(&mut self) -> Result<(), &'static str> {
        let cur = self.running_copy().ok_or("running system copy is unknown")?;
        let (manifest, flushed, partial, partial_len) = {
            let r = self
                .session
                .as_mut()
                .and_then(|s| s.receiving.take())
                .ok_or("no update in progress")?;
            if r.received != r.manifest.image_len {
                return Err("update image is incomplete");
            }
            (r.manifest, r.flushed, r.partial, r.partial_len)
        };
        if partial_len > 0 {
            let mut block = partial;
            block[partial_len..].fill(0);
            let at = 1 + flushed / DISK_BLOCK as u64;
            self.other.disk_write(at, &block).map_err(|_| "cannot write final update block")?;
        }
        self.other.disk_flush().map_err(|_| "cannot flush update image")?;

        // Read the entire image back from disk and verify SHA-256 while computing CRC-32 for `Copy`.
        let mut sha = Context::new(&SHA256);
        let mut crc = 0u32;
        let mut done = 0u64;
        while done < manifest.image_len {
            let left = manifest.image_len - done;
            let raw_len = (left.min(IO_CHUNK as u64) as usize).next_multiple_of(DISK_BLOCK);
            let at = 1 + done / DISK_BLOCK as u64;
            self.other
                .disk_read(at, &mut self.scratch[..raw_len])
                .map_err(|_| "cannot read back update image")?;
            let take = left.min(raw_len as u64) as usize;
            sha.update(&self.scratch[..take]);
            crc = extend(crc, &self.scratch[..take]);
            done += take as u64;
        }
        if sha.finish().as_ref() != manifest.image_sha256 {
            return Err("written image failed SHA-256 verification");
        }

        let head = Copy {
            drive: cur.drive,
            number: manifest.number,
            len: manifest.image_len,
            sum: crc,
            tries: TRIES,
            works: false,
        }
        .encode();
        self.other.disk_write(0, &head).map_err(|_| "cannot write update header")?;
        self.other.disk_flush().map_err(|_| "cannot flush update header")?;
        let back = read_head(self.other).ok_or("cannot read back update header")?;
        if back != head {
            return Err("update header read-back mismatch");
        }
        if let Some(s) = self.session.as_mut() {
            // Committed cleanly: do not erase the new head if anything closes afterward.
            s.head_erased = false;
        }
        Ok(())
    }
}

fn write_stream(
    disk: Cap,
    scratch: &mut [u8],
    r: &mut Receiving,
    mut rest: &[u8],
) -> Result<(), &'static str> {
    if r.partial_len > 0 {
        let need = (DISK_BLOCK - r.partial_len).min(rest.len());
        r.partial[r.partial_len..r.partial_len + need].copy_from_slice(&rest[..need]);
        r.partial_len += need;
        rest = &rest[need..];
        if r.partial_len == DISK_BLOCK {
            let at = 1 + r.flushed / DISK_BLOCK as u64;
            disk.disk_write(at, &r.partial).map_err(|_| "cannot write update image")?;
            r.flushed += DISK_BLOCK as u64;
            r.partial_len = 0;
        }
    }
    while rest.len() >= DISK_BLOCK {
        let n = (rest.len() / DISK_BLOCK * DISK_BLOCK).min(scratch.len());
        scratch[..n].copy_from_slice(&rest[..n]);
        let at = 1 + r.flushed / DISK_BLOCK as u64;
        disk.disk_write(at, &scratch[..n]).map_err(|_| "cannot write update image")?;
        r.flushed += n as u64;
        rest = &rest[n..];
    }
    if !rest.is_empty() {
        r.partial[..rest.len()].copy_from_slice(rest);
        r.partial_len = rest.len();
    }
    Ok(())
}
