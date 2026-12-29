//! Reads `7z`. The files are packed together in "folders": each is the result of a few steps
//! (packing, a filter for programs, encryption), which are undone one after the other here.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;

use lzma_rust2::filter::{bcj::BcjReader, bcj2::Bcj2Reader, delta::DeltaReader};
use lzma_rust2::{Error, Lzma2Reader, LzmaReader, Read};
use new_os_hal::crc;

use crate::secret::{Chain, SevenKey};
use crate::*;

const MAGIC: &[u8] = b"7z\xBC\xAF\x27\x1C";
const HEAD: usize = 32;
/// Steps of a folder; 7-Zip itself allows not many more.
const MAX_STEPS: usize = 8;
const UNKNOWN: &str = "this archive is packed in a way that is not supported";
/// Rounds for making keys, all together; 7-Zip needs a 64th of it.
const MAX_WORK: u64 = 1 << 25;
const NO_MEMORY: &str = "there is not enough memory to unpack this";

// --- The table of contents ---

struct Table<'a>(&'a [u8]);

impl<'a> Table<'a> {
    fn take(&mut self, len: u64) -> Result<&'a [u8]> {
        if len > self.0.len() as u64 {
            return Err(DAMAGED.into());
        }
        let (part, rest) = self.0.split_at(len as usize);
        self.0 = rest;
        Ok(part)
    }

    fn byte(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }

    /// The first bits of the first byte tell how many more bytes there are.
    fn number(&mut self) -> Result<u64> {
        let first = self.byte()?;
        let more = first.leading_ones() as usize;
        let low = number(self.take(more as u64)?, 0, more);
        let high = if more < 7 { (first & (0x7F >> more)) as u64 } else { 0 };
        Ok(high << (8 * more).min(63) | low)
    }

    /// How many of something there are: not more than `most`.
    fn count(&mut self, most: usize) -> Result<usize> {
        let n = self.number()?;
        if n > most as u64 { Err(DAMAGED.into()) } else { Ok(n as usize) }
    }

    fn bits(&mut self, count: usize) -> Result<Vec<bool>> {
        let bytes = self.take(count.div_ceil(8) as u64)?;
        Ok((0..count).map(|i| bytes[i / 8] & 0x80 >> (i % 8) != 0).collect())
    }

    fn sums(&mut self, count: usize) -> Result<Vec<Option<u32>>> {
        let known = match self.byte()? {
            0 => self.bits(count)?,
            _ if count > self.0.len() / 4 => return Err(DAMAGED.into()),
            _ => alloc::vec![true; count],
        };
        let sum = |known: bool| known.then(|| self.take(4).map(|b| number(b, 0, 4) as u32)).transpose();
        known.into_iter().map(sum).collect()
    }

    fn expect(&mut self, id: u8) -> Result<()> {
        if self.byte()? == id { Ok(()) } else { Err(DAMAGED.into()) }
    }
}

struct Step {
    method: u64,
    info: Vec<u8>,
    /// Number of the first input, and how many there are.
    inputs: (usize, usize),
    size: u64,
}

#[derive(Clone, Copy)]
enum Input {
    /// What this step gives.
    Step(usize),
    /// This part of the packed data.
    Packed(usize),
}

struct Folder {
    steps: Vec<Step>,
    inputs: Vec<Input>,
    /// The step that gives the files.
    last: usize,
    /// Where the packed parts are: start and end.
    packed: Vec<(u64, u64)>,
    sum: Option<u32>,
    /// Sizes and sums of the files.
    files: Vec<(u64, Option<u32>)>,
}

impl Folder {
    fn parse(t: &mut Table) -> Result<Self> {
        let count = t.count(MAX_STEPS)?;
        let mut steps = Vec::new();
        let mut inputs = 0;
        for _ in 0..count {
            let flags = t.byte()?;
            let id = t.take((flags & 15) as u64)?;
            if id.len() > 8 || flags & 0xC0 != 0 {
                return Err(UNKNOWN.into());
            }
            let method = id.iter().fold(0, |n, b| n << 8 | *b as u64);
            let (mut own, mut outputs) = (1, 1);
            if flags & 0x10 != 0 {
                (own, outputs) = (t.count(4)?, t.count(4)?);
            }
            if outputs != 1 || own == 0 {
                return Err(UNKNOWN.into());
            }
            let len = if flags & 0x20 != 0 { t.number()? } else { 0 };
            let info = t.take(len)?.to_vec();
            steps.push(Step { method, info, inputs: (inputs, own), size: 0 });
            inputs += own;
        }
        if count == 0 || inputs + 1 < count {
            return Err(DAMAGED.into());
        }
        let mut from: Vec<Option<Input>> = alloc::vec![None; inputs];
        let mut used = alloc::vec![false; count];
        for _ in 1..count {
            let (input, step) = (t.number()? as usize, t.number()? as usize);
            let free = from.get_mut(input).filter(|f| f.is_none()).ok_or(DAMAGED)?;
            let step_used = used.get_mut(step).filter(|u| !**u).ok_or(DAMAGED)?;
            (*free, *step_used) = (Some(Input::Step(step)), true);
        }
        let packed = inputs + 1 - count;
        for part in 0..packed {
            let input = match packed {
                1 => from.iter().position(Option::is_none).ok_or(DAMAGED)?,
                _ => t.number()? as usize,
            };
            *from.get_mut(input).filter(|f| f.is_none()).ok_or(DAMAGED)? = Some(Input::Packed(part));
        }
        let inputs = from.into_iter().collect::<Option<_>>().ok_or(DAMAGED)?;
        let last = used.iter().position(|u| !u).ok_or(DAMAGED)?;
        Ok(Self { steps, inputs, last, packed: alloc::vec![(0, 0); packed], sum: None, files: Vec::new() })
    }

    fn size(&self) -> u64 {
        self.steps[self.last].size
    }

    fn is_secret(&self) -> bool {
        self.steps.iter().any(|s| s.method == AES)
    }
}

/// Where the packed data is, and how to unpack it.
fn folders(t: &mut Table) -> Result<Vec<Folder>> {
    // Each of them takes a byte at least.
    let most = t.0.len();
    let (mut packed, mut all) = (Vec::new(), Vec::<Folder>::new());
    let mut has_files = false;
    let mut before = 0;
    loop {
        let id = t.byte()?;
        // Each part comes once: many of them could fill the memory.
        if id != 0 && id <= before {
            return Err(DAMAGED.into());
        }
        before = id;
        match id {
            0 => break,
            6 => {
                let mut at = t.number()?.checked_add(HEAD as u64).ok_or(DAMAGED)?;
                let count = t.count(most)?;
                loop {
                    match t.byte()? {
                        0 => break,
                        9 => {
                            for _ in 0..count {
                                let end = at.checked_add(t.number()?).ok_or(DAMAGED)?;
                                packed.push((at, end));
                                at = end;
                            }
                        }
                        0x0A => drop(t.sums(count)?),
                        _ => return Err(DAMAGED.into()),
                    }
                }
            }
            7 => {
                t.expect(0x0B)?;
                let count = t.count(most)?;
                t.expect(0)?;
                all = (0..count).map(|_| Folder::parse(t)).collect::<Result<_>>()?;
                t.expect(0x0C)?;
                for step in all.iter_mut().flat_map(|f| &mut f.steps) {
                    step.size = t.number()?;
                }
                loop {
                    match t.byte()? {
                        0 => break,
                        0x0A => t.sums(count)?.into_iter().zip(&mut all).for_each(|(sum, f)| f.sum = sum),
                        _ => return Err(DAMAGED.into()),
                    }
                }
            }
            8 => {
                files_of(t, &mut all, most)?;
                has_files = true;
            }
            _ => return Err(DAMAGED.into()),
        }
    }
    let mut packed = packed.into_iter();
    for folder in &mut all {
        for part in &mut folder.packed {
            *part = packed.next().ok_or(DAMAGED)?;
        }
        if !has_files {
            folder.files = alloc::vec![(folder.size(), folder.sum)];
        }
    }
    Ok(all)
}

/// How the unpacked data is divided into files.
fn files_of(t: &mut Table, all: &mut [Folder], most: usize) -> Result<()> {
    let mut counts = alloc::vec![1; all.len()];
    let mut id = t.byte()?;
    if id == 0x0D {
        let mut total = 0;
        for count in &mut counts {
            *count = t.count(most)?;
            total += *count;
            if total > most {
                return Err(DAMAGED.into());
            }
        }
        id = t.byte()?;
    }
    for (folder, count) in all.iter_mut().zip(&counts) {
        // The last size is what is left.
        let mut left = folder.size();
        for i in 0..*count {
            let size = if i + 1 == *count {
                left
            } else if id == 9 {
                t.number()?
            } else {
                return Err(DAMAGED.into());
            };
            left = left.checked_sub(size).ok_or(DAMAGED)?;
            folder.files.push((size, if *count == 1 { folder.sum } else { None }));
        }
    }
    if id == 9 {
        id = t.byte()?;
    }
    while id != 0 {
        if id != 0x0A {
            return Err(DAMAGED.into());
        }
        // Only of those whose sum is not known yet.
        let unknown = |f: &&mut Folder| f.files.len() != 1 || f.sum.is_none();
        let open: Vec<_> = all.iter_mut().filter(unknown).flat_map(|f| &mut f.files).collect();
        let sums = t.sums(open.len())?;
        open.into_iter().zip(sums).for_each(|(file, sum)| file.1 = sum);
        id = t.byte()?;
    }
    Ok(())
}

struct File {
    name: String,
    /// Nothing of it is in a folder.
    is_empty: bool,
    is_folder: bool,
}

fn files(t: &mut Table) -> Result<Vec<File>> {
    // Every name takes two bytes at least.
    let count = t.count(t.0.len() / 2)?;
    let mut names = Vec::new();
    let (mut empty, mut plain, mut gone) = (alloc::vec![false; count], Vec::new(), Vec::new());
    loop {
        let id = t.byte()?;
        if id == 0 {
            break;
        }
        let len = t.number()?;
        let mut t = Table(t.take(len)?);
        match id {
            0x0E => empty = t.bits(count)?,
            0x0F => plain = t.bits(empty.iter().filter(|e| **e).count())?,
            0x10 => gone = t.bits(empty.iter().filter(|e| **e).count())?,
            0x11 => {
                t.expect(0)?;
                let units: Vec<u16> = t.0.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect();
                let name = |u: &[u16]| String::from_utf16_lossy(u);
                names = units.split(|u| *u == 0).take(count).map(name).collect();
            }
            _ => {} // Times and attributes.
        }
    }
    if names.len() != count {
        return Err(DAMAGED.into());
    }
    let mut index = 0;
    let mut all = Vec::new();
    for (name, is_empty) in names.into_iter().zip(empty) {
        let is = |bits: &[bool]| is_empty && bits.get(index).is_some_and(|b| *b);
        let (is_plain, is_gone) = (is(&plain), is(&gone));
        index += is_empty as usize;
        // Those that are gone only matter for keeping a copy up to date.
        if !is_gone {
            all.push(File { name, is_empty, is_folder: is_empty && !is_plain });
        }
    }
    Ok(all)
}

// --- Undoing the steps ---

struct Shared<'a> {
    source: RefCell<&'a mut dyn Source>,
    /// What went wrong with it.
    error: RefCell<Option<String>>,
    password: &'a str,
    /// Making a key takes long, and most folders use the same one.
    keys: RefCell<Vec<(SevenKey, [u8; 32])>>,
}

struct Data<'a>(Box<dyn Read + 'a>);

impl Read for Data<'_> {
    fn read(&mut self, buf: &mut [u8]) -> lzma_rust2::Result<usize> {
        self.0.read(buf)
    }
}

/// Part of the file.
struct Packed<'a, 's> {
    shared: &'a Shared<'s>,
    at: u64,
    end: u64,
    part: Vec<u8>,
    used: usize,
}

impl Read for Packed<'_, '_> {
    fn read(&mut self, buf: &mut [u8]) -> lzma_rust2::Result<usize> {
        if self.used == self.part.len() {
            if self.at >= self.end {
                return Ok(0);
            }
            let part = self.shared.source.borrow_mut().read(self.at);
            self.part = part.map_err(|e| {
                *self.shared.error.borrow_mut() = Some(e);
                Error::Other("")
            })?;
            self.part.truncate((self.end - self.at).min(usize::MAX as u64) as usize);
            (self.at, self.used) = (self.at + self.part.len() as u64, 0);
        }
        let len = buf.len().min(self.part.len() - self.used);
        buf[..len].copy_from_slice(&self.part[self.used..self.used + len]);
        self.used += len;
        Ok(len)
    }
}

/// Exactly as much as was announced.
struct Exactly<'a> {
    from: Data<'a>,
    left: u64,
}

impl Read for Exactly<'_> {
    fn read(&mut self, buf: &mut [u8]) -> lzma_rust2::Result<usize> {
        let len = buf.len().min(self.left.min(usize::MAX as u64) as usize);
        if len == 0 {
            return Ok(0);
        }
        let n = self.from.read(&mut buf[..len])?;
        if n == 0 {
            return Err(Error::Eof);
        }
        self.left -= n as u64;
        Ok(n)
    }
}

struct Decrypt<'a> {
    from: Data<'a>,
    chain: Chain,
    part: Vec<u8>,
    used: usize,
}

impl Read for Decrypt<'_> {
    fn read(&mut self, buf: &mut [u8]) -> lzma_rust2::Result<usize> {
        if self.used == self.part.len() {
            self.part.resize(PIECE, 0);
            let mut len = 0;
            while len < PIECE {
                match self.from.read(&mut self.part[len..])? {
                    0 => break,
                    n => len += n,
                }
            }
            self.part.truncate(len / 16 * 16);
            self.used = 0;
            self.chain.decrypt(&mut self.part);
        }
        let len = buf.len().min(self.part.len() - self.used);
        buf[..len].copy_from_slice(&self.part[self.used..self.used + len]);
        self.used += len;
        Ok(len)
    }
}

impl Stream for Data<'_> {
    fn next(&mut self) -> Result<Option<Vec<u8>>> {
        let mut part = alloc::vec![0; PIECE];
        let len = self.read(&mut part).map_err(|_| DAMAGED)?;
        part.truncate(len);
        Ok((len > 0).then_some(part))
    }
}

struct Inflated<'a> {
    from: Inflate<Data<'a>>,
    part: Vec<u8>,
    used: usize,
}

impl Read for Inflated<'_> {
    fn read(&mut self, buf: &mut [u8]) -> lzma_rust2::Result<usize> {
        if self.used == self.part.len() {
            self.part = self.from.next().map_err(|_| Error::InvalidData(""))?.unwrap_or_default();
            self.used = 0;
        }
        let len = buf.len().min(self.part.len() - self.used);
        buf[..len].copy_from_slice(&self.part[self.used..self.used + len]);
        self.used += len;
        Ok(len)
    }
}

const AES: u64 = 0x06F1_0701;

impl Shared<'_> {
    fn key(&self, how: &SevenKey) -> Result<[u8; 32]> {
        if self.password.is_empty() {
            return Err(format!("the archive {NEEDS_PASSWORD}"));
        }
        let mut keys = self.keys.borrow_mut();
        if let Some((_, key)) = keys.iter().find(|k| k.0.is_like(how)) {
            return Ok(*key);
        }
        // Nobody needs so many keys; an archive could keep the computer busy with them.
        if keys.iter().map(|k| k.0.work()).sum::<u64>() + how.work() > MAX_WORK {
            return Err(UNKNOWN.into());
        }
        let key = how.key(self.password);
        keys.push((how.clone(), key));
        Ok(key)
    }

    /// What a step gives. No step is used twice, so this ends unless they are in a circle.
    fn step<'a>(&'a self, folder: &Folder, index: usize, depth: usize) -> Result<Data<'a>> {
        if depth > MAX_STEPS {
            return Err(DAMAGED.into());
        }
        let step = &folder.steps[index];
        let (first, count) = step.inputs;
        let mut inputs = Vec::new();
        for input in &folder.inputs[first..first + count] {
            inputs.push(match *input {
                Input::Step(i) => self.step(folder, i, depth + 1)?,
                Input::Packed(i) => {
                    let (at, end) = folder.packed[i];
                    Data(Box::new(Packed { shared: self, at, end, part: Vec::new(), used: 0 }))
                }
            });
        }
        const BCJ2: u64 = 0x0303_011B;
        if (step.method == BCJ2) != (count == 4) || !matches!(count, 1 | 4) {
            return Err(UNKNOWN.into());
        }
        if step.method == BCJ2 {
            let from = Data(Box::new(Bcj2Reader::new(inputs, step.size)));
            return Ok(Data(Box::new(Exactly { from, left: step.size })));
        }
        let from = inputs.pop().ok_or(DAMAGED)?;
        let info = &step.info;
        let start = number(info, 0, 4) as usize;
        // More than there is to unpack is never looked at.
        let window = |size: u64| size.min(step.size.max(4096)).min(u32::MAX as u64) as u32;
        let from: Box<dyn Read + 'a> = match step.method {
            0 => return Ok(Data(Box::new(Exactly { from, left: step.size }))),
            0x03_0101 => {
                let props = *info.first().filter(|_| info.len() == 5).ok_or(DAMAGED)?;
                let reader = LzmaReader::new_with_props(from, step.size, props, window(number(info, 1, 4)), None);
                Box::new(reader.map_err(|e| self.explain(e, false))?)
            }
            0x21 => {
                let size = match *info.first().ok_or(DAMAGED)? {
                    n @ 0..40 => (2 | (n & 1) as u64) << (n / 2 + 11),
                    40 => u32::MAX as u64,
                    _ => return Err(DAMAGED.into()),
                };
                Box::new(Lzma2Reader::new(from, window(size), None))
            }
            0x04_0108 => Box::new(Inflated { from: Inflate::new(from), part: Vec::new(), used: 0 }),
            0x03 => Box::new(DeltaReader::new(from, *info.first().ok_or(DAMAGED)? as usize + 1)),
            0x04 | 0x0303_0103 => Box::new(BcjReader::new_x86(from, start)),
            0x05 | 0x0303_0205 => Box::new(BcjReader::new_ppc(from, start)),
            0x06 | 0x0303_0401 => Box::new(BcjReader::new_ia64(from, start)),
            0x07 | 0x0303_0501 => Box::new(BcjReader::new_arm(from, start)),
            0x08 | 0x0303_0701 => Box::new(BcjReader::new_arm_thumb(from, start)),
            0x09 | 0x0303_0805 => Box::new(BcjReader::new_sparc(from, start)),
            0x0A => Box::new(BcjReader::new_arm64(from, start)),
            0x0B => Box::new(BcjReader::new_riscv(from, start)),
            AES => {
                let how = SevenKey::parse(info)?;
                let chain = Chain::new(&self.key(&how)?, how.start);
                Box::new(Decrypt { from, chain, part: Vec::new(), used: 0 })
            }
            _ => return Err(UNKNOWN.into()),
        };
        Ok(Data(Box::new(Exactly { from: Data(from), left: step.size })))
    }

    fn open<'a>(&'a self, folder: &Folder) -> Result<Data<'a>> {
        self.step(folder, folder.last, 1)
    }

    fn explain(&self, error: Error, is_secret: bool) -> String {
        if let Some(own) = self.error.borrow_mut().take() {
            return own;
        }
        match error {
            Error::OutOfMemory(_) => NO_MEMORY.into(),
            _ if is_secret => WRONG_OR_DAMAGED.into(),
            _ => DAMAGED.into(),
        }
    }

    /// Reads one file, or leaves it out if nobody takes it.
    fn copy(
        &self,
        from: &mut Data,
        (size, sum): (u64, Option<u32>),
        is_secret: bool,
        to: &mut dyn FnMut(&[u8]) -> Result<()>,
    ) -> Result<()> {
        let mut part = alloc::vec![0; PIECE];
        let (mut left, mut own_sum) = (size, 0);
        while left > 0 {
            let most = left.min(PIECE as u64) as usize;
            let len = from.read(&mut part[..most]).map_err(|e| self.explain(e, is_secret))?;
            if len == 0 {
                return Err(DAMAGED.into());
            }
            left -= len as u64;
            if sum.is_some() {
                own_sum = crc::extend(own_sum, &part[..len]);
            }
            to(&part[..len])?;
        }
        if sum.is_some_and(|s| s != own_sum) {
            return Err(self.explain(Error::InvalidData(""), is_secret));
        }
        Ok(())
    }
}

pub fn read(source: &mut dyn Source, password: &str, sink: &mut dyn Sink) -> Result<()> {
    let wrong = || String::from("this is not a 7z file");
    let head = read_part(source, 0, HEAD).map_err(|e| if e == DAMAGED { wrong() } else { e })?;
    if !head.starts_with(MAGIC) {
        return Err(wrong());
    }
    if crc::crc32(&head[12..]) as u64 != number(&head, 8, 4) {
        return Err(DAMAGED.into());
    }
    let (at, size, sum) = (number(&head, 12, 8), number(&head, 20, 8), number(&head, 28, 4));
    if size == 0 {
        return Ok(()); // Nothing is in it.
    }
    if size > MAX_TABLE {
        return Err(LARGE.into());
    }
    let mut table = read_part(source, at.checked_add(HEAD as u64).ok_or(DAMAGED)?, size as usize)?;
    if crc::crc32(&table) as u64 != sum {
        return Err(DAMAGED.into());
    }
    let shared = Shared { source: RefCell::new(&mut *source), error: RefCell::default(), password, keys: RefCell::default() };
    // The table can be packed itself.
    for _ in 0..4 {
        if table.first() != Some(&0x17) {
            break;
        }
        let all = folders(&mut Table(&table[1..]))?;
        let folder = all.first().ok_or(DAMAGED)?;
        if folder.size() > MAX_TABLE {
            return Err(LARGE.into());
        }
        let mut next = Vec::new();
        let mut add = |part: &[u8]| {
            next.extend_from_slice(part);
            Ok(())
        };
        let whole = (folder.size(), folder.sum);
        shared.copy(&mut shared.open(folder)?, whole, folder.is_secret(), &mut add)?;
        // A wrong password can give anything.
        if folder.is_secret() && folder.sum.is_none() && next.first() != Some(&1) {
            return Err(WRONG_OR_DAMAGED.into());
        }
        table = next;
    }
    let mut t = Table(&table);
    t.expect(1)?;
    let (mut all, mut names) = (Vec::new(), Vec::new());
    loop {
        match t.byte()? {
            0 => break,
            2 => loop {
                // Properties, which nobody uses.
                if t.byte()? == 0 {
                    break;
                }
                let len = t.number()?;
                t.take(len)?;
            },
            4 => all = folders(&mut t)?,
            5 => names = files(&mut t)?,
            _ => return Err(DAMAGED.into()),
        }
    }
    unpack(&shared, &all, names, sink)
}

fn unpack(shared: &Shared, all: &[Folder], files: Vec<File>, sink: &mut dyn Sink) -> Result<()> {
    let mut parts = all.iter().flat_map(|folder| folder.files.iter().enumerate().map(move |(i, f)| (folder, i, *f)));
    let mut open: Option<Data> = None;
    // Files before this one that nobody wanted.
    let mut skipped = 0u64;
    for file in files {
        let part = if file.is_empty { None } else { Some(parts.next().ok_or(DAMAGED)?) };
        if part.is_some_and(|(_, index, _)| index == 0) {
            (open, skipped) = (None, 0);
        }
        let size = part.map_or(0, |(_, _, what)| what.0);
        let entry = Entry { name: clean_name(&file.name)?, size, is_folder: file.is_folder };
        if entry.name.is_empty() || !sink.begin(&entry)? {
            skipped += size;
            continue;
        }
        if let Some((folder, _, what)) = part {
            let from = match &mut open {
                Some(open) => open,
                None => open.insert(shared.open(folder)?),
            };
            let is_secret = folder.is_secret();
            shared.copy(from, (core::mem::take(&mut skipped), None), is_secret, &mut |_| Ok(()))?;
            shared.copy(from, what, is_secret, &mut |part| sink.data(part))?;
        }
        sink.end()?;
    }
    Ok(())
}
