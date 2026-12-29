//! WebM and Matroska: elements within elements. Finds where the packets of one track are.

use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::vec::Vec;

use crate::{read_exactly, Source};

type Result<T> = core::result::Result<T, String>;

const DAMAGED: &str = "this WebM file is damaged";
/// Of what describes the file.
const MAX_HEAD: u64 = 1 << 20;
const MAX_CUES: u64 = 8 << 20;
/// Elements that are passed by at once, and those within a group.
const MAX_STEPS: usize = 200_000;
const MAX_INSIDE: usize = 1000;
/// The sizes of packets that stand together are among so many bytes.
const MAX_SIZES: usize = 4096;

pub mod id {
    pub const SEGMENT: u32 = 0x1853_8067;
    pub const SEEK_HEAD: u32 = 0x114D_9B74;
    pub const INFO: u32 = 0x1549_A966;
    pub const TRACKS: u32 = 0x1654_AE6B;
    pub const CUES: u32 = 0x1C53_BB6B;
    pub const CLUSTER: u32 = 0x1F43_B675;
    pub const TIMECODE: u32 = 0xE7;
    pub const SIMPLE_BLOCK: u32 = 0xA3;
    pub const GROUP: u32 = 0xA0;
    pub const BLOCK: u32 = 0xA1;
    pub const REFERENCE: u32 = 0xFB;
}

pub fn is_webm(start: &[u8]) -> bool {
    start.starts_with(&[0x1A, 0x45, 0xDF, 0xA3])
}

pub fn number(data: &[u8]) -> u64 {
    data.iter().fold(0, |n, b| n << 8 | *b as u64)
}

pub fn float(data: &[u8]) -> f64 {
    match data.len() {
        4 => f32::from_bits(number(data) as u32) as f64,
        8 => f64::from_bits(number(data)),
        _ => 0.0,
    }
}

/// A number that says itself how long it is, and that length. `None` as number: all bits
/// are set.
pub fn vint(data: &[u8]) -> Option<(Option<u64>, usize)> {
    let len = data.first()?.leading_zeros() as usize + 1;
    let value = number(data.get(..len).filter(|_| len <= 8)?) & ((1 << (7 * len)) - 1);
    Some(((value != (1 << (7 * len)) - 1).then_some(value), len))
}

/// Name, start of the content and its size, both from the start of `data`.
pub fn head(data: &[u8]) -> Option<(u32, usize, Option<u64>)> {
    let len = data.first()?.leading_zeros() as usize + 1;
    let name = number(data.get(..len).filter(|_| len <= 4)?) as u32;
    let (size, more) = vint(&data[len..])?;
    Some((name, len + more, size))
}

/// The elements in something small.
pub struct Inside<'a>(pub &'a [u8]);

impl<'a> Iterator for Inside<'a> {
    type Item = (u32, &'a [u8]);

    fn next(&mut self) -> Option<Self::Item> {
        let (name, from, size) = head(self.0)?;
        let rest = &self.0[from..];
        let (content, rest) = rest.split_at(size.map_or(rest.len(), |s| s.min(rest.len() as u64) as usize));
        self.0 = rest;
        Some((name, content))
    }
}

/// One in the file. `to`: `None` if it does not say how long it is.
struct Element {
    name: u32,
    from: u64,
    to: Option<u64>,
}

fn element(source: &mut impl Source, at: u64, end: u64) -> Result<Option<Element>> {
    if at >= end {
        return Ok(None);
    }
    let Some((name, before, size)) = head(&read_exactly(source, at, 12)?) else { return Ok(None) };
    let from = at + before as u64;
    Ok(Some(Element { name, from, to: size.map(|s| from.saturating_add(s).min(end)) }))
}

#[derive(Debug, Clone, Default)]
pub struct Track {
    pub number: u64,
    pub kind: u64,
    /// Such as `V_VP9`.
    pub codec: String,
    /// What its decoder has to know.
    pub config: Vec<u8>,
    pub size: (u32, u32),
    pub rate: f64,
    pub channels: u64,
    /// Nanoseconds of each packet, if it says that.
    pub lasts: u64,
    /// Encrypted, or packed once more.
    pub is_wrapped: bool,
}

pub const PICTURES: u64 = 1;
pub const SOUND: u64 = 2;

impl Track {
    pub fn read(data: &[u8]) -> Self {
        let mut track = Self { rate: 8000.0, channels: 1, ..Self::default() };
        for (name, content) in Inside(data) {
            match name {
                0xD7 => track.number = number(content),
                0x83 => track.kind = number(content),
                0x86 => track.codec = String::from_utf8_lossy(content).trim_end_matches('\0').into(),
                0x63A2 => track.config = content.to_vec(),
                0x23_E383 => track.lasts = number(content),
                0x6D80 => track.is_wrapped = true,
                0xE0 => for (name, content) in Inside(content) {
                    match name {
                        0xB0 => track.size.0 = number(content) as u32,
                        0xBA => track.size.1 = number(content) as u32,
                        _ => {}
                    }
                },
                0xE1 => for (name, content) in Inside(content) {
                    match name {
                        0xB5 => track.rate = float(content),
                        0x9F => track.channels = number(content),
                        _ => {}
                    }
                },
                _ => {}
            }
        }
        track
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Block {
    /// In milliseconds.
    pub time: u64,
    pub is_key: bool,
    pub at: u64,
    pub len: usize,
}

pub struct Webm {
    /// Nanoseconds of one step of time.
    scale: u64,
    /// Where everything is.
    segment: (u64, u64),
    first: u64,
    track: u64,
    /// In milliseconds.
    pub length: Option<u64>,
    cues_at: Option<u64>,
    /// Times in milliseconds, and the clusters for them.
    cues: Option<Vec<(u64, u64)>>,
    /// The next element, and the time of its cluster.
    place: (u64, u64),
    /// Of a block with several.
    more: VecDeque<Block>,
}

impl Webm {
    /// `None` if it has no track of this kind.
    pub fn open(source: &mut impl Source, kind: u64) -> Result<Option<(Self, Track)>> {
        let size = source.size();
        let start = element(source, 0, size)?.and_then(|e| e.to).ok_or(DAMAGED)?;
        let segment = element(source, start, size)?.filter(|e| e.name == id::SEGMENT).ok_or(DAMAGED)?;
        let (from, end) = (segment.from, segment.to.unwrap_or(size));
        let mut own = Self {
            scale: 1_000_000,
            segment: (from, end),
            first: 0,
            track: 0,
            length: None,
            cues_at: None,
            cues: None,
            place: (0, 0),
            more: VecDeque::new(),
        };
        let (mut at, mut track, mut length) = (from, None, 0.0);
        for _ in 0..MAX_INSIDE {
            let e = element(source, at, end)?.ok_or(DAMAGED)?;
            if e.name == id::CLUSTER {
                own.first = at;
                break;
            }
            let to = e.to.ok_or(DAMAGED)?;
            if matches!(e.name, id::SEEK_HEAD | id::INFO | id::TRACKS) {
                if to - e.from > MAX_HEAD {
                    return Err(DAMAGED.into());
                }
                let data = read_exactly(source, e.from, (to - e.from) as usize)?;
                match e.name {
                    id::SEEK_HEAD => own.find_cues(&data),
                    id::INFO => for (name, content) in Inside(&data) {
                        match name {
                            0x2A_D7B1 => own.scale = number(content).clamp(1, 1_000_000_000),
                            0x4489 => length = float(content),
                            _ => {}
                        }
                    },
                    _ => track = track.or_else(|| Inside(&data).filter(|e| e.0 == 0xAE).map(|e| Track::read(e.1)).find(|t| t.kind == kind)),
                }
            } else if e.name == id::CUES {
                own.cues_at = Some(at);
            }
            at = to;
        }
        if own.first == 0 {
            return Err(DAMAGED.into());
        }
        own.length = Some(length * own.scale as f64 / 1e6).filter(|l| *l >= 1.0 && *l < 1e12).map(|l| l as u64);
        own.place = (own.first, 0);
        Ok(track.map(|track: Track| {
            own.track = track.number;
            (own, track)
        }))
    }

    fn find_cues(&mut self, data: &[u8]) {
        for (_, seek) in Inside(data).filter(|e| e.0 == 0x4DBB) {
            let find = |name| Inside(seek).find(|e| e.0 == name).map(|e| number(e.1));
            if find(0x53AB) == Some(id::CUES as u64) {
                self.cues_at = find(0x53AC).and_then(|at| at.checked_add(self.segment.0));
            }
        }
    }

    fn ms(&self, steps: u64) -> u64 {
        (steps as u128 * self.scale as u128 / 1_000_000).min(u64::MAX as u128 >> 1) as u64
    }

    fn load_cues(&mut self, source: &mut impl Source) -> Result<()> {
        let mut cues = Vec::new();
        // Without them it takes longer, but it works.
        self.cues = Some(Vec::new());
        let Some(at) = self.cues_at else { return Ok(()) };
        let Some(e) = element(source, at, self.segment.1)?.filter(|e| e.name == id::CUES) else { return Ok(()) };
        let Some(len) = e.to.map(|to| to - e.from).filter(|l| *l <= MAX_CUES) else { return Ok(()) };
        for (_, point) in Inside(&read_exactly(source, e.from, len as usize)?).filter(|e| e.0 == 0xBB) {
            let time = Inside(point).find(|e| e.0 == 0xB3).map_or(0, |e| number(e.1));
            let place = Inside(point).filter(|e| e.0 == 0xB7).flat_map(|e| Inside(e.1)).find(|e| e.0 == 0xF1);
            if let Some(at) = place.and_then(|p| number(p.1).checked_add(self.segment.0)).filter(|at| *at < self.segment.1) {
                cues.push((self.ms(time), at));
            }
        }
        cues.sort_unstable();
        self.cues = Some(cues);
        Ok(())
    }

    /// The next packet of the track.
    pub fn next(&mut self, source: &mut impl Source) -> Result<Option<Block>> {
        for _ in 0..MAX_STEPS {
            if let Some(block) = self.more.pop_front() {
                return Ok(Some(block));
            }
            let Some(e) = element(source, self.place.0, self.segment.1)? else { return Ok(None) };
            if e.name == id::CLUSTER {
                // What is in it follows, however long it is.
                self.place = (e.from, 0);
                continue;
            }
            let to = e.to.ok_or(DAMAGED)?;
            self.place.0 = to;
            match e.name {
                id::TIMECODE => self.place.1 = number(&read_exactly(source, e.from, (to - e.from).min(8) as usize)?),
                id::SIMPLE_BLOCK => self.block(source, (e.from, to), None)?,
                id::GROUP => {
                    let (mut at, mut block, mut is_key) = (e.from, None, true);
                    for _ in 0..MAX_INSIDE {
                        let Some(e) = element(source, at, to)? else { break };
                        at = e.to.ok_or(DAMAGED)?;
                        match e.name {
                            id::BLOCK => block = Some((e.from, at)),
                            id::REFERENCE => is_key = false,
                            _ => {}
                        }
                    }
                    if let Some(block) = block {
                        self.block(source, block, Some(is_key))?;
                    }
                }
                _ => {}
            }
        }
        Err(DAMAGED.into())
    }

    /// Adds its packets to `more`. Damaged ones are left out.
    fn block(&mut self, source: &mut impl Source, (from, to): (u64, u64), is_key: Option<bool>) -> Result<()> {
        let data = read_exactly(source, from, (to - from).min(16) as usize)?;
        let Some((Some(track), len)) = vint(&data) else { return Ok(()) };
        let Some(&[a, b, flags]) = data.get(len..len + 3) else { return Ok(()) };
        if track != self.track {
            return Ok(());
        }
        let time = self.ms(self.place.1.saturating_add_signed(i16::from_be_bytes([a, b]) as i64));
        let is_key = is_key.unwrap_or(flags & 0x80 != 0);
        let from = from + len as u64 + 3;
        let all = (to - from) as usize;
        let mut add = |at: usize, len: usize| self.more.push_back(Block { time, is_key, at: from + at as u64, len });
        if flags & 6 == 0 {
            add(0, all);
            return Ok(());
        }
        let sizes = read_exactly(source, from, all.min(MAX_SIZES))?;
        if let Some((mut at, lens)) = sizes_of(&sizes, flags >> 1 & 3, all) {
            for len in lens {
                add(at, len);
                at += len;
            }
        }
        Ok(())
    }

    /// To the last packet with which one can start and that is not later than this.
    pub fn seek(&mut self, source: &mut impl Source, ms: u64) -> Result<()> {
        if self.cues.is_none() {
            self.load_cues(source)?;
        }
        let cues = self.cues.as_deref().unwrap_or(&[]);
        let mut places: Vec<u64> = cues.iter().take_while(|c| c.0 <= ms).map(|c| c.1).collect();
        if cues.is_empty() {
            places = self.clusters_before(source, ms)?;
        }
        // Mostly the last one is right. If not, it goes back further each time.
        let mut back = 1;
        loop {
            let at = places.len().checked_sub(back).map_or(self.first, |i| places[i]);
            self.go((at, 0));
            let (mut best, mut found) = (self.place, false);
            loop {
                let before = self.place;
                match self.next(source)? {
                    Some(b) if b.time > ms => break,
                    Some(b) if b.is_key => (best, found) = (before, true),
                    Some(_) => {}
                    None => break,
                }
                self.more.clear();
            }
            self.go(best);
            if found || at <= self.first {
                return Ok(());
            }
            back *= 2;
        }
    }

    pub fn place(&self) -> (u64, u64) {
        self.place
    }

    pub fn go(&mut self, place: (u64, u64)) {
        self.place = place;
        self.more.clear();
    }

    /// Looks from cluster to cluster.
    fn clusters_before(&self, source: &mut impl Source, ms: u64) -> Result<Vec<u64>> {
        let (mut at, mut all) = (self.first, Vec::new());
        for _ in 0..MAX_STEPS {
            let Some(e) = element(source, at, self.segment.1)? else { break };
            if e.name == id::CLUSTER {
                let Some(first) = element(source, e.from, self.segment.1)?.filter(|f| f.name == id::TIMECODE) else { break };
                if self.ms(number(&read_exactly(source, first.from, first.to.map_or(0, |to| (to - first.from).min(8)) as usize)?)) > ms {
                    break;
                }
                all.push(at);
            }
            let Some(to) = e.to else { break };
            at = to;
        }
        Ok(all)
    }
}

/// Where the first of several packets begins, and how long each is.
pub fn sizes_of(data: &[u8], how: u8, all: usize) -> Option<(usize, Vec<usize>)> {
    let count = *data.first()? as usize + 1;
    let (mut at, mut sizes) = (1, Vec::new());
    if how == 2 {
        // All have the same size.
        return Some((1, alloc::vec![(all - 1) / count; count]));
    }
    for i in 0..count - 1 {
        if how == 1 {
            let mut size = 0;
            loop {
                let b = *data.get(at)?;
                (at, size) = (at + 1, size + b as usize);
                if b < 255 {
                    break;
                }
            }
            sizes.push(size);
        } else {
            let (value, len) = vint(data.get(at..)?)?;
            at += len;
            // All but the first are said as the difference to the last one.
            let value = value? as i64;
            let size = if i == 0 { value } else { sizes[i - 1] as i64 + value - ((1 << (7 * len - 1)) - 1) };
            sizes.push(usize::try_from(size).ok().filter(|s| *s <= all)?);
        }
    }
    let used = sizes.iter().sum::<usize>() + at;
    sizes.push(all.checked_sub(used)?);
    Some((at, sizes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packets_that_stand_together_are_told_apart() {
        assert_eq!(sizes_of(&[2, 255, 45, 10], 1, 1000), Some((4, Vec::from([300, 10, 686]))));
        assert_eq!(sizes_of(&[2], 2, 31), Some((1, Vec::from([10, 10, 10]))));
        // 800, then 300 less: the example of the specification.
        assert_eq!(sizes_of(&[2, 0x43, 0x20, 0x5E, 0xD3], 3, 1805), Some((5, Vec::from([800, 500, 500]))));
        for how in [1, 3] {
            assert_eq!(sizes_of(&[2, 0xBF, 0xBF], how, 20), None);
        }
        assert_eq!(sizes_of(&[], 1, 20), None);
    }

    #[test]
    fn numbers_say_how_long_they_are() {
        assert_eq!(vint(&[0x81]), Some((Some(1), 1)));
        assert_eq!(vint(&[0x40, 0x02, 9]), Some((Some(2), 2)));
        assert_eq!(vint(&[0xFF]), Some((None, 1)));
        assert_eq!(vint(&[0x01, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF]), Some((None, 8)));
        assert_eq!((vint(&[0]), vint(&[0x40]), vint(&[])), (None, None, None));
    }
}
