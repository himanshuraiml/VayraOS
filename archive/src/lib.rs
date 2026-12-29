//! Archives: `zip`, `tar`, `tar` packed with `gzip`, and `7z`, which is only read (`rar` has its
//! own crate). Everything
//! is read and written piece by piece, so that archives can be larger than the memory. Nothing
//! in an archive is trusted: names cannot lead outside of the folder it is unpacked into.
#![cfg_attr(not(test), no_std)]

extern crate alloc;

mod secret;
mod seven;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use miniz_oxide::deflate::core::{create_comp_flags_from_zip_params, CompressorOxide};
use miniz_oxide::inflate::stream::InflateState;
use miniz_oxide::{DataFormat, MZError, MZFlush, MZStatus};

use new_os_hal::crc;

const PIECE: usize = 32 * 1024;
const BLOCK: usize = 512;
/// Entries of a `zip`: their table has to fit into memory.
const MAX_TABLE: u64 = 32 << 20;
const MAX_NAME: usize = 4096;
/// Level of packing, 1 to 9: hardly larger than the best, and much faster.
const LEVEL: i32 = 6;

type Result<T> = core::result::Result<T, String>;

/// The file that holds an archive.
pub trait Source {
    fn size(&self) -> u64;
    /// Some bytes from `at` on; nothing at the end.
    fn read(&mut self, at: u64) -> Result<Vec<u8>>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// Relative, with `/` between folders, and safe to use.
    pub name: String,
    pub size: u64,
    pub is_folder: bool,
}

/// Gets what is in an archive.
pub trait Sink {
    /// Whether the content is wanted.
    fn begin(&mut self, entry: &Entry) -> Result<bool>;
    fn data(&mut self, part: &[u8]) -> Result<()>;
    /// All of the content came, and it is not damaged.
    fn end(&mut self) -> Result<()>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Zip,
    Tar,
    TarGz,
    /// Is only read.
    Seven,
    /// Is only read, and not here: see `vayra_rar`.
    Rar,
}

impl Format {
    /// By the name of the file.
    pub fn of(name: &str) -> Option<Self> {
        let name = name.to_ascii_lowercase();
        let ends = |all: &[&str]| all.iter().any(|e| name.ends_with(e));
        match () {
            _ if ends(&[".zip"]) => Some(Self::Zip),
            _ if ends(&[".7z"]) => Some(Self::Seven),
            _ if ends(&[".rar"]) => Some(Self::Rar),
            _ if ends(&[".tar"]) => Some(Self::Tar),
            _ if ends(&[".tar.gz", ".tgz"]) => Some(Self::TarGz),
            _ => None,
        }
    }
}

/// The name of an archive without its ending: a good name for a folder.
pub fn stem(name: &str) -> &str {
    let small = name.to_ascii_lowercase();
    let end = [".tar.gz", ".tgz", ".tar", ".zip", ".7z", ".rar"].iter().find(|e| small.ends_with(*e));
    let stem = end.map_or(name, |e| &name[..name.len() - e.len()]);
    match part_number(name) {
        Some((start, _)) if start > 0 => &name[..start],
        _ => stem,
    }
}

/// If it is one of the parts of an archive (`name.part2.rar`): where that begins in the name, and the digits.
fn part_number(name: &str) -> Option<(usize, &str)> {
    let small = name.to_ascii_lowercase();
    let start = small.strip_suffix(".rar")?.rfind(".part")?;
    let digits = &name[start + 5..name.len() - 4];
    let is_number = (1..=5).contains(&digits.len()) && digits.bytes().all(|b| b.is_ascii_digit());
    is_number.then_some((start, digits))
}

/// Names of the other files that a `rar` archive can go on in, in their order. `None`: there are no more.
pub fn next_part(first: &str, number: usize) -> Option<String> {
    if let Some((start, digits)) = part_number(first) {
        let next = format!("{:0width$}", number + 1, width = digits.len());
        return Some(format!("{}{next}.rar", &first[..start + 5]));
    }
    // `.rar`, `.r00` to `.r99`, `.s00` and so on.
    let letter = (b'r'..=b'z').nth((number - 1) / 100)? as char;
    Some(format!("{}.{letter}{:02}", &first[..first.len() - 4], (number - 1) % 100))
}

/// The first part of a `rar` archive, of which `name` is one.
pub fn first_part(name: &str) -> String {
    match part_number(name) {
        Some((start, digits)) => format!("{}{:0width$}{}", &name[..start + 5], 1, &name[name.len() - 4..], width = digits.len()),
        None => name.into(),
    }
}

/// A name from an archive, unless it would lead out of the folder.
pub fn clean_name(name: &str) -> Result<String> {
    let not_allowed = || format!("the name {name:?} is not allowed");
    if name.starts_with(['/', '\\']) || name.chars().any(char::is_control) || name.len() > MAX_NAME {
        return Err(not_allowed());
    }
    let mut parts = Vec::new();
    for part in name.split(['/', '\\']) {
        match part {
            "" | "." => {}
            ".." => return Err(not_allowed()),
            part => parts.push(part),
        }
    }
    Ok(parts.join("/"))
}

/// Passes on what a decoder says that is not trusted: only names that lead nowhere else, exactly
/// as much as was announced, and everything in its order.
pub struct Guard<'a> {
    sink: &'a mut dyn Sink,
    /// What is still to come of the entry that is wanted.
    left: Option<u64>,
}

impl<'a> Guard<'a> {
    pub fn new(sink: &'a mut dyn Sink) -> Self {
        Self { sink, left: None }
    }

    /// Whether everything was complete.
    pub fn is_done(&self) -> bool {
        self.left.is_none()
    }
}

impl Sink for Guard<'_> {
    fn begin(&mut self, entry: &Entry) -> Result<bool> {
        let is_fine = self.left.is_none() && !entry.name.is_empty() && clean_name(&entry.name)? == entry.name;
        if !is_fine || (entry.is_folder && entry.size > 0) {
            return Err(DAMAGED.into());
        }
        let wanted = self.sink.begin(entry)?;
        self.left = wanted.then_some(entry.size);
        Ok(wanted)
    }

    fn data(&mut self, part: &[u8]) -> Result<()> {
        self.left = Some(self.left.and_then(|l| l.checked_sub(part.len() as u64)).ok_or(DAMAGED)?);
        self.sink.data(part)
    }

    fn end(&mut self) -> Result<()> {
        if self.left.take() != Some(0) {
            return Err(DAMAGED.into());
        }
        self.sink.end()
    }
}

const DAMAGED: &str = "the archive is damaged";
/// Ends of the messages by which a program knows that it has to ask for a password.
pub const NEEDS_PASSWORD: &str = "needs a password";
pub const WRONG_PASSWORD: &str = "the password is wrong";
/// Not everything tells one from the other.
const WRONG_OR_DAMAGED: &str = "the archive is damaged, or the password is wrong";

/// Whether another password could help after this message.
pub fn is_about_password(message: &str) -> bool {
    [NEEDS_PASSWORD, WRONG_PASSWORD, WRONG_OR_DAMAGED].iter().any(|end| message.ends_with(end))
}

fn number(bytes: &[u8], at: usize, len: usize) -> u64 {
    let bytes = bytes.get(at..at + len).unwrap_or(&[]);
    bytes.iter().rev().fold(0, |n, b| n << 8 | *b as u64)
}

/// Goes through an archive from the start to the end. `password`: empty if there is none.
pub fn read(format: Format, source: &mut dyn Source, password: &str, sink: &mut dyn Sink) -> Result<()> {
    match format {
        Format::Zip => read_zip(source, password, sink),
        Format::Tar => read_tar(&mut Plain { source, at: 0, end: u64::MAX }, sink),
        Format::TarGz => read_tar(&mut Gzip::open(source)?, sink),
        Format::Seven => seven::read(source, password, sink),
        Format::Rar => Err("rar is not read here".into()),
    }
}

/// Bytes that come one after the other.
trait Stream {
    /// `None` at the end.
    fn next(&mut self) -> Result<Option<Vec<u8>>>;

    /// Leaves out the next bytes, if that can be done without reading them.
    fn skip(&mut self, _bytes: u64) -> bool {
        false
    }
}

struct Plain<'a> {
    source: &'a mut dyn Source,
    at: u64,
    end: u64,
}

impl Stream for Box<dyn Stream + '_> {
    fn next(&mut self) -> Result<Option<Vec<u8>>> {
        (**self).next()
    }
}

impl Stream for Plain<'_> {
    fn next(&mut self) -> Result<Option<Vec<u8>>> {
        if self.at >= self.end {
            return Ok(None);
        }
        let mut part = self.source.read(self.at)?;
        part.truncate((self.end - self.at).min(usize::MAX as u64) as usize);
        self.at += part.len() as u64;
        Ok((!part.is_empty()).then_some(part))
    }

    fn skip(&mut self, bytes: u64) -> bool {
        self.at = self.at.saturating_add(bytes);
        true
    }
}

/// Unpacks what another stream gives.
struct Inflate<S> {
    from: S,
    state: Box<InflateState>,
    input: Vec<u8>,
    used: usize,
    done: bool,
    /// What follows is for somebody else.
    leaves_rest: bool,
}

impl<S: Stream> Inflate<S> {
    fn new(from: S) -> Self {
        let state = InflateState::new_boxed(DataFormat::Raw);
        Self { from, state, input: Vec::new(), used: 0, done: false, leaves_rest: false }
    }
}

impl<S: Stream> Stream for Inflate<S> {
    fn next(&mut self) -> Result<Option<Vec<u8>>> {
        let mut out = alloc::vec![0; PIECE];
        while !self.done {
            let mut ended = false;
            if self.used == self.input.len() {
                match self.from.next()? {
                    Some(input) => (self.input, self.used) = (input, 0),
                    None => ended = true,
                }
            }
            let flush = MZFlush::None;
            let r = miniz_oxide::inflate::stream::inflate(&mut self.state, &self.input[self.used..], &mut out, flush);
            self.used += r.bytes_consumed;
            match r.status {
                Ok(MZStatus::StreamEnd) => self.done = true,
                Ok(_) => {}
                Err(MZError::Buf) if !ended => {}
                Err(_) => return Err(DAMAGED.into()),
            }
            if r.bytes_written > 0 {
                out.truncate(r.bytes_written);
                return Ok(Some(out));
            }
            if ended && !self.done {
                return Err(DAMAGED.into());
            }
        }
        // Whoever gives this may have something to check at the end.
        if !self.leaves_rest {
            while self.from.next()?.is_some() {}
        }
        Ok(None)
    }
}

struct Gzip<'a> {
    inner: Inflate<Plain<'a>>,
    sum: u32,
    size: u32,
}

impl<'a> Gzip<'a> {
    fn open(source: &'a mut dyn Source) -> Result<Self> {
        let mut head = Vec::new();
        let mut at = 0;
        // The name in it can have any length.
        while head.len() < 2 * MAX_NAME {
            let part = source.read(at)?;
            if part.is_empty() {
                break;
            }
            at += part.len() as u64;
            head.extend(part);
        }
        let wrong = || String::from("this is not a gzip file");
        let [0x1F, 0x8B, 8, flags, ..] = head[..] else { return Err(wrong()) };
        let mut start = 10;
        if flags & 4 != 0 {
            start += 2 + number(&head, 10, 2) as usize;
        }
        // Name and comment end with a zero byte.
        for flag in [8, 16] {
            if flags & flag != 0 {
                let rest = head.get(start..).ok_or_else(wrong)?;
                start += rest.iter().position(|b| *b == 0).ok_or_else(wrong)? + 1;
            }
        }
        start += (flags & 2) as usize;
        let plain = Plain { source, at: start as u64, end: u64::MAX };
        Ok(Self { inner: Inflate { leaves_rest: true, ..Inflate::new(plain) }, sum: 0, size: 0 })
    }
}

impl Stream for Gzip<'_> {
    fn next(&mut self) -> Result<Option<Vec<u8>>> {
        if let Some(part) = self.inner.next()? {
            self.sum = crc::extend(self.sum, &part);
            self.size = self.size.wrapping_add(part.len() as u32);
            return Ok(Some(part));
        }
        // The checksum follows.
        let mut tail = self.inner.input[self.inner.used..].to_vec();
        while tail.len() < 8 {
            match self.inner.from.next()? {
                Some(part) => tail.extend(part),
                None => return Err(DAMAGED.into()),
            }
        }
        self.inner.used = self.inner.input.len();
        self.inner.input = tail[..8].to_vec();
        self.inner.used = 0; // For whoever asks again.
        let right = number(&tail, 0, 4) == self.sum as u64 && number(&tail, 4, 4) == self.size as u64;
        if right { Ok(None) } else { Err(DAMAGED.into()) }
    }
}

// --- tar ---

/// Takes pieces of the wanted size from a stream.
struct Reader<'a> {
    from: &'a mut dyn Stream,
    part: Vec<u8>,
    used: usize,
}

impl Reader<'_> {
    /// At most `most` bytes; nothing at the end.
    fn some(&mut self, most: u64) -> Result<&[u8]> {
        while self.used == self.part.len() {
            match self.from.next()? {
                Some(part) => (self.part, self.used) = (part, 0),
                None => return Ok(&[]),
            }
        }
        let start = self.used;
        self.used += (self.part.len() - start).min(most.min(usize::MAX as u64) as usize);
        Ok(&self.part[start..self.used])
    }

    fn block(&mut self) -> Result<Option<[u8; BLOCK]>> {
        let mut block = [0; BLOCK];
        let mut len = 0;
        while len < BLOCK {
            let part = self.some((BLOCK - len) as u64)?;
            if part.is_empty() {
                // Some leave out the empty blocks at the end.
                return if len == 0 { Ok(None) } else { Err(DAMAGED.into()) };
            }
            block[len..len + part.len()].copy_from_slice(part);
            len += part.len();
        }
        Ok(Some(block))
    }

    fn skip(&mut self, mut bytes: u64) -> Result<()> {
        let here = (self.part.len() - self.used) as u64;
        if bytes > here && self.from.skip(bytes - here) {
            self.used = self.part.len();
            return Ok(());
        }
        while bytes > 0 {
            let part = self.some(bytes)?.len() as u64;
            if part == 0 {
                return Err(DAMAGED.into());
            }
            bytes -= part;
        }
        Ok(())
    }

    /// A short content that belongs to the next entry.
    fn text(&mut self, size: u64) -> Result<String> {
        if size > 64 * 1024 {
            return Err(DAMAGED.into());
        }
        let mut all = Vec::new();
        while (all.len() as u64) < size {
            let part = self.some(size - all.len() as u64)?;
            if part.is_empty() {
                return Err(DAMAGED.into());
            }
            all.extend_from_slice(part);
        }
        self.skip(padding(size))?;
        Ok(String::from_utf8_lossy(&all).into_owned())
    }
}

fn padding(size: u64) -> u64 {
    (BLOCK as u64 - size % BLOCK as u64) % BLOCK as u64
}

fn field(block: &[u8], at: usize, len: usize) -> String {
    let bytes = &block[at..at + len];
    let end = bytes.iter().position(|b| *b == 0).unwrap_or(len);
    String::from_utf8_lossy(&bytes[..end]).into_owned()
}

fn octal(block: &[u8], at: usize, len: usize) -> Result<u64> {
    if block[at] & 0x80 != 0 {
        // For large ones: a binary number.
        let first = (block[at] & 0x7F) as u64;
        let mut rest = block[at + 1..at + len].iter();
        return rest.try_fold(first, |n, b| n.checked_mul(256)?.checked_add(*b as u64)).ok_or(DAMAGED.into());
    }
    let text = field(block, at, len);
    let text = text.trim();
    if text.is_empty() { Ok(0) } else { u64::from_str_radix(text, 8).map_err(|_| DAMAGED.into()) }
}

fn tar_sum(block: &[u8; BLOCK]) -> u64 {
    let counted = |(i, b): (usize, &u8)| if (148..156).contains(&i) { 32 } else { *b as u64 };
    block.iter().enumerate().map(counted).sum()
}

fn read_tar(from: &mut dyn Stream, sink: &mut dyn Sink) -> Result<()> {
    let mut r = Reader { from, part: Vec::new(), used: 0 };
    let (mut long_name, mut long_size) = (None, None);
    let mut any = false;
    while let Some(block) = r.block()? {
        if block.iter().all(|b| *b == 0) {
            // What follows is nothing, but the end of the stream may show damage.
            while !r.some(u64::MAX)?.is_empty() {}
            return Ok(());
        }
        if octal(&block, 148, 8)? != tar_sum(&block) {
            return Err(if any { DAMAGED.into() } else { "this is not a tar file".into() });
        }
        any = true;
        let own_size = octal(&block, 124, 12)?;
        match block[156] {
            b'L' => {
                long_name = Some(r.text(own_size)?.trim_end_matches('\0').to_string());
                continue;
            }
            b'x' => {
                for line in r.text(own_size)?.lines() {
                    let value = line.split_once(' ').and_then(|l| l.1.split_once('='));
                    match value {
                        Some(("path", name)) => long_name = Some(name.into()),
                        Some(("size", size)) => long_size = size.parse().ok(),
                        _ => {}
                    }
                }
                continue;
            }
            b'g' | b'K' => {
                r.text(own_size)?;
                continue;
            }
            _ => {}
        }
        let mut name = field(&block, 0, 100);
        let prefix = field(&block, 345, 155);
        if &block[257..262] == b"ustar" && block[262] == 0 && !prefix.is_empty() {
            name = format!("{prefix}/{name}");
        }
        let name = long_name.take().unwrap_or(name);
        let size = long_size.take().unwrap_or(own_size);
        let is_folder = block[156] == b'5' || name.ends_with('/');
        let entry = Entry { name: clean_name(&name)?, size: if is_folder { 0 } else { size }, is_folder };
        // Links and devices are left out, and so is the folder itself.
        let known = matches!(block[156], 0 | b'0' | b'5' | b'7') && !entry.name.is_empty();
        if !known || !sink.begin(&entry)? || is_folder {
            r.skip(size.saturating_add(padding(size)))?;
            if known && is_folder {
                sink.end()?;
            }
            continue;
        }
        let mut left = size;
        while left > 0 {
            let part = r.some(left)?;
            if part.is_empty() {
                return Err(DAMAGED.into());
            }
            left -= part.len() as u64;
            sink.data(part)?;
        }
        sink.end()?;
        r.skip(padding(size))?;
    }
    if any { Ok(()) } else { Err("this is not a tar file".into()) }
}

// --- zip ---

const ZIP_FILE: u32 = 0x0403_4B50;
const ZIP_TABLE: u32 = 0x0201_4B50;
const ZIP_END: u32 = 0x0605_4B50;
const ZIP_SUMS: u32 = 0x0807_4B50;
const LARGE: &str = "archives of this size are not supported";

fn read_part(source: &mut dyn Source, at: u64, len: usize) -> Result<Vec<u8>> {
    let mut all = Vec::new();
    while all.len() < len {
        let part = source.read(at + all.len() as u64)?;
        if part.is_empty() {
            return Err(DAMAGED.into());
        }
        all.extend(part);
    }
    all.truncate(len);
    Ok(all)
}

fn read_zip(source: &mut dyn Source, password: &str, sink: &mut dyn Sink) -> Result<()> {
    // The table is described at the end, before a comment.
    let size = source.size();
    let tail = read_part(source, size.saturating_sub(65_557), size.min(65_557) as usize)?;
    let ends = |i: &usize| number(&tail, *i, 4) == ZIP_END as u64;
    let end = (0..tail.len().saturating_sub(21)).rev().find(ends).ok_or("this is not a zip file")?;
    let (count, length, start) = (number(&tail, end + 10, 2), number(&tail, end + 12, 4), number(&tail, end + 16, 4));
    if count == 0xFFFF || start == 0xFFFF_FFFF || length > MAX_TABLE {
        return Err(LARGE.into());
    }
    let table = read_part(source, start, length as usize)?;
    let mut at = 0;
    for _ in 0..count {
        if number(&table, at, 4) != ZIP_TABLE as u64 || table.len() < at + 46 {
            return Err(DAMAGED.into());
        }
        let n = |offset, len| number(&table, at + offset, len);
        let (flags, mut method, mut sum) = (n(8, 2), n(10, 2), Some(n(16, 4) as u32));
        let (packed, size, place) = (n(20, 4), n(24, 4), n(42, 4));
        // With this flag the sum was not known yet when the file was begun.
        let check = if flags & 8 != 0 { n(12, 2) >> 8 } else { n(16, 4) >> 24 };
        let (name_len, more) = (n(28, 2) as usize, n(30, 2) as usize + n(32, 2) as usize);
        let name = table.get(at + 46..at + 46 + name_len).ok_or(DAMAGED)?;
        let name = String::from_utf8_lossy(name).into_owned();
        let extra = at + 46 + name_len..at + 46 + name_len + n(30, 2) as usize;
        let extra = table.get(extra).ok_or(DAMAGED)?;
        at += 46 + name_len + more;
        if [packed, size, place].contains(&0xFFFF_FFFF) {
            return Err(LARGE.into());
        }
        let is_folder = name.ends_with(['/', '\\']);
        let entry = Entry { name: clean_name(&name)?, size, is_folder };
        if entry.name.is_empty() {
            continue;
        }
        if !sink.begin(&entry)? {
            continue;
        }
        if is_folder {
            sink.end()?;
            continue;
        }
        let is_secret = flags & 1 != 0;
        if is_secret && password.is_empty() {
            return Err(format!("{name} {NEEDS_PASSWORD}"));
        }
        let head = read_part(source, place, 30)?;
        if number(&head, 0, 4) != ZIP_FILE as u64 {
            return Err(DAMAGED.into());
        }
        let begin = place + 30 + number(&head, 26, 2) + number(&head, 28, 2);
        let mut plain = Plain { source, at: begin, end: begin + packed };
        let unknown = || Err(format!("{name} is packed in a way that is not supported"));
        let own: Box<dyn Stream + '_> = if !is_secret {
            Box::new(plain)
        } else if method == 99 {
            let Some(aes) = secret::ZipAes::find(extra) else { return unknown() };
            method = aes.method;
            if aes.has_no_sum {
                sum = None;
            }
            Box::new(aes.open(plain, password)?)
        } else if flags & (1 << 6 | 1 << 13) != 0 {
            return unknown();
        } else {
            Box::new(secret::ZipOld::open(&mut plain, password, check as u8)?.of(plain))
        };
        let mut stream: Box<dyn Stream + '_> = match method {
            0 => own,
            8 => Box::new(Inflate::new(own)),
            _ => return unknown(),
        };
        let damaged = || Err(if is_secret { WRONG_OR_DAMAGED } else { DAMAGED }.into());
        let (mut got, mut own_sum) = (0u64, 0);
        loop {
            let part = match stream.next() {
                Err(e) if e == DAMAGED => return damaged(),
                part => part?,
            };
            let Some(part) = part else { break };
            got += part.len() as u64;
            if got > size {
                return damaged(); // It could go on forever.
            }
            own_sum = crc::extend(own_sum, &part);
            sink.data(&part)?;
        }
        if got != size || sum.is_some_and(|s| s != own_sum) {
            return damaged();
        }
        sink.end()?;
    }
    Ok(())
}

// --- Making them ---

/// Where an archive is written to, piece by piece.
pub trait Output {
    fn write(&mut self, part: &[u8]) -> Result<()>;
}

struct Deflate {
    state: Box<CompressorOxide>,
}

impl Deflate {
    fn new() -> Self {
        // Without the head and tail of zlib.
        let flags = create_comp_flags_from_zip_params(LEVEL, -15, 0);
        Self { state: Box::new(CompressorOxide::new(flags)) }
    }

    /// Returns how much was written. `last`: nothing follows.
    fn write(&mut self, mut data: &[u8], last: bool, out: &mut dyn Output) -> Result<u64> {
        let mut buf = alloc::vec![0; PIECE];
        let mut total = 0;
        let flush = if last { MZFlush::Finish } else { MZFlush::None };
        loop {
            let r = miniz_oxide::deflate::stream::deflate(&mut self.state, data, &mut buf, flush);
            data = &data[r.bytes_consumed..];
            out.write(&buf[..r.bytes_written])?;
            total += r.bytes_written as u64;
            match r.status {
                Ok(MZStatus::StreamEnd) => return Ok(total),
                Ok(_) if !last && data.is_empty() && r.bytes_written < buf.len() => return Ok(total),
                Ok(_) => {}
                Err(MZError::Buf) if !last => return Ok(total),
                Err(_) => return Err("cannot pack this".into()),
            }
        }
    }
}

struct Packed {
    name: String,
    is_folder: bool,
    sum: u32,
    packed: u64,
    size: u64,
    place: u64,
    time: u32,
}

/// The file that is being added.
struct Open {
    deflate: Option<Deflate>,
    file: Packed,
}

/// Makes an archive. Files are added one after the other: [`Self::begin`],
/// [`Self::data`] as often as needed, [`Self::end`].
pub struct Writer<'a> {
    out: Counted<'a>,
    format: Format,
    /// Of a `zip`.
    table: Vec<Packed>,
    open: Option<Open>,
    /// Of a `tar.gz`: everything goes through this.
    gzip: Option<(Deflate, u32, u64)>,
}

struct Counted<'a> {
    out: &'a mut dyn Output,
    len: u64,
}

impl Output for Counted<'_> {
    fn write(&mut self, part: &[u8]) -> Result<()> {
        self.len += part.len() as u64;
        self.out.write(part)
    }
}

/// Date and time as in `zip` files, from seconds since 1970.
fn dos_time(unix: u64) -> u32 {
    let (days, seconds) = (unix / 86_400, unix % 86_400);
    // Counted from March, so that February comes last.
    let z = days + 719_468;
    let era = z / 146_097;
    let day_of_era = z % 146_097;
    let year = (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year + year / 4 - year / 100);
    let m = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * m + 2) / 5 + 1;
    let month = if m < 10 { m + 3 } else { m - 9 };
    let year = year + era * 400 + (month <= 2) as u64;
    if !(1980..2108).contains(&year) {
        return 1 << 21 | 1 << 16; // The first day there is.
    }
    let time = (seconds / 3600) << 11 | (seconds / 60 % 60) << 5 | seconds % 60 / 2;
    ((year - 1980) << 25 | month << 21 | day << 16 | time) as u32
}

impl Packed {
    /// The part of the head that is in both places. Sizes are not known in the first.
    fn head(&self, known: bool) -> Vec<u8> {
        let mut head = Vec::new();
        let method: u16 = if self.is_folder { 0 } else { 8 };
        // Names are UTF-8; the sizes follow after the content.
        let flags: u16 = 1 << 11 | if self.is_folder { 0 } else { 1 << 3 };
        for n in [20, flags, method] {
            head.extend(n.to_le_bytes());
        }
        head.extend(self.time.to_le_bytes());
        let numbers = if known { [self.sum, self.packed as u32, self.size as u32] } else { [0; 3] };
        numbers.iter().for_each(|n| head.extend(n.to_le_bytes()));
        head.extend((self.name.len() as u16).to_le_bytes());
        head.extend(0u16.to_le_bytes());
        head
    }
}

impl<'a> Writer<'a> {
    pub fn new(format: Format, out: &'a mut dyn Output, time: u64) -> Result<Self> {
        if matches!(format, Format::Seven | Format::Rar) {
            return Err("7z and rar archives can be opened, but not made".into());
        }
        let mut out = Counted { out, len: 0 };
        let mut gzip = None;
        if format == Format::TarGz {
            let [a, b, c, d] = (time as u32).to_le_bytes();
            out.write(&[0x1F, 0x8B, 8, 0, a, b, c, d, 0, 255])?;
            gzip = Some((Deflate::new(), 0, 0));
        }
        Ok(Self { out, format, table: Vec::new(), open: None, gzip })
    }

    /// For a `tar`, `size` has to be what is really added. A folder has no data and no
    /// [`Self::end`].
    pub fn begin(&mut self, entry: &Entry, time: u64) -> Result<()> {
        let mut name = entry.name.clone();
        if entry.is_folder {
            name.push('/');
        }
        let file = Packed {
            name,
            is_folder: entry.is_folder,
            sum: 0,
            packed: 0,
            size: 0,
            place: self.out.len,
            time: dos_time(time),
        };
        match self.format {
            Format::Zip => {
                self.out.write(&ZIP_FILE.to_le_bytes())?;
                self.out.write(&file.head(false))?;
                self.out.write(file.name.as_bytes())?;
            }
            _ => self.tar_head(&file.name, entry, time)?,
        }
        if entry.is_folder {
            self.table.push(file);
        } else {
            let deflate = (self.format == Format::Zip).then(Deflate::new);
            self.open = Some(Open { deflate, file });
        }
        Ok(())
    }

    fn tar_head(&mut self, name: &str, entry: &Entry, time: u64) -> Result<()> {
        if name.len() > 100 {
            // As GNU does it: the name comes first, as the content of another entry.
            let len = name.len() as u64 + 1;
            self.tar_block(b"././@LongLink", len, b'L', time)?;
            let mut text = name.as_bytes().to_vec();
            text.resize((len + padding(len)) as usize, 0);
            self.tar(&text)?;
        }
        self.tar_block(name.as_bytes(), entry.size, if entry.is_folder { b'5' } else { b'0' }, time)
    }

    fn tar_block(&mut self, name: &[u8], size: u64, kind: u8, time: u64) -> Result<()> {
        let mut block = [0; BLOCK];
        let len = name.len().min(100);
        block[..len].copy_from_slice(&name[..len]);
        let mode = if kind == b'5' { "0000755" } else { "0000644" };
        block[100..107].copy_from_slice(mode.as_bytes());
        block[108..115].copy_from_slice(b"0000000");
        block[116..123].copy_from_slice(b"0000000");
        if size < 1 << 33 {
            block[124..135].copy_from_slice(format!("{size:011o}").as_bytes());
        } else {
            block[124] = 0x80;
            block[128..136].copy_from_slice(&size.to_be_bytes());
        }
        block[136..147].copy_from_slice(format!("{:011o}", time.min(0o77777777777)).as_bytes());
        block[156] = kind;
        block[257..265].copy_from_slice(b"ustar\x0000");
        let sum = format!("{:06o}\0 ", tar_sum(&block));
        block[148..156].copy_from_slice(sum.as_bytes());
        self.tar(&block)
    }

    fn tar(&mut self, data: &[u8]) -> Result<()> {
        match &mut self.gzip {
            Some((deflate, sum, size)) => {
                *sum = crc::extend(*sum, data);
                *size += data.len() as u64;
                deflate.write(data, false, &mut self.out).map(drop)
            }
            None => self.out.write(data),
        }
    }

    pub fn data(&mut self, part: &[u8]) -> Result<()> {
        let Some(open) = &mut self.open else { return Ok(()) };
        open.file.size += part.len() as u64;
        match &mut open.deflate {
            Some(deflate) => {
                open.file.sum = crc::extend(open.file.sum, part);
                open.file.packed += deflate.write(part, false, &mut self.out)?;
                Ok(())
            }
            None => self.tar(part),
        }
    }

    pub fn end(&mut self) -> Result<()> {
        let Some(mut open) = self.open.take() else { return Ok(()) };
        match &mut open.deflate {
            Some(deflate) => {
                let file = &mut open.file;
                file.packed += deflate.write(&[], true, &mut self.out)?;
                if file.size.max(file.packed).max(self.out.len) >= u32::MAX as u64 {
                    return Err(LARGE.into());
                }
                self.out.write(&ZIP_SUMS.to_le_bytes())?;
                for n in [file.sum, file.packed as u32, file.size as u32] {
                    self.out.write(&n.to_le_bytes())?;
                }
                self.table.push(open.file);
                Ok(())
            }
            None => {
                let rest = padding(open.file.size) as usize;
                self.tar(&[0; BLOCK][..rest])
            }
        }
    }

    pub fn finish(mut self) -> Result<()> {
        if self.format != Format::Zip {
            self.tar(&[0; 2 * BLOCK])?;
            if let Some((mut deflate, sum, size)) = self.gzip.take() {
                deflate.write(&[], true, &mut self.out)?;
                self.out.write(&sum.to_le_bytes())?;
                self.out.write(&(size as u32).to_le_bytes())?;
            }
            return Ok(());
        }
        let start = self.out.len;
        if self.table.len() >= 0xFFFF {
            return Err("too many files for a zip archive".into());
        }
        for file in &self.table {
            self.out.write(&ZIP_TABLE.to_le_bytes())?;
            // Made on something like Unix, which tells what the attributes mean.
            self.out.write(&[20, 3])?;
            self.out.write(&file.head(true))?;
            self.out.write(&[0; 6])?;
            let mode: u32 = if file.is_folder { 0o40755 << 16 | 0x10 } else { 0o100644 << 16 };
            self.out.write(&mode.to_le_bytes())?;
            self.out.write(&(file.place as u32).to_le_bytes())?;
            self.out.write(file.name.as_bytes())?;
        }
        let length = self.out.len - start;
        let count = (self.table.len() as u16).to_le_bytes();
        self.out.write(&ZIP_END.to_le_bytes())?;
        self.out.write(&[0; 4])?;
        self.out.write(&count)?;
        self.out.write(&count)?;
        self.out.write(&(length as u32).to_le_bytes())?;
        self.out.write(&(start as u32).to_le_bytes())?;
        self.out.write(&[0; 2])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;
    use std::vec;

    struct Bytes(Vec<u8>, usize);

    impl Source for Bytes {
        fn size(&self) -> u64 {
            self.0.len() as u64
        }
        fn read(&mut self, at: u64) -> Result<Vec<u8>> {
            let start = (at as usize).min(self.0.len());
            Ok(self.0[start..(start + self.1).min(self.0.len())].to_vec())
        }
    }

    impl Output for Vec<u8> {
        fn write(&mut self, part: &[u8]) -> Result<()> {
            self.extend_from_slice(part);
            Ok(())
        }
    }

    #[derive(Default)]
    struct All {
        files: Vec<(Entry, Vec<u8>)>,
        only: Option<&'static str>,
        ended: usize,
    }

    impl Sink for All {
        fn begin(&mut self, entry: &Entry) -> Result<bool> {
            let wanted = self.only.is_none_or(|o| o == entry.name);
            if wanted {
                self.files.push((entry.clone(), Vec::new()));
            }
            Ok(wanted)
        }
        fn data(&mut self, part: &[u8]) -> Result<()> {
            self.files.last_mut().unwrap().1.extend_from_slice(part);
            Ok(())
        }
        fn end(&mut self) -> Result<()> {
            self.ended += 1;
            Ok(())
        }
    }

    fn unpack(format: Format, data: &[u8]) -> Result<Vec<(Entry, Vec<u8>)>> {
        unpack_secret(format, data, "")
    }

    fn unpack_secret(format: Format, data: &[u8], password: &str) -> Result<Vec<(Entry, Vec<u8>)>> {
        let mut all = All::default();
        read(format, &mut Bytes(data.to_vec(), 1000), password, &mut all)?;
        assert_eq!(all.ended, all.files.len());
        Ok(all.files)
    }

    fn noise(len: usize) -> Vec<u8> {
        let mut n = 1u64;
        let next = |_| {
            n = n.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (n >> 40) as u8
        };
        (0..len).map(next).collect()
    }

    fn samples() -> Vec<(Entry, Vec<u8>)> {
        let entry = |name: &str, data: Vec<u8>, is_folder| (Entry { name: name.into(), size: data.len() as u64, is_folder }, data);
        let long = format!("{}/{}.txt", "folder".repeat(12), "name".repeat(20));
        vec![
            entry("a", vec![], true),
            entry("a/empty", vec![], false),
            entry("a/नमस्ते.txt", b"hello hello hello hello".to_vec(), false),
            entry("noise", noise(300_000), false),
            entry("zeros", vec![0; 1_000_000], false),
            entry("b", vec![7; 512], false),
            entry(&long, b"x".to_vec(), false),
        ]
    }

    fn pack(format: Format) -> Vec<u8> {
        let mut out = Vec::new();
        let mut w = Writer::new(format, &mut out, 1_798_000_000).unwrap();
        for (entry, data) in samples() {
            w.begin(&entry, 1_798_000_000).unwrap();
            if !entry.is_folder {
                data.chunks(4096).for_each(|c| w.data(c).unwrap());
                w.end().unwrap();
            }
        }
        w.finish().unwrap();
        out
    }

    #[test]
    fn parts_of_rar_archives_have_names() {
        assert_eq!(next_part("a.part1.rar", 1).unwrap(), "a.part2.rar");
        assert_eq!(next_part("a.part1.rar", 9).unwrap(), "a.part10.rar");
        assert_eq!(next_part("a.Part001.rar", 9).unwrap(), "a.Part010.rar");
        assert_eq!(next_part("a.rar", 1).unwrap(), "a.r00");
        assert_eq!(next_part("a.rar", 101).unwrap(), "a.s00");
        assert_eq!(next_part("a.rar", 901), None);
        assert_eq!(first_part("a.part03.rar"), "a.part01.rar");
        assert_eq!((first_part("a.party.rar"), first_part("a.rar")), ("a.party.rar".into(), "a.rar".into()));
        assert_eq!((stem("a.part03.rar"), stem("a.part.rar"), stem("b.RAR"), stem("é.part1.rar")), ("a", "a.part", "b", "é"));
        assert_eq!(Format::of("x.RAR"), Some(Format::Rar));
    }

    #[test]
    fn a_guard_lets_only_through_what_is_right() {
        struct Yes;
        impl Sink for Yes {
            fn begin(&mut self, _: &Entry) -> Result<bool> {
                Ok(true)
            }
            fn data(&mut self, _: &[u8]) -> Result<()> {
                Ok(())
            }
            fn end(&mut self) -> Result<()> {
                Ok(())
            }
        }
        let entry = |name: &str, size| Entry { name: name.into(), size, is_folder: false };
        let mut sink = Yes;
        for name in ["", "../x", "/x", "a//b", "a/./b", "a/../b", "a\\b"] {
            assert!(Guard::new(&mut sink).begin(&entry(name, 1)).is_err(), "{name}");
        }
        let mut guard = Guard::new(&mut sink);
        assert!(guard.data(&[]).is_err() && guard.end().is_err());
        assert!(guard.begin(&entry("a/b", 3)).unwrap() && !guard.is_done());
        assert!(guard.data(&[1, 2]).is_ok() && guard.begin(&entry("c", 1)).is_err());
        assert!(guard.data(&[1]).is_ok() && guard.end().is_ok() && guard.is_done());
        guard.begin(&entry("d", 1)).unwrap();
        assert!(guard.data(&[1, 2]).is_err());
        let mut guard = Guard::new(&mut sink);
        guard.begin(&entry("d", 1)).unwrap();
        assert!(guard.end().is_err());
    }

    #[test]
    fn packs_and_unpacks() {
        for format in [Format::Zip, Format::Tar, Format::TarGz] {
            let packed = pack(format);
            assert_eq!(unpack(format, &packed).unwrap(), samples(), "{format:?}");
            assert_eq!(packed.len() < 400_000, format != Format::Tar);
            let mut one = All { only: Some("b"), ..All::default() };
            read(format, &mut Bytes(packed, 777), "", &mut one).unwrap();
            assert_eq!(one.files.len(), 1);
            assert_eq!(one.files[0].1, [7; 512]);
        }
    }

    /// The tools of this computer must understand them, and the other way round.
    #[test]
    fn fits_to_other_programs() {
        let folder = std::env::temp_dir().join(format!("vayra-archive-{}", std::process::id()));
        std::fs::create_dir_all(folder.join("in/sub")).unwrap();
        std::fs::write(folder.join("in/sub/noise"), noise(100_000)).unwrap();
        std::fs::write(folder.join("in/text"), "text ".repeat(1000)).unwrap();
        let run = |program: &str, args: &[&str]| {
            Command::new(program).args(args).current_dir(&folder).env("COPYFILE_DISABLE", "1").output().ok().map(|o| o.status.success())
        };
        for (name, format, check) in [
            ("a.zip", Format::Zip, ["unzip", "-tq"]),
            ("a.tar", Format::Tar, ["tar", "-tf"]),
            ("a.tgz", Format::TarGz, ["tar", "-tzf"]),
        ] {
            std::fs::write(folder.join(name), pack(format)).unwrap();
            assert_ne!(run(check[0], &[check[1], name]), Some(false), "{name}");
        }
        for (name, format, program, args) in [
            ("b.zip", Format::Zip, "zip", &["-qr", "b.zip", "in"][..]),
            ("b.tar", Format::Tar, "tar", &["-cf", "b.tar", "in"]),
            ("b.tgz", Format::TarGz, "tar", &["-czf", "b.tgz", "in"]),
        ] {
            if run(program, args) != Some(true) {
                continue; // It is not installed.
            }
            let mut files = unpack(format, &std::fs::read(folder.join(name)).unwrap()).unwrap();
            files.retain(|f| !f.0.is_folder);
            files.sort_by(|a, b| a.0.name.cmp(&b.0.name));
            let names: Vec<&str> = files.iter().map(|f| f.0.name.as_str()).collect();
            assert_eq!(names, ["in/sub/noise", "in/text"], "{name}");
            assert_eq!(files[0].1, noise(100_000));
        }
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn damage_is_noticed_and_harmless() {
        assert_eq!(clean_name("./a//b/").unwrap(), "a/b");
        for name in ["/etc", "../a", "a/../../b", "a\\..\\b", "\\a", "a\nb"] {
            assert!(clean_name(name).is_err(), "{name}");
        }
        for format in [Format::Zip, Format::TarGz] {
            let mut packed = pack(format);
            let middle = packed.len() / 3;
            packed[middle] ^= 0x10;
            assert!(unpack(format, &packed).is_err());
        }
        for format in [Format::Zip, Format::Tar, Format::TarGz] {
            assert!(unpack(format, b"").is_err() && unpack(format, b"no archive at all").is_err());
            let packed = pack(format);
            assert!(unpack(format, &packed[..packed.len() / 2]).is_err());
        }
        // Whatever is in it, it must not crash.
        let mut small = Vec::new();
        let mut w = Writer::new(Format::Zip, &mut small, 0).unwrap();
        w.begin(&Entry { name: "a".into(), size: 3, is_folder: false }, 0).unwrap();
        w.data(b"abc").unwrap();
        w.end().unwrap();
        w.finish().unwrap();
        for (i, random) in noise(small.len() * 20).into_iter().enumerate() {
            let mut bad = small.clone();
            let at = i % bad.len();
            bad[at] = random;
            let _ = unpack(Format::Zip, &bad);
            let mut bad = pack_small_tar();
            bad[i % 512] = random;
            let _ = unpack(Format::Tar, &bad);
        }
    }

    fn pack_small_tar() -> Vec<u8> {
        let mut out = Vec::new();
        let mut w = Writer::new(Format::Tar, &mut out, 0).unwrap();
        w.begin(&Entry { name: "a".into(), size: 3, is_folder: false }, 0).unwrap();
        w.data(b"abc").unwrap();
        w.end().unwrap();
        w.finish().unwrap();
        out
    }

    macro_rules! samples {
        ($($name:literal)*) => { [$(($name, &include_bytes!(concat!("samples/", $name))[..])),*] };
    }
    const PASSWORD: &str = "Schl\u{FC}ssel";

    /// What is in all samples: the content of each file, sorted by name.
    fn expected() -> [(&'static str, Vec<u8>); 3] {
        let jump = |i: i32| [&[0xE8][..], &(0x4000 - i * 8).rem_euclid(1 << 20).to_le_bytes(), &[0x90, 0x8B]].concat();
        let text = (0..500).map(|i| format!("line {i}\n")).collect::<String>();
        [("code", (0..600).flat_map(jump).collect()), ("empty", vec![]), ("sub/नमस्ते.txt", text.into_bytes())]
    }

    fn check(name: &str, files: Vec<(Entry, Vec<u8>)>) {
        let mut files: Vec<_> = files.into_iter().filter(|f| !f.0.is_folder).collect();
        files.sort_by(|a, b| a.0.name.cmp(&b.0.name));
        assert_eq!(files.len(), 3, "{name}");
        for ((entry, data), (own_name, own)) in files.iter().zip(expected()) {
            assert_eq!(entry.name, format!("in/{own_name}"), "{name}");
            assert!(*data == own && entry.size == own.len() as u64, "{name}: {own_name}");
        }
    }

    #[test]
    fn opens_7z_files() {
        for (name, data) in samples!["lzma2-x86.7z" "lzma.7z" "delta.7z" "deflate.7z" "copy.7z" "plain.7z" "bsd.7z"] {
            let files = unpack(Format::Seven, data).unwrap();
            assert!(files.iter().any(|f| f.0.is_folder && f.0.name == "in/void"), "{name}");
            check(name, files);
            // The last one, without the others of its folder.
            let mut one = All { only: Some("in/sub/नमस्ते.txt"), ..All::default() };
            read(Format::Seven, &mut Bytes(data.to_vec(), 99), "", &mut one).unwrap();
            assert_eq!(one.files[0].1, expected()[2].1);
        }
        let [(_, zstd)] = samples!["zstd.7z"];
        assert!(unpack(Format::Seven, zstd).unwrap_err().ends_with("not supported"));
        assert!(unpack(Format::Seven, b"no archive").unwrap_err().ends_with("not a 7z file"));
    }

    #[test]
    fn opens_archives_with_passwords() {
        for (name, data) in samples!["old.zip" "aes128.zip" "aes192.zip" "aes256.zip" "secret.7z" "secret-names.7z"] {
            let format = Format::of(name).unwrap();
            let password = if name == "old.zip" { "open sesame" } else { PASSWORD };
            check(name, unpack_secret(format, data, password).unwrap());
            let missing = unpack(format, data).unwrap_err();
            assert!(missing.ends_with(NEEDS_PASSWORD) && is_about_password(&missing), "{name}: {missing}");
            for wrong in ["x", "schl\u{FC}ssel", "Schl\u{FC}ssel "] {
                let wrong = unpack_secret(format, data, wrong).unwrap_err();
                assert!(is_about_password(&wrong), "{name}: {wrong}");
            }
            // The names can be seen by everybody, unless they are secret as well.
            let mut names = All { only: Some(""), ..All::default() };
            let seen = read(format, &mut Bytes(data.to_vec(), 500), "", &mut names);
            assert_eq!(seen.is_ok(), name != "secret-names.7z", "{name}");
        }
    }

    /// 7-Zip packs programs like this: jumps are kept apart from the rest.
    #[test]
    fn opens_7z_with_four_streams() {
        use lzma_rust2::filter::bcj2::{Bcj2Options, Bcj2Writer};
        use lzma_rust2::Write;
        let code = &expected()[0].1;
        let mut w = Bcj2Writer::new([const { Vec::new() }; 4], &Bcj2Options::default()).unwrap();
        w.write_all(code).unwrap();
        let parts = w.finish().unwrap();
        let number = |n: usize| [0xC0, n as u8, (n >> 8) as u8];
        let mut table = vec![1, 4, 6, 0, 4, 9];
        parts.iter().for_each(|p| table.extend(number(p.len())));
        table.extend([0, 7, 0x0B, 1, 0, 1, 0x14, 3, 3, 1, 0x1B, 4, 1, 0, 1, 2, 3, 0x0C]);
        table.extend(number(code.len()));
        table.extend([0x0A, 1]);
        table.extend(crc::crc32(code).to_le_bytes());
        table.extend([0, 0, 5, 1, 0x11, 5, 0, b'a', 0, 0, 0, 0, 0]);
        let files = unpack(Format::Seven, &seven(&parts.concat(), &table)).unwrap();
        assert!(files.len() == 1 && files[0].0.name == "a" && files[0].1 == *code);
        // Parts of the table that come again and again would fill the memory.
        assert!(unpack(Format::Seven, &seven(&[], &[1, 4, 8, 0, 0, 0])).is_ok());
        assert!(unpack(Format::Seven, &seven(&[], &[1, 4, 8, 0, 8, 0, 0, 0])).is_err());
    }

    fn seven(packed: &[u8], table: &[u8]) -> Vec<u8> {
        let mut head = (packed.len() as u64).to_le_bytes().to_vec();
        head.extend((table.len() as u64).to_le_bytes());
        head.extend(crc::crc32(table).to_le_bytes());
        let sum = crc::crc32(&head).to_le_bytes();
        [b"7z\xBC\xAF\x27\x1C\0\x04", &sum[..], &head, packed, table].concat()
    }

    /// Whatever is in it: no crash, no endless work, and nothing wrong that looks right.
    #[test]
    fn damaged_7z_files_are_harmless() {
        let all = samples!["lzma2-x86.7z" "lzma.7z" "delta.7z" "deflate.7z" "plain.7z" "bsd.7z" "old.zip" "aes256.zip"];
        let mut random = noise(1 << 20).into_iter().cycle();
        for (name, data) in all {
            let format = Format::of(name).unwrap();
            // The table of this one is not packed, so that every byte of it matters.
            for i in 0..if name == "plain.7z" { 20_000 } else { 400 } {
                let mut bad = data.to_vec();
                let at = random.next().unwrap() as usize * 256 + random.next().unwrap() as usize;
                let at = at % bad.len();
                bad[at] ^= random.next().unwrap() | 1;
                if format == Format::Seven {
                    if i % 8 == 0 {
                        bad.truncate(at);
                    }
                    // As somebody would do it who wants to do harm: with right sums.
                    repair(&mut bad);
                }
                let _ = unpack_secret(format, &bad, if name == "old.zip" { "open sesame" } else { PASSWORD });
            }
        }
    }

    fn repair(data: &mut [u8]) {
        if data.len() < 32 {
            return;
        }
        let (at, size) = (number(data, 12, 8) as usize, number(data, 20, 8) as usize);
        let table = 32usize.checked_add(at).and_then(|at| data.get(at..at.checked_add(size)?));
        if let Some(sum) = table.map(crc::crc32) {
            data[28..32].copy_from_slice(&sum.to_le_bytes());
        }
        let sum = crc::crc32(&data[12..32]);
        data[8..12].copy_from_slice(&sum.to_le_bytes());
    }

    #[test]
    fn dates() {
        assert_eq!(dos_time(951_827_696), (20 << 25) | (2 << 21) | (29 << 16) | (12 << 11) | (34 << 5) | 28);
        assert_eq!(dos_time(0), 1 << 21 | 1 << 16);
        assert_eq!((Format::of("A.TAR.GZ"), stem("A.TAR.GZ"), Format::of("a.gz")), (Some(Format::TarGz), "A", None));
    }
}
