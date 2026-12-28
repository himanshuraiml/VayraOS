//! Files: the client side of the filesystem server, and the message format both share.
//!
//! Request: operation, 7 bytes to know it again if it is sent twice, two `u64` numbers, path length (`u16`), path, data.
//! Reply: 0 followed by the result, or an error code. Numbers are little endian.

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;
use core::sync::atomic::{AtomicU32, Ordering};

pub use new_os_hal::fs::{Entry, FsError, Kind, Stat, Usage};

pub use new_os_hal::access::Grant;

use crate::{env, Cap, SysError, MAX_MESSAGE};

/// Largest amount of file data in one message.
pub const CHUNK: usize = 4096;
pub const MAX_PATH: usize = 480;
const HEADER: usize = 26;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Op {
    Stat = 1,
    MakeFolder = 2,
    Create = 3,
    /// Numbers: offset, length.
    Read = 4,
    /// Numbers: offset, or [`AT_END`].
    Write = 5,
    Remove = 6,
    /// Data: the new path.
    Rename = 7,
    /// Numbers: position to continue from.
    List = 8,
    Usage = 9,
    Sync = 10,
    Check = 11,
    /// Data: grants (see `new_os_hal::access`). Number: 1 if it must never end, 2 if it is for
    /// one app and may change; then the label (`u32`) is in the answer. The answer carries a capability that
    /// reaches only these. For programs with full access.
    Grant = 12,
    /// Answer: see [`DiskState`].
    State = 13,
    /// Data: the password. Also works to check it later. For programs with full access.
    Unlock = 14,
    /// Data: length of the old password (`u16`), old password, new password; nothing at
    /// all if there is or should be none. For programs that may change the settings.
    SetPassword = 15,
    /// Number: the label from [`grant_for_app`]. Data: what it allows from now on. Label 0
    /// ends all but the lasting ones. For programs with full access.
    ChangeGrant = 16,
}

/// As an offset: wherever the file ends by then.
pub const AT_END: u64 = u64::MAX;

/// Holds the settings. Only the system changes what is in it.
pub const SYSTEM: &str = "/System";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DiskState {
    pub encrypted: bool,
    pub has_password: bool,
    /// The password was not entered since the start.
    pub locked: bool,
    /// It is encrypted, but changes that others make to it are not noticed yet: there was too
    /// little space for that.
    pub open_to_changes: bool,
}

impl DiskState {
    pub fn encode(self) -> u8 {
        self.encrypted as u8 | (self.has_password as u8) << 1 | (self.locked as u8) << 2 | (self.open_to_changes as u8) << 3
    }
}

impl Op {
    fn from_code(code: u8) -> Option<Self> {
        use Op::*;
        [
            Stat, MakeFolder, Create, Read, Write, Remove, Rename, List, Usage, Sync, Check,
            Grant, State, Unlock, SetPassword, ChangeGrant,
        ]
        .into_iter()
        .find(|op| *op as u8 == code)
    }
}

pub struct Request<'a> {
    pub op: Op,
    /// The same only if it is the same request; 56 bits.
    pub id: u64,
    pub a: u64,
    pub b: u64,
    pub path: &'a str,
    pub data: &'a [u8],
}

impl<'a> Request<'a> {
    fn encode(&self) -> Vec<u8> {
        let mut m = Vec::with_capacity(HEADER + self.path.len() + self.data.len());
        m.extend_from_slice(&(self.id << 8 | self.op as u64).to_le_bytes());
        m.extend_from_slice(&self.a.to_le_bytes());
        m.extend_from_slice(&self.b.to_le_bytes());
        m.extend_from_slice(&(self.path.len() as u16).to_le_bytes());
        m.extend_from_slice(self.path.as_bytes());
        m.extend_from_slice(self.data);
        m
    }

    pub fn decode(m: &'a [u8]) -> Option<Self> {
        let number = |at: usize| Some(u64::from_le_bytes(m.get(at..at + 8)?.try_into().ok()?));
        let path_len = u16::from_le_bytes(m.get(24..HEADER)?.try_into().ok()?) as usize;
        let (path, data) = m[HEADER..].split_at_checked(path_len)?;
        Some(Self {
            op: Op::from_code(m[0])?,
            id: number(0)? >> 8,
            a: number(8)?,
            b: number(16)?,
            path: core::str::from_utf8(path).ok()?,
            data,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileError {
    Fs(FsError),
    /// There is no filesystem, or it stopped.
    NoFiles,
    PathTooLong,
    System(SysError),
}

impl From<SysError> for FileError {
    fn from(e: SysError) -> Self {
        match e {
            SysError::Closed => Self::NoFiles,
            e => Self::System(e),
        }
    }
}

impl fmt::Display for FileError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(match self {
            Self::Fs(e) => match e {
                FsError::NotFound => "no such file or folder",
                FsError::Exists => "already exists",
                FsError::NotADirectory => "not a folder",
                FsError::IsADirectory => "is a folder",
                FsError::NotEmpty => "folder is not empty",
                FsError::InvalidName => "invalid name",
                FsError::NoSpace => "disk is full",
                FsError::TooBig => "file too big",
                FsError::Io => "disk error",
                FsError::Corrupt => "data on disk is damaged or was changed",
                FsError::Denied => "not allowed (see Settings, Apps)",
                FsError::Locked => "the disk is locked",
                FsError::NoMemory => "not enough memory",
                FsError::Blank | FsError::Foreign => "not a VayraOS disk",
            },
            Self::NoFiles => "no storage available",
            Self::PathTooLong => "path too long",
            Self::System(e) => return write!(f, "system error {e:?}"),
        })
    }
}

type Result<T> = core::result::Result<T, FileError>;

fn new_id() -> u64 {
    static LAST: AtomicU32 = AtomicU32::new(0);
    (crate::pid() & 0xFF_FFFF) << 32 | LAST.fetch_add(1, Ordering::Relaxed) as u64
}

fn call(op: Op, path: &str, a: u64, b: u64, data: &[u8]) -> Result<Vec<u8>> {
    let (answer, cap) = call_cap(op, path, a, b, data)?;
    cap.map_or(Ok(()), Cap::close)?;
    Ok(answer)
}

fn call_cap(op: Op, path: &str, a: u64, b: u64, data: &[u8]) -> Result<(Vec<u8>, Option<Cap>)> {
    call_with(env::files().ok_or(FileError::NoFiles)?, op, path, a, b, data)
}

fn call_with(to: Cap, op: Op, path: &str, a: u64, b: u64, data: &[u8]) -> Result<(Vec<u8>, Option<Cap>)> {
    if path.len() > MAX_PATH || data.len() > CHUNK {
        return Err(FileError::PathTooLong);
    }
    let message = Request { op, id: new_id(), a, b, path, data }.encode();
    let mut answer = [0; MAX_MESSAGE];
    let r = match env::request_cap(to, &message, &mut answer) {
        // The server stopped while it was at this. Another one takes its place, and knows
        // whether this was done. If there is none, this fails again.
        Err(SysError::Closed) if op != Op::SetPassword => {
            env::request_cap(to, &message, &mut answer)?
        }
        r => r?,
    };
    match answer[..r.len].split_first() {
        Some((0, result)) => Ok((result.to_vec(), r.cap)),
        Some((code, _)) => Err(FileError::Fs(FsError::from_code(*code))),
        None => Err(FileError::NoFiles),
    }
}

fn number(b: &[u8], at: usize) -> u64 {
    b.get(at..at + 8).map_or(0, |b| u64::from_le_bytes(b.try_into().expect("8 bytes")))
}

pub fn encode_stat(s: Stat, out: &mut Vec<u8>) {
    out.push((s.kind == Kind::Dir) as u8);
    out.extend_from_slice(&s.size.to_le_bytes());
}

fn decode_stat(b: &[u8]) -> Stat {
    Stat {
        kind: if b.first() == Some(&1) { Kind::Dir } else { Kind::File },
        size: number(b, 1),
    }
}

pub fn encode_entry(e: &Entry, out: &mut Vec<u8>) {
    encode_stat(e.stat, out);
    out.extend_from_slice(&e.next.to_le_bytes());
    out.push(e.name.len() as u8);
    out.extend_from_slice(e.name.as_bytes());
}

pub fn encode_usage(u: Usage) -> Vec<u8> {
    let numbers = [u.total_blocks, u.free_blocks, u.files, u.dirs];
    numbers.into_iter().flat_map(u64::to_le_bytes).collect()
}

fn decode_usage(b: &[u8]) -> Usage {
    Usage {
        total_blocks: number(b, 0),
        free_blocks: number(b, 8),
        files: number(b, 16),
        dirs: number(b, 24),
    }
}

pub fn stat(path: &str) -> Result<Stat> {
    call(Op::Stat, path, 0, 0, &[]).map(|b| decode_stat(&b))
}

/// A file that the user has chosen for this program (see `windows::choose`). It reaches
/// nothing else.
pub struct Chosen {
    pub path: String,
    pub size: u64,
    files: Cap,
}

impl Chosen {
    /// `None` if it is not a file that can be read.
    pub fn new(path: String, files: Cap) -> Option<Self> {
        let mut chosen = Self { path, size: 0, files };
        let stat = decode_stat(&call_with(files, Op::Stat, &chosen.path, 0, 0, &[]).ok()?.0);
        chosen.size = stat.size;
        (stat.kind == Kind::File).then_some(chosen)
    }

    pub fn name(&self) -> &str {
        file_name(&self.path)
    }

    /// Up to `most` bytes; fewer only at the end of the file or if there is an error.
    pub fn read(&self, from: u64, most: usize) -> Vec<u8> {
        let mut out = Vec::new();
        while out.len() < most {
            let wanted = CHUNK.min(most - out.len()) as u64;
            match call_with(self.files, Op::Read, &self.path, from + out.len() as u64, wanted, &[]) {
                Ok((part, _)) if !part.is_empty() => out.extend_from_slice(&part),
                _ => break,
            }
        }
        out
    }
}

impl Drop for Chosen {
    fn drop(&mut self) {
        let _ = self.files.close();
    }
}

pub fn make_folder(path: &str) -> Result<()> {
    call(Op::MakeFolder, path, 0, 0, &[]).map(drop)
}

/// Creates an empty file, or empties an existing one.
pub fn create(path: &str) -> Result<()> {
    call(Op::Create, path, 0, 0, &[]).map(drop)
}

/// Up to [`CHUNK`] bytes; empty at the end of the file.
pub fn read(path: &str, offset: u64) -> Result<Vec<u8>> {
    call(Op::Read, path, offset, CHUNK as u64, &[])
}

pub fn read_all(path: &str) -> Result<Vec<u8>> {
    let mut all = Vec::new();
    loop {
        let part = read(path, all.len() as u64)?;
        if part.is_empty() {
            return Ok(all);
        }
        all.extend_from_slice(&part);
    }
}

/// Writes to an existing file, growing it as needed.
pub fn write(path: &str, offset: u64, data: &[u8]) -> Result<()> {
    let mut done = 0;
    while done < data.len() {
        let at = offset + done as u64;
        // Whole blocks after the first piece, which the filesystem handles best.
        let n = (CHUNK - at as usize % CHUNK).min(data.len() - done);
        call(Op::Write, path, at, 0, &data[done..done + n])?;
        done += n;
    }
    Ok(())
}

/// Adds to an existing file. If others do the same at that time, nobody's part is lost.
pub fn append(path: &str, data: &[u8]) -> Result<()> {
    data.chunks(CHUNK).try_for_each(|part| call(Op::Write, path, AT_END, 0, part).map(drop))
}

pub fn remove(path: &str) -> Result<()> {
    call(Op::Remove, path, 0, 0, &[]).map(drop)
}

pub fn rename(from: &str, to: &str) -> Result<()> {
    if to.len() > MAX_PATH {
        return Err(FileError::PathTooLong);
    }
    call(Op::Rename, from, 0, 0, to.as_bytes()).map(drop)
}

/// Everything in a folder, sorted by name.
pub fn list(path: &str) -> Result<Vec<Entry>> {
    let mut entries: Vec<Entry> = Vec::new();
    loop {
        let from = entries.last().map_or(0, |e| e.next);
        let answer = call(Op::List, path, from, 0, &[])?;
        let mut rest = &answer[..];
        while let Some((name, after)) =
            rest.get(18..).and_then(|r| r.split_at_checked(rest[17] as usize))
        {
            entries.push(Entry {
                name: String::from_utf8_lossy(name).into_owned(),
                stat: decode_stat(rest),
                next: number(rest, 9),
            });
            rest = after;
        }
        if answer.is_empty() {
            entries.sort_by(|a, b| a.name.cmp(&b.name));
            return Ok(entries);
        }
    }
}

pub fn usage() -> Result<Usage> {
    call(Op::Usage, "/", 0, 0, &[]).map(|b| decode_usage(&b))
}

/// Returns once every change so far would survive a power cut.
pub fn sync() -> Result<()> {
    call(Op::Sync, "/", 0, 0, &[]).map(drop)
}

/// The same for `init`, which must not wait for a server that it has to start itself.
pub fn sync_within(timeout_ms: u64) -> Result<()> {
    let message = Request { op: Op::Sync, id: 0, path: "/", a: 0, b: 0, data: &[] }.encode();
    let mut answer = [0; 8];
    env::request_within(env::files().ok_or(FileError::NoFiles)?, &message, &mut answer, timeout_ms)?;
    match answer[0] {
        0 => Ok(()),
        code => Err(FileError::Fs(FsError::from_code(code))),
    }
}

/// Re-reads the whole disk and verifies it.
pub fn check() -> Result<Usage> {
    call(Op::Check, "/", 0, 0, &[]).map(|b| decode_usage(&b))
}

/// Turns what the user typed into a full path: relative to the current folder, with `.`
/// and `..` resolved.
pub fn full_path(typed: &str) -> String {
    let base = if typed.starts_with('/') { "" } else { env::folder() };
    let mut parts: Vec<&str> = Vec::new();
    for part in base.split('/').chain(typed.split('/')) {
        match part {
            "" | "." => {}
            ".." => drop(parts.pop()),
            p => parts.push(p),
        }
    }
    let mut path = String::new();
    for p in &parts {
        path.push('/');
        path.push_str(p);
    }
    if parts.is_empty() {
        path.push('/');
    }
    path
}

/// The last part of a path.
pub fn file_name(path: &str) -> &str {
    path.rsplit('/').find(|p| !p.is_empty()).unwrap_or("/")
}

pub fn join(folder: &str, name: &str) -> String {
    alloc::format!("{}/{}", folder.trim_end_matches('/'), name)
}

/// A capability for the filesystem that reaches only what `grants` say.
pub fn grant(grants: &[Grant]) -> Result<Cap> {
    ask_grant(grants, false)
}

/// For a server: never ends, however long it is not used.
pub fn lasting_grant(grants: &[Grant]) -> Result<Cap> {
    ask_grant(grants, true)
}

/// A capability of its own for one app, and the label for [`change_grant`].
pub fn grant_for_app(grants: &[Grant]) -> Result<(Cap, u32)> {
    let data = new_os_hal::access::encode(grants);
    let (label, cap) = call_cap(Op::Grant, "/", 2, 0, &data)?;
    let label = label.first_chunk().map(|l| u32::from_le_bytes(*l));
    cap.zip(label).ok_or(FileError::NoFiles)
}

/// Changes at once what an app may use.
pub fn change_grant(label: u32, grants: &[Grant]) -> Result<()> {
    call(Op::ChangeGrant, "/", label as u64, 0, &new_os_hal::access::encode(grants)).map(drop)
}

/// The same, telling whether it is certain; if not, it has to be tried again. What was not used
/// for long has ended, and without a server nobody can use anything. If these are too many to be
/// told, which trying again would not change, it may use none.
#[must_use]
pub fn grant_changed(label: u32, grants: &[Grant]) -> bool {
    match change_grant(label, grants) {
        Ok(()) | Err(FileError::Fs(FsError::NotFound)) => true,
        Err(FileError::PathTooLong | FileError::Fs(FsError::InvalidName)) if !grants.is_empty() => {
            grant_changed(label, &[])
        }
        Err(_) => env::files().is_none_or(env::is_gone),
    }
}

/// Ends what every app may use, and the files that were chosen for them, for a desktop that
/// does not know them. What servers have stays.
pub fn end_app_grants() -> Result<()> {
    change_grant(0, &[])
}

fn ask_grant(grants: &[Grant], kept: bool) -> Result<Cap> {
    let data = new_os_hal::access::encode(grants);
    call_cap(Op::Grant, "/", kept as u64, 0, &data)?.1.ok_or(FileError::NoFiles)
}

pub fn disk_state() -> Result<DiskState> {
    let answer = call(Op::State, "/", 0, 0, &[])?;
    let bits = *answer.first().ok_or(FileError::Fs(FsError::Io))?;
    Ok(DiskState {
        encrypted: bits & 1 != 0,
        has_password: bits & 2 != 0,
        locked: bits & 4 != 0,
        open_to_changes: bits & 8 != 0,
    })
}

/// Whether to ask for the password before anybody may go on. If the state of the disk is
/// not known, ask: `unlock` accepts anything if there is no password.
pub fn needs_password() -> bool {
    env::files().is_some() && !disk_state().is_ok_and(|s| !s.has_password)
}

/// Fails with `Denied` if the password is wrong. Takes a moment on purpose.
pub fn unlock(password: &str) -> Result<()> {
    call(Op::Unlock, "/", 0, 0, password.as_bytes()).map(drop)
}

/// An empty password means none, before or after. `Denied` if the old one is wrong.
pub fn set_password(old: &str, new: &str) -> Result<()> {
    let data = [&(old.len() as u16).to_le_bytes(), old.as_bytes(), new.as_bytes()].concat();
    call(Op::SetPassword, "/", 0, 0, &data).map(drop)
}
