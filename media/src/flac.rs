//! FLAC files: blocks of samples, each stored as the difference to a guess from those before.

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use crate::{read_exactly, Facts, Pair, Source};

/// A block of the largest kind that is not packed at all, and a little.
const MAX_FRAME: usize = 65_536 * 8 * 5;
const READ: usize = 32 * 1024;

pub struct Flac {
    /// The first block of samples.
    start: u64,
    /// In the file, of the first byte in `data`.
    at: u64,
    data: Vec<u8>,
    used: usize,
    ended: bool,
    bits: u32,
    /// Samples in each block, if all have the same number.
    block: u64,
    length: u64,
}

/// Where the first part of the file begins, after what some programs put before it.
pub fn start(source: &mut impl Source) -> Result<Option<u64>, String> {
    let at = crate::tags::id3_size(&read_exactly(source, 0, 10)?).unwrap_or(0);
    Ok((read_exactly(source, at, 4)? == b"fLaC").then_some(at))
}

/// The parts before the samples: what kind, where and how long.
pub fn parts(source: &mut impl Source, start: u64) -> Result<(Vec<(u8, u64, u64)>, u64), String> {
    let (mut at, mut out) = (start + 4, Vec::new());
    while out.len() < 200 {
        let head = read_exactly(source, at, 4)?;
        let [kind, a, b, c] = *head else { break };
        let len = u32::from_be_bytes([0, a, b, c]) as u64;
        out.push((kind & 0x7F, at + 4, len));
        at += 4 + len;
        if kind & 0x80 != 0 {
            break;
        }
    }
    Ok((out, at))
}

struct Head {
    block: usize,
    channels: u8,
    bits: u32,
    /// The first sample.
    from: u64,
    len: usize,
}

fn crc8(data: &[u8]) -> u8 {
    data.iter().fold(0, |crc, b| (0..8).fold(crc ^ b, |c, _| c << 1 ^ if c & 0x80 != 0 { 7 } else { 0 }))
}

impl Flac {
    pub fn open(source: &mut impl Source, start: u64) -> Result<(Self, Facts), String> {
        let (parts, at) = parts(source, start)?;
        let damaged = || String::from("this FLAC file is damaged");
        let info = parts.iter().find(|p| p.0 == 0).ok_or_else(damaged)?;
        let info = read_exactly(source, info.1, 18)?;
        if info.len() < 18 {
            return Err(damaged());
        }
        let word = |i: usize| u16::from_be_bytes([info[i], info[i + 1]]) as u64;
        let rate = (info[10] as u32) << 12 | (info[11] as u32) << 4 | info[12] as u32 >> 4;
        let bits = ((info[12] as u32 & 1) << 4 | info[13] as u32 >> 4) + 1;
        let length = (info[13] as u64 & 15) << 32 | u32::from_be_bytes([info[14], info[15], info[16], info[17]]) as u64;
        if !(1000..=700_000).contains(&rate) {
            return Err(damaged());
        }
        let block = if word(0) == word(2) { word(0) } else { 0 };
        let flac = Self { start: at, at, data: Vec::new(), used: 0, ended: false, bits, block, length };
        Ok((flac, Facts { rate, length: (length > 0).then_some(length) }))
    }

    fn move_to(&mut self, at: u64) {
        (self.at, self.used, self.ended) = (at, 0, false);
        self.data.clear();
    }

    fn more(&mut self, source: &mut impl Source) -> Result<bool, String> {
        self.data.drain(..self.used);
        self.at += self.used as u64;
        self.used = 0;
        if self.ended || self.data.len() > MAX_FRAME {
            return Ok(false);
        }
        let part = read_exactly(source, self.at + self.data.len() as u64, READ)?;
        self.ended = part.len() < READ;
        self.data.extend_from_slice(&part);
        Ok(!part.is_empty())
    }

    fn head(&self, data: &[u8]) -> Option<Head> {
        let [0xFF, 0xF8 | 0xF9, sizes, kinds, ..] = *data else { return None };
        // The number is stored like a letter in UTF-8.
        let first = *data.get(4)?;
        let more = match first.leading_ones() as usize {
            0 => 0,
            n @ 2..=7 => n - 1,
            _ => return None,
        };
        let mut number = if more == 0 { first as u64 } else { first as u64 & (0x3F >> more) };
        for b in data.get(5..5 + more)? {
            number = number << 6 | (b & 0x3F) as u64;
        }
        let mut len = 5 + more;
        let mut byte = || {
            len += 1;
            data.get(len - 1).map(|b| *b as usize)
        };
        let block = match sizes >> 4 {
            1 => 192,
            n @ 2..=5 => 576 << (n - 2),
            6 => byte()? + 1,
            7 => (byte()? << 8 | byte()?) + 1,
            n @ 8..=15 => 256 << (n - 8),
            _ => return None,
        };
        let rates = match sizes & 15 {
            12 => 1,
            13 | 14 => 2,
            15 => return None,
            _ => 0,
        };
        (0..rates).try_for_each(|_| byte().map(drop))?;
        let bits = [self.bits, 8, 12, 0, 16, 20, 24, 32][(kinds >> 1 & 7) as usize];
        let channels = kinds >> 4;
        let right = data.get(len).is_some_and(|c| *c == crc8(&data[..len]));
        if !right || bits == 0 || channels > 10 || kinds & 1 != 0 {
            return None;
        }
        let from = if data[1] & 1 != 0 { number } else { number * if self.block > 0 { self.block } else { block as u64 } };
        Some(Head { block, channels, bits, from, len: len + 1 })
    }

    /// The next block from `self.used` on. What is damaged is skipped.
    fn find(&mut self, source: &mut impl Source, most: usize) -> Result<Option<Head>, String> {
        let mut skipped = 0;
        loop {
            let data = &self.data[self.used..];
            if data.len() < 20 {
                let more = self.more(source)?;
                if !more && self.data.len() < 6 {
                    return Ok(None);
                }
                if more {
                    continue;
                }
            }
            if let Some(head) = self.head(&self.data[self.used..]) {
                return Ok(Some(head));
            }
            if self.used == self.data.len() || skipped > most {
                return Ok(None);
            }
            self.used += 1;
            skipped += 1;
        }
    }

    pub fn seek(&mut self, source: &mut impl Source, to: u64) -> u64 {
        // Halves the part of the file in which it must be.
        let (mut low, mut high) = (self.start, source.size());
        let mut from = 0;
        while high.saturating_sub(low) > READ as u64 {
            let middle = low + (high - low) / 2;
            self.move_to(middle);
            match self.find(source, MAX_FRAME) {
                Ok(Some(head)) if head.from <= to => {
                    low = (self.at + self.used as u64).max(low + 1);
                    from = head.from;
                }
                _ => high = middle,
            }
        }
        self.move_to(low);
        from.min(self.length)
    }

    pub fn read(&mut self, source: &mut impl Source, out: &mut Vec<Pair>) -> Result<bool, String> {
        let Some(head) = self.find(source, MAX_FRAME)? else { return Ok(false) };
        loop {
            let mut bits = Bits { data: &self.data[self.used + head.len..], at: 0 };
            match samples(&mut bits, &head) {
                Ok(all) => {
                    let used = head.len + bits.at.div_ceil(8) + 2;
                    self.used = (self.used + used).min(self.data.len());
                    let sample = |s: i64| (if head.bits > 16 { s >> (head.bits - 16) } else { s << (16 - head.bits) }).clamp(-32768, 32767) as i16;
                    let second = all.get(1).unwrap_or(&all[0]);
                    out.extend(all[0].iter().zip(second).map(|(a, b)| [sample(*a), sample(*b)]));
                    return Ok(true);
                }
                Err(Wrong::TooShort) if self.more(source)? => {}
                Err(_) => {
                    self.used = (self.used + 1).min(self.data.len());
                    return Ok(true);
                }
            }
        }
    }
}

enum Wrong {
    TooShort,
    Damaged,
}

struct Bits<'a> {
    data: &'a [u8],
    at: usize,
}

impl Bits<'_> {
    fn take(&mut self, count: u32) -> Result<u64, Wrong> {
        let end = self.at + count as usize;
        if end > self.data.len() * 8 {
            return Err(Wrong::TooShort);
        }
        let mut n = 0u64;
        while self.at < end {
            let room = 8 - self.at % 8;
            let now = room.min(end - self.at);
            let byte = self.data[self.at / 8] as u64 >> (room - now) & ((1 << now) - 1);
            n = n << now | byte;
            self.at += now;
        }
        Ok(n)
    }

    fn signed(&mut self, count: u32) -> Result<i64, Wrong> {
        if count == 0 {
            return Ok(0);
        }
        let n = self.take(count)?;
        Ok((n << (64 - count)) as i64 >> (64 - count))
    }

    /// The number of zeros before a one.
    fn zeros(&mut self) -> Result<u64, Wrong> {
        let from = self.at;
        loop {
            let byte = *self.data.get(self.at / 8).ok_or(Wrong::TooShort)? << (self.at % 8);
            if byte != 0 {
                self.at += byte.leading_zeros() as usize + 1;
                return Ok((self.at - from - 1) as u64);
            }
            self.at = (self.at / 8 + 1) * 8;
        }
    }
}

fn samples(bits: &mut Bits, head: &Head) -> Result<Vec<Vec<i64>>, Wrong> {
    let count = if head.channels < 8 { head.channels as usize + 1 } else { 2 };
    let mut all = Vec::new();
    for c in 0..count {
        // The difference of two channels needs one more bit.
        let side = matches!((head.channels, c), (8, 1) | (9, 0) | (10, 1));
        all.push(channel(bits, head.block, head.bits + side as u32)?);
    }
    if let (8.., [a, b]) = (head.channels, &mut all[..]) {
        for (a, b) in a.iter_mut().zip(b) {
            (*a, *b) = match head.channels {
                8 => (*a, a.wrapping_sub(*b)),
                9 => (a.wrapping_add(*b), *b),
                _ => {
                    let sum = *a << 1 | *b & 1;
                    (sum.wrapping_add(*b) >> 1, sum.wrapping_sub(*b) >> 1)
                }
            };
        }
    }
    Ok(all)
}

fn channel(bits: &mut Bits, block: usize, mut size: u32) -> Result<Vec<i64>, Wrong> {
    let kind = bits.take(8)?;
    if kind & 0x80 != 0 {
        return Err(Wrong::Damaged);
    }
    let mut unused = 0;
    if kind & 1 != 0 {
        unused = bits.zeros()? as u32 + 1;
        size = size.checked_sub(unused).filter(|s| *s > 0).ok_or(Wrong::Damaged)?;
    }
    let mut out = Vec::with_capacity(block);
    match kind >> 1 & 0x3F {
        0 => out = vec![bits.signed(size)?; block],
        1 => {
            for _ in 0..block {
                out.push(bits.signed(size)?);
            }
        }
        n @ (8..=12 | 32..=63) => {
            let order = if n < 32 { n - 8 } else { n - 31 } as usize;
            if order > block {
                return Err(Wrong::Damaged);
            }
            for _ in 0..order {
                out.push(bits.signed(size)?);
            }
            let (mut factors, mut shift) = (vec![0i64; order], 0);
            if n < 32 {
                let fixed: [&[i64]; 5] = [&[], &[1], &[2, -1], &[3, -3, 1], &[4, -6, 4, -1]];
                factors.copy_from_slice(fixed[order]);
            } else {
                let precision = bits.take(4)? as u32 + 1;
                shift = bits.signed(5)?;
                if precision == 16 || shift < 0 {
                    return Err(Wrong::Damaged);
                }
                for f in &mut factors {
                    *f = bits.signed(precision)?;
                }
            }
            rest(bits, block, order, &mut out)?;
            for i in order..block {
                let guess = factors.iter().zip(out[i - order..i].iter().rev()).fold(0i64, |sum, (f, s)| sum.wrapping_add(f.wrapping_mul(*s)));
                out[i] = out[i].wrapping_add(guess >> shift);
            }
        }
        _ => return Err(Wrong::Damaged),
    }
    if unused > 0 {
        out.iter_mut().for_each(|s| *s = s.wrapping_shl(unused));
    }
    Ok(out)
}

/// The differences to the guesses.
fn rest(bits: &mut Bits, block: usize, order: usize, out: &mut Vec<i64>) -> Result<(), Wrong> {
    let wide = match bits.take(2)? {
        0 => 4,
        1 => 5,
        _ => return Err(Wrong::Damaged),
    };
    let parts = 1usize << bits.take(4)?;
    if block % parts != 0 || block / parts < order {
        return Err(Wrong::Damaged);
    }
    for i in 0..parts {
        let count = block / parts - if i == 0 { order } else { 0 };
        let low = bits.take(wide)? as u32;
        if low == (1 << wide) - 1 {
            let size = bits.take(5)? as u32;
            for _ in 0..count {
                out.push(bits.signed(size)?);
            }
            continue;
        }
        for _ in 0..count {
            let n = bits.zeros()? << low | bits.take(low)?;
            out.push((n >> 1) as i64 ^ -((n & 1) as i64));
        }
    }
    Ok(())
}
