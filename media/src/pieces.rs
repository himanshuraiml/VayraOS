//! Films that arrive in pieces, cut anywhere, as the scripts of pages hand them over: WebM, and
//! MP4 with fragments. Takes out descriptions of the tracks and what is to be decoded.

use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::vec::Vec;

use crate::mp4::{self, number};
use crate::webm::{self, head, id, vint, Inside};
use crate::units::Setup;
use crate::{Codec, Source};

type Result<T> = core::result::Result<T, String>;

const DAMAGED: &str = "this piece of a film is damaged";
/// Of something that must be there completely before it is looked at.
const MAX_WHOLE: u64 = 32 << 20;
/// Of one fragment.
const MAX_SAMPLES: usize = 100_000;
const MAX_TRACKS: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Pictures(Codec),
    Aac,
    Opus,
    Vorbis,
}

/// A track, as its beginning describes it.
#[derive(Debug, Clone, PartialEq)]
pub struct About {
    pub number: u64,
    pub kind: Kind,
    /// What the decoder of sound has to know, and that of pictures.
    pub config: Vec<u8>,
    pub setup: Setup,
    pub size: (u32, u32),
}

/// One packet for a decoder. Times are in microseconds.
#[derive(Debug, Clone, PartialEq)]
pub struct Piece {
    pub track: u64,
    pub time: i64,
    /// Grows in the order of decoding by as much as the times do, if it is said.
    pub decoded: Option<i64>,
    /// How long it is seen or heard, if that is said.
    pub lasts: Option<u64>,
    pub is_key: bool,
    pub data: Vec<u8>,
}

#[derive(Debug, PartialEq)]
pub enum Found {
    Tracks(Vec<About>),
    Piece(Piece),
}

pub struct Parser {
    /// Not dealt with yet, and where that begins, counted from the first byte ever.
    data: Vec<u8>,
    base: u64,
    /// So much of what follows is of no use.
    skip: u64,
    container: Container,
    /// What the film says about its length, in milliseconds.
    pub length: Option<u64>,
}

enum Container {
    Webm(Webm),
    Mp4(Mp4),
}

/// What to do next.
enum Next {
    /// So many bytes are done.
    Done(usize),
    /// The same, and so many that follow are not needed.
    Skip(usize, u64),
    /// More bytes are needed; so many are done.
    Wait(usize),
}

impl Parser {
    pub fn new(is_webm: bool) -> Self {
        let container = if is_webm { Container::Webm(Webm::default()) } else { Container::Mp4(Mp4::default()) };
        Self { data: Vec::new(), base: 0, skip: 0, container, length: None }
    }

    /// Forgets what is not complete; a new piece begins.
    pub fn restart(&mut self) {
        self.base += self.data.len() as u64;
        self.data = Vec::new();
        self.skip = 0;
        match &mut self.container {
            Container::Webm(w) => w.time = 0,
            Container::Mp4(m) => (m.samples, m.inside) = (VecDeque::new(), None),
        }
    }

    pub fn add(&mut self, new: &[u8], found: &mut Vec<Found>) -> Result<()> {
        self.data.extend_from_slice(new);
        let mut at = 0;
        loop {
            let skipped = self.skip.min((self.data.len() - at) as u64);
            (at, self.skip) = (at + skipped as usize, self.skip - skipped);
            if at == self.data.len() {
                break;
            }
            let (rest, here) = (&self.data[at..], self.base + at as u64);
            let next = match &mut self.container {
                Container::Webm(w) => w.next(rest, found, &mut self.length)?,
                Container::Mp4(m) => m.next(rest, here, found, &mut self.length)?,
            };
            match next {
                Next::Done(len) => at += len,
                Next::Skip(len, more) => (at, self.skip) = (at + len, more),
                Next::Wait(len) => {
                    at += len;
                    break;
                }
            }
        }
        self.data.drain(..at);
        self.base += at as u64;
        Ok(())
    }
}

// --- WebM ---

struct Webm {
    /// Nanoseconds of one step.
    scale: u64,
    /// Of the cluster, in steps.
    time: u64,
    /// Numbers of the tracks, and nanoseconds that each packet lasts, if that is said.
    tracks: Vec<(u64, u64)>,
}

impl Default for Webm {
    fn default() -> Self {
        Self { scale: 1_000_000, time: 0, tracks: Vec::new() }
    }
}

impl Webm {
    fn next(&mut self, data: &[u8], found: &mut Vec<Found>, length: &mut Option<u64>) -> Result<Next> {
        let Some((name, from, size)) = head(data) else {
            return if data.len() >= 12 { Err(DAMAGED.into()) } else { Ok(Next::Wait(0)) };
        };
        if matches!(name, id::SEGMENT | id::CLUSTER) {
            // What is in it follows, however long it is.
            return Ok(Next::Done(from));
        }
        let size = size.ok_or(DAMAGED)?;
        if !matches!(name, id::INFO | id::TRACKS | id::TIMECODE | id::SIMPLE_BLOCK | id::GROUP) {
            return Ok(Next::Skip(from, size));
        }
        if size > MAX_WHOLE {
            return Err(DAMAGED.into());
        }
        let Some(content) = data.get(from..from + size as usize) else { return Ok(Next::Wait(0)) };
        match name {
            id::INFO => {
                self.scale = Inside(content).find(|e| e.0 == 0x2A_D7B1).map_or(1_000_000, |e| webm::number(e.1).clamp(1, 1_000_000_000));
                let all = Inside(content).find(|e| e.0 == 0x4489).map(|e| webm::float(e.1) * self.scale as f64 / 1e6);
                *length = all.filter(|l| *l >= 1.0 && *l < 1e12).map(|l| l as u64);
            }
            id::TRACKS => {
                let tracks: Vec<webm::Track> = Inside(content).filter(|e| e.0 == 0xAE).take(MAX_TRACKS).map(|e| webm::Track::read(e.1)).collect();
                self.tracks = tracks.iter().map(|t| (t.number, t.lasts)).collect();
                found.push(Found::Tracks(tracks.into_iter().filter(|t| matches!(t.kind, webm::PICTURES | webm::SOUND)).map(about).collect::<Result<_>>()?));
            }
            id::TIMECODE => self.time = webm::number(content.get(..8).unwrap_or(content)),
            id::SIMPLE_BLOCK => self.block(content, None, None, found),
            _ => {
                let find = |name| Inside(content).find(|e| e.0 == name).map(|e| e.1);
                let lasts = find(0x9B).map(|b| self.micros(webm::number(b) as i64) as u64);
                if let Some(block) = find(id::BLOCK) {
                    self.block(block, Some(find(id::REFERENCE).is_none()), lasts, found);
                }
            }
        }
        Ok(Next::Done(from + size as usize))
    }

    fn micros(&self, steps: i64) -> i64 {
        // Longer than any film; adding to it does no harm.
        (steps as i128 * self.scale as i128 / 1000).clamp(0, 1 << 60) as i64
    }

    /// Damaged ones are left out.
    fn block(&self, data: &[u8], is_key: Option<bool>, lasts: Option<u64>, found: &mut Vec<Found>) {
        let Some((Some(track), len)) = vint(data) else { return };
        let Some((&[a, b, flags], content)) = data[len..].split_first_chunk::<3>() else { return };
        let Some(&(_, each)) = self.tracks.iter().find(|t| t.0 == track) else { return };
        let time = self.micros((self.time.min(1 << 50) as i64).saturating_add(i16::from_be_bytes([a, b]) as i64));
        let is_key = is_key.unwrap_or(flags & 0x80 != 0);
        let each = (each / 1000).min(10_000_000);
        let mut add = |i: usize, data: &[u8], lasts: Option<u64>| {
            // Those that stand together are told apart by their time, at least.
            let time = time + i as i64 * each.max(1) as i64;
            found.push(Found::Piece(Piece { track, time, decoded: None, lasts: lasts.or(Some(each).filter(|e| *e > 0)), is_key, data: data.to_vec() }));
        };
        if flags & 6 == 0 {
            return add(0, content, lasts);
        }
        if content.is_empty() {
            return;
        }
        let Some((mut at, lens)) = webm::sizes_of(content, flags >> 1 & 3, content.len()) else { return };
        for (i, len) in lens.into_iter().enumerate() {
            let Some(data) = content.get(at..at + len) else { return };
            add(i, data, None);
            at += len;
        }
    }
}

fn about(track: webm::Track) -> Result<About> {
    if track.is_wrapped {
        return Err("this film is protected".into());
    }
    let kind = match &track.codec[..] {
        "V_AV1" => Kind::Pictures(Codec::Av1),
        "V_VP8" => Kind::Pictures(Codec::Vp8),
        "V_VP9" => Kind::Pictures(Codec::Vp9),
        "V_MPEG4/ISO/AVC" => Kind::Pictures(Codec::H264),
        "V_MPEGH/ISO/HEVC" => Kind::Pictures(Codec::H265),
        "A_OPUS" => Kind::Opus,
        "A_VORBIS" => Kind::Vorbis,
        "A_AAC" => Kind::Aac,
        other => return Err(alloc::format!("{} cannot be played", printable(other.as_bytes()))),
    };
    let (config, setup) = match kind {
        Kind::Pictures(codec) => (Vec::new(), Setup::of(codec, &track.config).ok_or(DAMAGED)?),
        _ => (track.config, Setup::default()),
    };
    Ok(About { number: track.number, kind, config, setup, size: track.size })
}

fn printable(name: &[u8]) -> String {
    name.iter().take(40).map(|b| if b.is_ascii_graphic() { *b as char } else { '?' }).collect()
}

// --- MP4 ---

/// What a fragment does not say itself.
#[derive(Debug, Clone, Copy, Default)]
struct Usual {
    lasts: u32,
    size: u32,
    flags: u32,
}

struct Track {
    number: u64,
    /// Units of time per second.
    steps: u64,
    /// So much of its beginning is not to be heard or seen, in these units.
    before: i64,
    usual: Usual,
}

struct Sample {
    track: u64,
    at: u64,
    len: u32,
    time: i64,
    decoded: i64,
    lasts: u64,
    is_key: bool,
}

#[derive(Default)]
struct Mp4 {
    tracks: Vec<Track>,
    /// Those of the last fragment that are still to come, in the order in which they stand.
    samples: VecDeque<Sample>,
    /// Within the data: up to where.
    inside: Option<u64>,
}

/// The boxes in something small.
struct Boxes<'a>(&'a [u8]);

impl<'a> Iterator for Boxes<'a> {
    type Item = ([u8; 4], &'a [u8]);

    fn next(&mut self) -> Option<Self::Item> {
        let (name, from, size) = head_of_box(self.0)?;
        let end = size.map_or(self.0.len(), |s| s.min(self.0.len() as u64) as usize);
        let content = self.0.get(from..end)?;
        self.0 = &self.0[end..];
        Some((name, content))
    }
}

/// Name, start of the content, and size with the head. `None` as size: up to the end.
fn head_of_box(data: &[u8]) -> Option<([u8; 4], usize, Option<u64>)> {
    let (head, _) = data.split_first_chunk::<8>()?;
    let name = [head[4], head[5], head[6], head[7]];
    match number(&head[..4]) {
        0 => Some((name, 8, None)),
        1 => Some((name, 16, Some(number(data.get(8..16)?)))),
        size => Some((name, 8, Some(size))),
    }
}

fn find<'a>(mut data: &'a [u8], names: &[&[u8; 4]]) -> Option<&'a [u8]> {
    for name in names {
        data = Boxes(data).find(|b| b.0 == **name)?.1;
    }
    Some(data)
}

/// Something small as a file.
struct Slice<'a>(&'a [u8]);

impl Source for Slice<'_> {
    fn size(&self) -> u64 {
        self.0.len() as u64
    }

    fn read(&mut self, at: u64) -> Result<Vec<u8>> {
        Ok(self.0.get(at.min(self.size()) as usize..).unwrap_or(&[]).iter().take(1024).copied().collect())
    }
}

fn micros(time: i64, steps: u64) -> i64 {
    (time as i128 * 1_000_000 / steps.max(1) as i128).clamp(-(1 << 60), 1 << 60) as i64
}

impl Mp4 {
    fn next(&mut self, data: &[u8], here: u64, found: &mut Vec<Found>, length: &mut Option<u64>) -> Result<Next> {
        if let Some(end) = self.inside {
            let Some(s) = self.samples.front().filter(|s| s.at < end) else {
                self.inside = None;
                return Ok(Next::Skip(0, end.saturating_sub(here)));
            };
            if s.at < here {
                // It lies in what was passed by already.
                self.samples.pop_front();
                return Ok(Next::Done(0));
            }
            let from = s.at - here;
            if s.len as u64 > MAX_WHOLE || s.at + s.len as u64 > end {
                return Err(DAMAGED.into());
            }
            if (data.len() as u64) < from + s.len as u64 {
                return Ok(Next::Wait(from.min(data.len() as u64) as usize));
            }
            let content = &data[from as usize..][..s.len as usize];
            found.push(Found::Piece(Piece { track: s.track, time: s.time, decoded: Some(s.decoded), lasts: Some(s.lasts), is_key: s.is_key, data: content.to_vec() }));
            let len = from as usize + content.len();
            self.samples.pop_front();
            return Ok(Next::Done(len));
        }
        let Some((name, from, size)) = head_of_box(data) else { return Ok(Next::Wait(0)) };
        // Without a size it would never end.
        let size = size.filter(|s| *s >= from as u64).ok_or(DAMAGED)?;
        let end = here.checked_add(size).filter(|_| name.iter().all(|b| (0x20..0x7F).contains(b))).ok_or(DAMAGED)?;
        match &name {
            b"mdat" => {
                self.inside = Some(end);
                Ok(Next::Done(from))
            }
            b"moov" | b"moof" => {
                if size > MAX_WHOLE {
                    return Err(DAMAGED.into());
                }
                let Some(content) = data.get(from..size as usize) else { return Ok(Next::Wait(0)) };
                if &name == b"moov" {
                    found.push(Found::Tracks(self.movie(content)?));
                    *length = length_of(content);
                } else {
                    self.fragment(content, here)?;
                }
                Ok(Next::Done(size as usize))
            }
            _ => Ok(Next::Skip(from, size - from as u64)),
        }
    }

    fn movie(&mut self, data: &[u8]) -> Result<Vec<About>> {
        self.tracks.clear();
        self.samples.clear();
        let mut all = Vec::new();
        let usual = |number: u64| {
            let extends = Boxes(find(data, &[b"mvex"])?).filter(|b| b.0 == *b"trex").find(|b| word(b.1, 4) == Some(number as u32))?.1;
            Some(Usual { lasts: word(extends, 12)?, size: word(extends, 16)?, flags: word(extends, 20)? })
        };
        let whole = find(data, &[b"mvhd"]).and_then(steps_of).unwrap_or(0);
        for (_, track) in Boxes(data).filter(|b| b.0 == *b"trak").take(MAX_TRACKS) {
            let head = find(track, &[b"tkhd"]).ok_or(DAMAGED)?;
            let own = word(head, if head.first() == Some(&1) { 20 } else { 12 }).ok_or(DAMAGED)? as u64;
            let steps = find(track, &[b"mdia", b"mdhd"]).and_then(steps_of).filter(|s| *s > 0).ok_or(DAMAGED)?;
            let kind = find(track, &[b"mdia", b"hdlr"]).and_then(|h| h.get(8..12)).ok_or(DAMAGED)?;
            if !matches!(kind, b"soun" | b"vide") {
                continue;
            }
            let tables = find(track, &[b"mdia", b"minf", b"stbl"]).ok_or(DAMAGED)?;
            let about = describe(tables, own, kind == b"vide")?;
            all.push(about);
            let before = find(track, &[b"edts", b"elst"]).map_or(0, |list| start_of(list, steps, whole));
            self.tracks.push(Track { number: own, steps, before, usual: usual(own).unwrap_or_default() });
        }
        Ok(all)
    }

    /// Notes where everything of a fragment is, which begins at `start`.
    fn fragment(&mut self, data: &[u8], start: u64) -> Result<()> {
        let mut samples = Vec::new();
        for (_, part) in Boxes(data).filter(|b| b.0 == *b"traf") {
            let head = find(part, &[b"tfhd"]).ok_or(DAMAGED)?;
            let (flags, own) = (word(head, 0).ok_or(DAMAGED)?, word(head, 4).ok_or(DAMAGED)? as u64);
            let Some(track) = self.tracks.iter().find(|t| t.number == own) else { continue };
            // Which of these are there, the flags say.
            let mut at = 8 + if flags & 1 != 0 { 8 } else { 0 } + if flags & 2 != 0 { 4 } else { 0 };
            let mut take = |flag: u32, usual: u32| {
                if flags & flag == 0 {
                    return Some(usual);
                }
                at += 4;
                word(head, at - 4)
            };
            let usual = Usual {
                lasts: take(8, track.usual.lasts).ok_or(DAMAGED)?,
                size: take(0x10, track.usual.size).ok_or(DAMAGED)?,
                flags: take(0x20, track.usual.flags).ok_or(DAMAGED)?,
            };
            let mut time = match find(part, &[b"tfdt"]) {
                Some(b) if b.first() == Some(&1) => number(b.get(4..12).ok_or(DAMAGED)?),
                Some(b) => word(b, 4).ok_or(DAMAGED)? as u64,
                None => 0,
            }.min(1 << 60) as i64 - track.before;
            // Where the data of a run is that does not say it: after the one before.
            let mut place = start;
            for (_, run) in Boxes(part).filter(|b| b.0 == *b"trun") {
                let (flags, count) = (word(run, 0).ok_or(DAMAGED)?, word(run, 4).ok_or(DAMAGED)? as usize);
                if count > MAX_SAMPLES || samples.len() + count > MAX_SAMPLES {
                    return Err(DAMAGED.into());
                }
                let mut at = 8;
                let mut take = |flag: u32| {
                    if flags & flag == 0 {
                        return Ok(None);
                    }
                    at += 4;
                    word(run, at - 4).map(Some).ok_or(DAMAGED)
                };
                if let Some(offset) = take(1)? {
                    place = start.checked_add_signed(offset as i32 as i64).ok_or(DAMAGED)?;
                }
                let first = take(4)?;
                for i in 0..count {
                    let lasts = take(0x100)?.unwrap_or(usual.lasts);
                    let len = take(0x200)?.unwrap_or(usual.size);
                    let own = take(0x400)?;
                    let flags = first.filter(|_| i == 0).or(own).unwrap_or(usual.flags);
                    let later = take(0x800)?.map_or(0, |l| l as i32 as i64);
                    let shown = micros(time + later, track.steps);
                    let lasts_us = micros(lasts as i64, track.steps) as u64;
                    samples.push(Sample { track: track.number, at: place, len, time: shown, decoded: micros(time, track.steps), lasts: lasts_us, is_key: flags & 0x1_0000 == 0 });
                    time += lasts as i64;
                    place = place.saturating_add(len as u64);
                }
            }
        }
        samples.sort_by_key(|s| s.at);
        self.samples = samples.into();
        Ok(())
    }
}

fn word(data: &[u8], at: usize) -> Option<u32> {
    Some(number(data.get(at..at + 4)?) as u32)
}

/// Units of time per second, from `mvhd` or `mdhd`.
fn steps_of(head: &[u8]) -> Option<u64> {
    word(head, if head.first() == Some(&1) { 20 } else { 12 }).map(u64::from)
}

/// In milliseconds. Of what comes in fragments, another place can say it.
fn length_of(movie: &[u8]) -> Option<u64> {
    let head = find(movie, &[b"mvhd"])?;
    let wide = |b: &[u8], at: usize| if b.first() == Some(&1) { b.get(at..at + 8).map(number) } else { word(b, at).map(u64::from).filter(|l| *l != u32::MAX as u64) };
    let own = wide(head, if head.first() == Some(&1) { 24 } else { 16 });
    let units = find(movie, &[b"mvex", b"mehd"]).and_then(|b| wide(b, 4)).or(own).filter(|l| *l > 0 && *l < 1 << 50)?;
    Some((units as u128 * 1000 / steps_of(head).filter(|s| *s > 0)? as u128) as u64)
}

/// What the list of edits says about where a track begins. Only simple ones are understood.
fn start_of(list: &[u8], steps: u64, whole: u64) -> i64 {
    let is_wide = list.first() == Some(&1);
    let (len, entries) = (if is_wide { 20 } else { 12 }, word(list, 4).unwrap_or(0).min(2));
    let mut later = 0;
    for i in 0..entries as usize {
        let Some(entry) = list.get(8 + i * len..8 + (i + 1) * len) else { return 0 };
        let (lasts, from) = if is_wide { (number(&entry[..8]), number(&entry[8..16]) as i64) } else { (number(&entry[..4]), number(&entry[4..8]) as u32 as i32 as i64) };
        if from >= 0 {
            return from.min(1 << 50) - later;
        }
        // At first, nothing.
        later = (lasts as u128 * steps as u128 / whole.max(1) as u128).min(1 << 50) as i64;
    }
    -later
}

/// What a track is.
fn describe(tables: &[u8], own: u64, is_film: bool) -> Result<About> {
    let kinds = find(tables, &[b"stsd"]).and_then(|k| k.get(8..)).ok_or(DAMAGED)?;
    let (name, entry) = Boxes(kinds).next().ok_or(DAMAGED)?;
    if matches!(&name, b"encv" | b"enca") {
        return Err("this film is protected".into());
    }
    if is_film {
        let codec = match &name {
            b"av01" => Codec::Av1,
            b"vp08" => Codec::Vp8,
            b"vp09" => Codec::Vp9,
            b"avc1" | b"avc3" => Codec::H264,
            b"hvc1" | b"hev1" => Codec::H265,
            _ => return Err(alloc::format!("films of the kind {} cannot be shown", printable(&name))),
        };
        let size = (word(entry, 22).ok_or(DAMAGED)? & 0xFFFF, word(entry, 24).ok_or(DAMAGED)? & 0xFFFF);
        let config = entry.get(78..).and_then(|e| find(e, &[mp4::config_name(&name)]));
        let setup = Setup::of(codec, config.unwrap_or(&[])).ok_or(DAMAGED)?;
        return Ok(About { number: own, kind: Kind::Pictures(codec), config: Vec::new(), setup, size });
    }
    if &name == b"Opus" {
        let about = entry.get(28..).and_then(|e| find(e, &[b"dOps"])).filter(|c| c.len() >= 11).ok_or(DAMAGED)?;
        // The same as elsewhere, but its numbers begin with the highest part.
        let mut config = b"OpusHead\x01".to_vec();
        config.push(about[1]);
        for part in [&about[2..4], &about[4..8], &about[8..10]] {
            config.extend(part.iter().rev());
        }
        config.extend(&about[10..]);
        return Ok(About { number: own, kind: Kind::Opus, config, setup: Setup::default(), size: (0, 0) });
    }
    let config = mp4::Mp4::config(&mut Slice(tables), (0, tables.len() as u64))?;
    Ok(About { number: own, kind: Kind::Aac, config, setup: Setup::default(), size: (0, 0) })
}
