//! Reads `.rar` archives, old and new ones (up to version 4, and 5 and later). The readers are
//! from libarchive (BSD licence, `libarchive/`, unchanged); `c/bridge.c` stands in for the rest of it.
//! What they read is not trusted: on VayraOS they run in a program that can do nothing else.
#![cfg_attr(not(test), no_std)]

extern crate alloc;
// Only the C code calls it.
extern crate vayra_clib;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::ffi::{c_int, c_ulong, c_void};

use new_os_hal::crc;
use vayra_archive::{clean_name, Entry, Sink, Source};

#[repr(C)]
struct Found {
    name: *const u8,
    name_len: usize,
    size: u64,
    kind: i32,
    has_size: u8,
    is_folder: u8,
    is_special: u8,
    is_secret: u8,
}

#[repr(C)]
struct Raw(c_void);

extern "C" {
    fn vr_open(host: *mut c_void, size: u64) -> *mut Raw;
    fn vr_close(r: *mut Raw);
    fn vr_next(r: *mut Raw, found: *mut Found) -> c_int;
    fn vr_data(r: *mut Raw, part: *mut *const u8, len: *mut usize, at: *mut i64) -> c_int;
    fn vr_error(r: *mut Raw, len: *mut usize) -> *const u8;
}

struct Host<'a> {
    source: &'a mut dyn Source,
    /// What came last, and from where: the reader takes smaller parts.
    last: (u64, Vec<u8>),
    error: Option<String>,
}

impl Host<'_> {
    fn read(&mut self, at: u64) -> Result<&[u8], String> {
        let within = |last: &(u64, Vec<u8>)| at.checked_sub(last.0).is_some_and(|n| n < last.1.len() as u64);
        if !within(&self.last) {
            self.last = (at, self.source.read(at)?);
        }
        Ok(&self.last.1[(at - self.last.0) as usize..])
    }
}

#[no_mangle]
unsafe extern "C" fn vr_read(host: *mut c_void, at: u64, to: *mut u8, len: usize) -> i64 {
    let host = &mut *(host as *mut Host);
    match host.read(at) {
        Ok(part) => {
            let len = part.len().min(len);
            to.copy_from_nonoverlapping(part.as_ptr(), len);
            len as i64
        }
        Err(why) => {
            host.error = Some(why);
            -1
        }
    }
}

#[no_mangle]
unsafe extern "C" fn __archive_crc32(sum: c_ulong, part: *const c_void, len: usize) -> c_ulong {
    if part.is_null() {
        return 0;
    }
    crc::extend(sum as u32, core::slice::from_raw_parts(part as *const u8, len)) as c_ulong
}

struct Reader(*mut Raw);

impl Drop for Reader {
    fn drop(&mut self) {
        unsafe { vr_close(self.0) }
    }
}

const SECRET: &str = "is protected by a password, which is not supported for rar";

impl Reader {
    /// Why the last call failed.
    fn error(&self) -> String {
        let mut len = 0;
        let text = unsafe { vr_error(self.0, &mut len) };
        if text.is_null() {
            return "the archive is damaged".into();
        }
        let text = String::from_utf8_lossy(unsafe { core::slice::from_raw_parts(text, len) });
        format!("the archive is damaged or not supported: {text}")
    }
}

/// Very old archives have only names with the letters of their computer (kind 0), and do not say
/// which: what is not plain English gets lost there.
fn name(bytes: &[u8], kind: i32) -> String {
    if kind == 2 {
        let units = bytes.chunks_exact(2).map(|b| u16::from_be_bytes([b[0], b[1]]));
        return char::decode_utf16(units).map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER)).collect();
    }
    String::from_utf8_lossy(bytes).into_owned()
}

/// Goes through an archive from the start to the end. The parts of one that comes in several
/// files have to be in `source` one after the other.
pub fn read(source: &mut dyn Source, sink: &mut dyn Sink) -> Result<(), String> {
    let size = source.size();
    let mut host = Host { source, last: (0, Vec::new()), error: None };
    let to_host = &raw mut host as *mut c_void;
    let raw = unsafe { vr_open(to_host, size) };
    // What the source said is better than what the reader makes of it.
    let source_error = || unsafe { (*(to_host as *mut Host)).error.take() };
    if raw.is_null() {
        return Err(source_error().unwrap_or_else(|| "it is no rar archive".into()));
    }
    let reader = Reader(raw);
    let result = entries(&reader, sink);
    drop(reader);
    match result {
        Err(_) if host.error.is_some() => Err(host.error.unwrap()),
        result => result,
    }
}

fn entries(reader: &Reader, sink: &mut dyn Sink) -> Result<(), String> {
    loop {
        let mut found = Found { name: core::ptr::null(), name_len: 0, size: 0, kind: 0, has_size: 0, is_folder: 0, is_special: 0, is_secret: 0 };
        match unsafe { vr_next(reader.0, &mut found) } {
            0 => return Ok(()),
            1 => {}
            _ if found.is_secret != 0 => return Err(format!("the archive {SECRET}")),
            _ => return Err(reader.error()),
        }
        let bytes = if found.name.is_null() { &[] } else { unsafe { core::slice::from_raw_parts(found.name, found.name_len) } };
        let name = clean_name(&name(bytes, found.kind))?;
        // Links are left out, and so is the folder itself.
        if found.is_special != 0 || name.is_empty() {
            continue;
        }
        let is_folder = found.is_folder != 0;
        if found.has_size == 0 && !is_folder {
            return Err(format!("{name}: its size is not known, which is not supported"));
        }
        let size = if is_folder { 0 } else { found.size };
        let entry = Entry { name, size, is_folder };
        if !sink.begin(&entry)? {
            continue;
        }
        if !is_folder {
            if found.is_secret != 0 {
                return Err(format!("{} {SECRET}", entry.name));
            }
            content(reader, &entry, sink)?;
        }
        sink.end()?;
    }
}

fn content(reader: &Reader, entry: &Entry, sink: &mut dyn Sink) -> Result<(), String> {
    let wrong = || format!("{}: the archive is damaged", entry.name);
    let mut done = 0u64;
    loop {
        let (mut part, mut len, mut at) = (core::ptr::null(), 0, 0);
        match unsafe { vr_data(reader.0, &mut part, &mut len, &mut at) } {
            0 if done == entry.size => return Ok(()),
            0 => return Err(wrong()),
            1 if len == 0 => continue,
            1 if at as u64 != done || part.is_null() || len as u64 > entry.size - done => return Err(wrong()),
            1 => {}
            _ => return Err(format!("{}: {}", entry.name, reader.error())),
        }
        sink.data(unsafe { core::slice::from_raw_parts(part, len) })?;
        done += len as u64;
    }
}

#[cfg(test)]
mod tests;
