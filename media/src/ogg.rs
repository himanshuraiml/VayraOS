//! The container of OGG files: packets, cut into pages with a checksum each.

use alloc::string::String;
use alloc::vec::Vec;

use crate::{read_exactly, Source};

const READ: usize = 64 * 1024;
/// A page with 255 full parts.
const MAX_PAGE: usize = 27 + 255 + 255 * 255;
/// A picture may be among the texts.
const MAX_PACKET: usize = 8 << 20;

/// Of the page on which a packet ends, if it is the last one there.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct End {
    /// Samples from the start of the sound to here.
    pub position: u64,
    pub is_last: bool,
}

struct Page {
    at: u64,
    len: usize,
    serial: u32,
    continued: bool,
    last: bool,
    position: u64,
    /// Lengths of the parts, and the parts.
    parts: Vec<u8>,
    body: Vec<u8>,
}

pub struct Ogg {
    /// What was read last, and where it begins.
    data: Vec<u8>,
    data_at: u64,
    /// The stream of this file that is used.
    serial: u32,
    next_page: u64,
    page: Option<Page>,
    part: usize,
    used: usize,
    packet: Vec<u8>,
    /// The beginning of this packet is not known.
    broken: bool,
}

fn crc(data: &[u8]) -> u32 {
    const TABLE: [u32; 256] = {
        let mut table = [0; 256];
        let mut i = 0;
        while i < 256 {
            let mut c = (i as u32) << 24;
            let mut bit = 0;
            while bit < 8 {
                c = c << 1 ^ if c >> 31 != 0 { 0x04C1_1DB7 } else { 0 };
                bit += 1;
            }
            table[i] = c;
            i += 1;
        }
        table
    };
    data.iter().fold(0, |c, b| c << 8 ^ TABLE[(c >> 24) as usize ^ *b as usize])
}

impl Ogg {
    /// Of a file that begins with a page.
    pub fn open(source: &mut impl Source) -> Result<Self, String> {
        let mut ogg = Self {
            data: Vec::new(),
            data_at: 0,
            serial: 0,
            next_page: 0,
            page: None,
            part: 0,
            used: 0,
            packet: Vec::new(),
            broken: false,
        };
        let first = ogg.page(source, 0)?.ok_or("this OGG file is damaged")?;
        ogg.serial = first.serial;
        Ok(ogg)
    }

    fn bytes(&mut self, source: &mut impl Source, at: u64, len: usize) -> Result<&[u8], String> {
        let has = self.data_at..self.data_at + self.data.len() as u64;
        let end = (at + len as u64).min(source.size());
        if !(has.contains(&at) && has.end >= end) {
            self.data = read_exactly(source, at, READ.max(len))?;
            self.data_at = at;
        }
        let from = ((at - self.data_at) as usize).min(self.data.len());
        Ok(&self.data[from..self.data.len().min(from + len)])
    }

    /// The page that begins exactly there, if there is a good one.
    fn page(&mut self, source: &mut impl Source, at: u64) -> Result<Option<Page>, String> {
        let head = self.bytes(source, at, 27)?;
        if head.len() < 27 || !head.starts_with(b"OggS\0") {
            return Ok(None);
        }
        let start = 27 + head[26] as usize;
        let len = start + self.bytes(source, at, start)?.iter().skip(27).map(|p| *p as usize).sum::<usize>();
        let all = self.bytes(source, at, len)?;
        if all.len() < len {
            return Ok(None);
        }
        let word = |at: usize| u32::from_le_bytes([all[at], all[at + 1], all[at + 2], all[at + 3]]);
        let mut checked = all.to_vec();
        checked[22..26].fill(0);
        if crc(&checked) != word(22) {
            return Ok(None);
        }
        Ok(Some(Page {
            at,
            len,
            serial: word(14),
            continued: all[5] & 1 != 0,
            last: all[5] & 4 != 0,
            position: word(6) as u64 | (word(10) as u64) << 32,
            parts: all[27..start].to_vec(),
            body: all[start..].to_vec(),
        }))
    }

    /// The first good page of this stream from `at` on that begins before `end`.
    fn find(&mut self, source: &mut impl Source, mut at: u64, end: u64) -> Result<Option<Page>, String> {
        while at < end {
            if let Some(page) = self.page(source, at)? {
                if page.serial == self.serial {
                    return Ok(Some(page));
                }
                at += page.len as u64;
                continue;
            }
            // Where the next one could begin.
            if self.bytes(source, at, 27)?.len() < 27 {
                return Ok(None);
            }
            let data = &self.data[(at - self.data_at) as usize..];
            let next = data[1..].windows(4).position(|w| w == b"OggS");
            at += next.map_or(data.len() - 4, |n| n + 1) as u64;
        }
        Ok(None)
    }

    /// Puts the next packet into `out`; what is damaged is left out. `None` at the end.
    pub fn packet(&mut self, source: &mut impl Source, out: &mut Vec<u8>) -> Result<Option<Option<End>>, String> {
        loop {
            let Some(page) = &self.page else {
                let Some(page) = self.find(source, self.next_page, u64::MAX)? else { return Ok(None) };
                // Something between this page and the one before is missing.
                self.broken |= page.at != self.next_page || page.continued == self.packet.is_empty();
                if self.broken && !page.continued {
                    self.broken = false;
                    self.packet.clear();
                }
                self.next_page = page.at + page.len as u64;
                (self.part, self.used) = (0, 0);
                self.page = Some(page);
                continue;
            };
            let Some(len) = page.parts.get(self.part).map(|p| *p as usize) else {
                if page.last {
                    self.next_page = source.size();
                }
                self.page = None;
                continue;
            };
            self.packet.extend_from_slice(&page.body[self.used..self.used + len]);
            self.part += 1;
            self.used += len;
            if self.packet.len() > MAX_PACKET {
                self.packet.clear();
                self.broken = true;
            }
            if len < 255 {
                let ends = !page.parts[self.part..].iter().any(|p| *p < 255);
                let end = (ends && page.position != u64::MAX).then_some(End { position: page.position, is_last: page.last });
                let broken = core::mem::take(&mut self.broken);
                core::mem::swap(out, &mut self.packet);
                self.packet.clear();
                if !broken {
                    return Ok(Some(end));
                }
            }
        }
    }

    /// The position at the end of the last page.
    pub fn length(&mut self, source: &mut impl Source) -> Result<Option<u64>, String> {
        // One page may be long, and other streams may come after it.
        for back in [MAX_PAGE as u64, 8 * MAX_PAGE as u64] {
            let mut at = source.size().saturating_sub(back);
            let mut last = None;
            while let Some(page) = self.find(source, at, u64::MAX)? {
                at = page.at + page.len as u64;
                last = Some(page.position).filter(|p| *p != u64::MAX).or(last);
            }
            if last.is_some() {
                return Ok(last);
            }
        }
        Ok(None)
    }

    /// Goes on with the page after the last one that ends at `to` or before. Returns where
    /// that is. `start`: where the sound begins in the file.
    pub fn seek(&mut self, source: &mut impl Source, start: u64, to: u64) -> Result<u64, String> {
        let (mut low, mut high, mut from) = (start, source.size(), 0);
        while low < high {
            // Halves are searched as long as that is faster.
            let middle = if high - low > READ as u64 { low + (high - low) / 2 } else { low };
            let mut page = self.find(source, middle, high)?;
            while let Some(p) = page.as_ref().filter(|p| p.position == u64::MAX) {
                let next = p.at + p.len as u64;
                page = self.find(source, next, high)?;
            }
            match page {
                Some(p) if p.position <= to => {
                    (low, from) = (p.at + p.len as u64, p.position);
                }
                _ if middle == low => break,
                _ => high = middle,
            }
        }
        self.go_to(low);
        Ok(from)
    }

    /// Goes on at a page.
    pub fn go_to(&mut self, at: u64) {
        self.next_page = at;
        self.page = None;
        self.packet.clear();
        self.broken = false;
    }

    /// Where the page after the current one begins.
    pub fn next_page(&self) -> u64 {
        self.next_page
    }
}

/// Makes the checksums of all pages right.
#[cfg(test)]
pub fn repair(data: &mut [u8]) {
    let mut at = 0;
    while data.len() > at + 27 && data[at..].starts_with(b"OggS") {
        let start = at + 27 + data[at + 26] as usize;
        let Some(parts) = data.get(at + 27..start) else { return };
        let end = start + parts.iter().map(|p| *p as usize).sum::<usize>();
        let Some(page) = data.get_mut(at..end) else { return };
        page[22..26].fill(0);
        let sum = crc(page);
        page[22..26].copy_from_slice(&sum.to_le_bytes());
        at = end;
    }
}
