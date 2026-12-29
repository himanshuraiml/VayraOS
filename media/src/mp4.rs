//! MP4, the box around the sound in M4A files: finds where each packet is.

use alloc::string::String;
use alloc::vec::Vec;

use crate::webm::Block;
use crate::{read_exactly, Source};

/// Of all tables together: enough for a day.
const MAX_PACKETS: u64 = 5 << 20;
const MAX_BOXES: usize = 1000;
const MAX_TEXT: u64 = 64 * 1024;
const DAMAGED: &str = "this MP4 file is damaged";
const NO_SOUND: &str = "there is no sound in this file";
/// Pictures of one film: more than four hours of 60 a second.
const MAX_PICTURES: usize = 1 << 20;

type Result<T> = core::result::Result<T, String>;

pub fn number(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0, |n, b| n << 8 | *b as u64)
}

/// Name, and where its content is.
type Part = ([u8; 4], u64, u64);

/// The boxes between two places.
pub fn parts(source: &mut impl Source, mut at: u64, end: u64) -> Result<Vec<Part>> {
    let end = end.min(source.size());
    let mut all = Vec::new();
    while at + 8 <= end && all.len() < MAX_BOXES {
        let head = read_exactly(source, at, 16)?;
        let mut from = 8;
        let len = match number(&head[..4]) {
            0 => end - at,
            1 if head.len() == 16 => {
                from = 16;
                number(&head[8..])
            }
            len => len,
        };
        let next = at.checked_add(len).filter(|n| len >= from && *n <= end).ok_or(DAMAGED)?;
        all.push(([head[4], head[5], head[6], head[7]], at + from, next));
        at = next;
    }
    Ok(all)
}

/// Follows names into the boxes inside.
fn find(source: &mut impl Source, (mut from, mut to): (u64, u64), names: &[&[u8; 4]]) -> Result<Option<(u64, u64)>> {
    for name in names {
        match parts(source, from, to)?.into_iter().find(|p| p.0 == **name) {
            Some(part) => (from, to) = (part.1, part.2),
            None => return Ok(None),
        }
    }
    Ok(Some((from, to)))
}

pub struct Mp4 {
    /// What the decoder has to know.
    pub config: Vec<u8>,
    sizes: Vec<u32>,
    /// Where groups of packets begin, with the number of the first one.
    chunks: Vec<(u64, u32)>,
    /// The next packet.
    next: usize,
    /// Its chunk and place, if it follows on the last one.
    place: Option<(usize, u64)>,
    /// Samples to leave out at the start, and how many follow, if the file says so.
    pub skip: u64,
    pub length: Option<u64>,
}

/// The entries of a table, each of which has `len` bytes.
fn table(source: &mut impl Source, at: Option<(u64, u64)>, before: u64, len: u64) -> Result<Vec<u8>> {
    let (from, to) = at.ok_or(DAMAGED)?;
    let start = from + before;
    let count = number(&read_exactly(source, start - 4, 4)?);
    if count > MAX_PACKETS || start + count * len > to {
        return Err(DAMAGED.into());
    }
    let all = read_exactly(source, start, (count * len) as usize)?;
    if all.len() as u64 == count * len { Ok(all) } else { Err(DAMAGED.into()) }
}

/// The box with everything, and the first track of a kind.
#[allow(clippy::type_complexity)]
fn track_of(source: &mut impl Source, wanted: &[u8; 4]) -> Result<Option<((u64, u64), (u64, u64))>> {
    let whole = (0, source.size());
    let movie = find(source, whole, &[b"moov"])?.ok_or(DAMAGED)?;
    for (name, from, to) in parts(source, movie.0, movie.1)? {
        if name != *b"trak" {
            continue;
        }
        if let Some((place, _)) = find(source, (from, to), &[b"mdia", b"hdlr"])? {
            if read_exactly(source, place + 8, 4)? == wanted {
                return Ok(Some((movie, (from, to))));
            }
        }
    }
    Ok(None)
}

impl Mp4 {
    pub fn open(source: &mut impl Source) -> Result<Self> {
        let (movie, track) = track_of(source, b"soun")?.ok_or(NO_SOUND)?;
        let tables = find(source, track, &[b"mdia", b"minf", b"stbl"])?.ok_or(DAMAGED)?;
        let config = Self::config(source, tables)?;
        let mut own = Self::places(source, tables)?;
        own.config = config;
        if own.sizes.is_empty() || own.chunks.is_empty() {
            return Err(NO_SOUND.into());
        }
        own.edits(source, movie, track)?;
        if own.skip == 0 && own.length.is_none() {
            own.edits_of_itunes(source)?;
        }
        Ok(own)
    }

    /// Where the packets of a track are.
    fn places(source: &mut impl Source, tables: (u64, u64)) -> Result<Self> {
        let mut get = |name| find(source, tables, &[name]);
        let (sizes_at, groups_at, near, far) = (get(b"stsz")?, get(b"stsc")?, get(b"stco")?, get(b"co64")?);
        // All can have the same size, which stands before the table then.
        let from = sizes_at.ok_or(DAMAGED)?.0;
        let same = number(&read_exactly(source, from + 4, 4)?) as u32;
        let sizes = if same > 0 {
            let count = number(&read_exactly(source, from + 8, 4)?);
            if count > MAX_PACKETS {
                return Err(DAMAGED.into());
            }
            alloc::vec![same; count as usize]
        } else {
            table(source, sizes_at, 12, 4)?.chunks_exact(4).map(|b| number(b) as u32).collect()
        };
        let places = if near.is_some() { table(source, near, 8, 4)? } else { table(source, far, 8, 8)? };
        let places = places.chunks_exact(if near.is_some() { 4 } else { 8 }).map(number);
        // From this chunk on (counted from 1), each has so many packets.
        let groups = table(source, groups_at, 8, 12)?;
        let mut groups = groups.chunks_exact(12).map(|b| (number(&b[..4]), number(&b[4..8]))).peekable();
        let (mut chunks, mut first, mut count) = (Vec::new(), 0u64, 0);
        for (i, place) in places.enumerate() {
            while let Some((_, new)) = groups.next_if(|g| g.0 <= i as u64 + 1) {
                count = new;
            }
            if first >= sizes.len() as u64 {
                break;
            }
            chunks.push((place, first as u32));
            first += count;
        }
        Ok(Self { config: Vec::new(), sizes, chunks, next: 0, place: None, skip: 0, length: None })
    }

    /// What of the sound is really meant to be heard.
    fn edits(&mut self, source: &mut impl Source, movie: (u64, u64), track: (u64, u64)) -> Result<()> {
        // Units per second, of the whole or of the sound.
        let mut scale = |inside: (u64, u64), names: &[&[u8; 4]]| {
            let Some((from, _)) = find(source, inside, names)? else { return Ok(0) };
            let head = read_exactly(source, from, 24)?;
            let at = if head.first() == Some(&1) { 20 } else { 12 };
            Ok::<_, String>(head.get(at..at + 4).map_or(0, number))
        };
        let (whole, own) = (scale(movie, &[b"mvhd"])?, scale(track, &[b"mdia", b"mdhd"])?);
        let Some((from, _)) = find(source, track, &[b"edts", b"elst"])? else { return Ok(()) };
        let list = read_exactly(source, from, 28)?;
        let wide = list.first() == Some(&1);
        let (length, start) = if wide { (8..16, 16..24) } else { (8..12, 12..16) };
        // Only one simple cut is understood; more are rare in music.
        let (Some(1), Some(length), Some(start)) = (list.get(4..8).map(number), list.get(length), list.get(start)) else {
            return Ok(());
        };
        let (length, start) = (number(length), number(start));
        if start >> 31 == 0 && whole > 0 && own > 0 {
            self.skip = start;
            self.length = Some((length as u128 * own as u128 / whole as u128) as u64).filter(|l| *l > 0);
        }
        Ok(())
    }

    /// iTunes says the same as text: what comes before the sound, after it, and its length.
    fn edits_of_itunes(&mut self, source: &mut impl Source) -> Result<()> {
        let mut found = None;
        tags(source, 0, |name, data| {
            if name == b"----" {
                found = Some(data);
            }
        })?;
        let text = found.and_then(|t| String::from_utf8(t).ok()).unwrap_or_default();
        let mut numbers = text.split_whitespace().map(|n| u64::from_str_radix(n, 16).ok());
        if let (Some(Some(_)), Some(Some(before)), Some(Some(_)), Some(Some(length))) =
            (numbers.next(), numbers.next(), numbers.next(), numbers.next())
        {
            if before < 1 << 20 && length > 0 {
                (self.skip, self.length) = (before, Some(length));
            }
        }
        Ok(())
    }

    /// What the decoder of AAC has to know.
    pub fn config(source: &mut impl Source, tables: (u64, u64)) -> Result<Vec<u8>> {
        let (from, to) = find(source, tables, &[b"stsd"])?.ok_or(DAMAGED)?;
        let kinds = parts(source, from + 8, to)?;
        let (name, from, to) = *kinds.first().ok_or(DAMAGED)?;
        if name != *b"mp4a" {
            let name: String = name.iter().map(|b| if b.is_ascii_graphic() { *b as char } else { '?' }).collect();
            return Err(match &name[..] {
                "drms" | "enca" => "this file is protected and plays only in the app of the shop".into(),
                _ => alloc::format!("this file contains sound of the kind {name}, only AAC can be played"),
            });
        }
        // Files of QuickTime say more here.
        let more = match number(&read_exactly(source, from + 8, 2)?) {
            0 => 0,
            1 => 16,
            _ => 36,
        };
        let inside = (from + 28 + more, to);
        let found = match find(source, inside, &[b"esds"])? {
            None => find(source, inside, &[b"wave", b"esds"])?,
            found => found,
        };
        let (from, to) = found.ok_or(DAMAGED)?;
        let data = read_exactly(source, from + 4, (to - from).min(1000) as usize)?;
        description(&data).ok_or(DAMAGED.into())
    }

    /// The next packet: where it is, and its size.
    pub fn packet(&mut self) -> Option<(u64, usize)> {
        let size = *self.sizes.get(self.next)? as u64;
        let (chunk, at) = match self.place {
            Some((chunk, at)) if self.chunks.get(chunk + 1).is_none_or(|c| c.1 as usize > self.next) => (chunk, at),
            _ => {
                let chunk = self.chunks.partition_point(|c| c.1 as usize <= self.next).checked_sub(1)?;
                let (place, first) = self.chunks[chunk];
                let before: u64 = self.sizes[first as usize..self.next].iter().map(|s| *s as u64).sum();
                (chunk, place.saturating_add(before))
            }
        };
        self.place = Some((chunk, at.saturating_add(size)));
        self.next += 1;
        Some((at, size as usize))
    }

    pub fn count(&self) -> u64 {
        self.sizes.len() as u64
    }

    pub fn go_to(&mut self, packet: u64) {
        (self.next, self.place) = (packet as usize, None);
    }
}

/// The box that describes pictures of this kind.
pub fn config_name(kind: &[u8; 4]) -> &'static [u8; 4] {
    match kind {
        b"avc1" | b"avc3" => b"avcC",
        b"hvc1" | b"hev1" => b"hvcC",
        _ => b"av1C",
    }
}

/// What a file says about its pictures.
pub struct Kind {
    pub kind: [u8; 4],
    pub size: (u32, u32),
    pub config: Vec<u8>,
}

/// The pictures of a film.
pub struct Pictures {
    places: Mp4,
    /// When each is shown, in milliseconds. They are in the order of decoding.
    times: Vec<u32>,
    /// Those with which one can start, from 0 on. `None`: all.
    keys: Option<Vec<u32>>,
    /// In milliseconds.
    pub length: Option<u64>,
}

impl Pictures {
    /// `None` if it has none.
    pub fn open(source: &mut impl Source) -> Result<Option<(Self, Kind)>> {
        let Some((movie, track)) = track_of(source, b"vide")? else { return Ok(None) };
        let tables = find(source, track, &[b"mdia", b"minf", b"stbl"])?.ok_or(DAMAGED)?;
        let (from, to) = find(source, tables, &[b"stsd"])?.ok_or(DAMAGED)?;
        let (kind, from, to) = *parts(source, from + 8, to)?.first().ok_or(DAMAGED)?;
        let size = read_exactly(source, from + 24, 4)?;
        let size = (number(size.get(..2).ok_or(DAMAGED)?) as u32, number(size.get(2..).ok_or(DAMAGED)?) as u32);
        let config = match find(source, (from + 78, to), &[config_name(&kind)]) {
            Ok(Some((from, to))) => read_exactly(source, from, (to - from).min(MAX_TEXT) as usize)?,
            _ => Vec::new(),
        };
        let mut places = Mp4::places(source, tables)?;
        places.edits(source, movie, track)?;
        let count = places.sizes.len().min(MAX_PICTURES);
        places.sizes.truncate(count);

        let head = find(source, track, &[b"mdia", b"mdhd"])?.ok_or(DAMAGED)?;
        let head = read_exactly(source, head.0, 24)?;
        let at = if head.first() == Some(&1) { 20 } else { 12 };
        let steps = head.get(at..at + 4).map(number).filter(|s| *s > 0).ok_or(DAMAGED)?;
        let ms = |time: u64| (time as u128 * 1000 / steps as u128).min(u32::MAX as u128) as u32;
        // Both say how many follow with the same value.
        let runs = |all: Vec<u8>| all.chunks_exact(8).map(|b| (number(&b[..4]), number(&b[4..]))).collect::<Vec<_>>();
        let lasts = find(source, tables, &[b"stts"])?;
        let lasts = runs(table(source, lasts, 8, 8)?);
        let later = match find(source, tables, &[b"ctts"])? {
            Some(at) => runs(table(source, Some(at), 8, 8)?),
            None => Vec::new(),
        };
        let each = |runs: Vec<(u64, u64)>| runs.into_iter().flat_map(|(count, value)| core::iter::repeat_n(value, count.min(MAX_PICTURES as u64) as usize));
        let (mut time, mut times) = (0u64, Vec::with_capacity(count));
        let mut later = each(later);
        for last in each(lasts).take(count) {
            // It may be negative.
            let shift = later.next().unwrap_or(0) as u32 as i32 as i64;
            times.push(ms(time.saturating_add_signed(shift).saturating_sub(places.skip)));
            time = time.saturating_add(last);
        }
        let keys = match find(source, tables, &[b"stss"])? {
            Some(at) => {
                let mut keys: Vec<u32> = table(source, Some(at), 8, 4)?.chunks_exact(4).map(|b| (number(b) as u32).saturating_sub(1)).collect();
                keys.sort_unstable();
                Some(keys)
            }
            None => None,
        };
        let length = Some(ms(places.length.unwrap_or(time.saturating_sub(places.skip))) as u64).filter(|l| *l > 0);
        Ok(Some((Self { places, times, keys, length }, Kind { kind, size, config })))
    }

    pub fn next(&mut self) -> Option<Block> {
        let i = self.places.next;
        let time = *self.times.get(i)? as u64;
        let (at, len) = self.places.packet()?;
        let is_key = self.keys.as_ref().is_none_or(|k| k.binary_search(&(i as u32)).is_ok());
        Some(Block { time, is_key, at, len })
    }

    /// To the last one with which one can start and that is not later than this.
    pub fn seek(&mut self, ms: u64) {
        // Only the times of these always grow.
        let is_before = |i: usize| self.times.get(i).is_some_and(|t| *t as u64 <= ms);
        let i = match &self.keys {
            Some(keys) => keys.partition_point(|k| is_before(*k as usize)).checked_sub(1).map_or(0, |at| keys[at]),
            None => self.times.partition_point(|t| *t as u64 <= ms).saturating_sub(1) as u32,
        };
        self.places.go_to(i as u64);
    }
}

/// Finds the setup of the decoder in a description, which has parts within parts.
fn description(mut data: &[u8]) -> Option<Vec<u8>> {
    // Each has a kind and a length in groups of 7 bits.
    let head = |data: &mut &[u8]| {
        let (kind, mut rest) = data.split_first()?;
        let mut len = 0;
        for _ in 0..4 {
            let (b, after) = rest.split_first()?;
            (rest, len) = (after, len << 7 | (b & 0x7F) as usize);
            if b & 0x80 == 0 {
                break;
            }
        }
        *data = rest;
        Some((*kind, len))
    };
    if head(&mut data)?.0 != 3 {
        return None;
    }
    let flags = *data.get(2)?;
    data = data.get(3..)?;
    if flags & 0x80 != 0 {
        data = data.get(2..)?;
    }
    if flags & 0x40 != 0 {
        data = data.get(1 + *data.first()? as usize..)?;
    }
    if flags & 0x20 != 0 {
        data = data.get(2..)?;
    }
    if head(&mut data)?.0 != 4 || !matches!(data.first()?, 0x40 | 0x66..=0x68) {
        return None;
    }
    data = data.get(13..)?;
    let (kind, len) = head(&mut data)?;
    (kind == 5).then_some(data.get(..len)?.to_vec())
}

/// Whether this is the start of such a file.
pub fn is_mp4(start: &[u8]) -> bool {
    start.get(4..8) == Some(b"ftyp")
}

/// Calls `take` with the name and content of each text and picture about the music, and with
/// the lengths that iTunes writes, as `----`.
pub fn tags(source: &mut impl Source, max_picture: u64, mut take: impl FnMut(&[u8; 4], Vec<u8>)) -> Result<()> {
    let whole = (0, source.size());
    let Some((from, to)) = find(source, whole, &[b"moov", b"udta", b"meta"])? else { return Ok(()) };
    // A number stands before what is in this one, but not always.
    let from = if read_exactly(source, from + 4, 4)? == b"hdlr" { from } else { from + 4 };
    let Some((from, to)) = find(source, (from, to), &[b"ilst"])? else { return Ok(()) };
    for (name, from, to) in parts(source, from, to)? {
        let most = match &name {
            b"\xA9nam" | b"\xA9ART" | b"\xA9alb" => MAX_TEXT,
            b"covr" => max_picture,
            b"----" => match find(source, (from, to), &[b"name"])? {
                Some((from, _)) if read_exactly(source, from + 4, 8)? == b"iTunSMPB" => MAX_TEXT,
                _ => continue,
            },
            _ => continue,
        };
        if let Some((from, to)) = find(source, (from, to), &[b"data"])? {
            let from = from + 8;
            if from < to && to - from < most {
                take(&name, read_exactly(source, from, (to - from) as usize)?);
            }
        }
    }
    Ok(())
}
