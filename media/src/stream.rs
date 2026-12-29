//! Sound and pictures that the scripts of a page hand over in pieces (`MediaSource`): what is
//! there, put in order by its time, and taken out again for the decoders. It can be replaced
//! or taken away while it plays.

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;

use crate::aac;
use crate::opus::{Opus, Start};
use crate::pieces::{About, Found, Kind, Parser, Piece};
use crate::rate::Converter;
use crate::vorbis::Packets;
use crate::webm_sound::heads;
use crate::{Codec, Pair, RATE};

/// All times here are in microseconds. What follows after less than this belongs together.
const SLACK: u64 = 100_000;
/// After a jump, it may begin so much later.
const LATER: u64 = 500_000;
/// Until it is known how long something lasts.
const USUAL: u64 = 20_000;
const MAX_LASTS: u64 = 10_000_000;
/// What a packet needs besides its bytes.
const EACH: usize = 200;
/// Before the place to play is this kept, so that one can go back a little.
const KEEP: u64 = 10_000_000;
/// The decoders of sound need something from before.
const BEFORE: u64 = 80_000;
/// Sound may be so far from its time before that is put right.
const MAX_DRIFT: i64 = RATE as i64 * 30 / 1000;

pub struct Frame {
    /// When it is seen. That can be another time than the one by which it is found.
    pub shown: u64,
    lasts: u64,
    pub is_key: bool,
    pub data: Vec<u8>,
    pub about: Rc<About>,
    /// Those that came one after the other have the same number.
    group: u32,
}

/// All of one kind, in the order of decoding. Pictures can be decoded in another order than they
/// are shown. Each has a time here that grows in that order: with each picture with which one
/// can start, it is the one at which that is shown, and grows by as much as decoding goes on.
#[derive(Default)]
pub struct Frames {
    all: BTreeMap<u64, Frame>,
    bytes: usize,
    /// Nothing more will come.
    pub ended: bool,
    /// The next one must be one with which a decoder can start.
    needs_key: bool,
    group: u32,
    /// Time of the last one that came, and how long such last.
    recent: Option<(u64, u64)>,
    /// When the last one that came is decoded, and what has to be added for its time here.
    order: Option<(i64, i64)>,
}

/// So that whoever fills it and whoever plays from it have the same.
pub type Shared = Rc<RefCell<Frames>>;

/// Where a decoder is.
#[derive(Debug, Clone, Copy, Default)]
pub struct Place {
    from: u64,
    /// Time, end and group of the last one that was taken.
    last: Option<(u64, u64, u32)>,
}

impl Place {
    pub fn new(from: u64) -> Self {
        Self { from, last: None }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Step {
    /// The one with this time.
    Take(u64),
    /// It is not there yet.
    Wait,
    End,
}

pub type Ranges = Vec<(u64, u64)>;

impl Frames {
    pub fn get(&self, time: u64) -> Option<&Frame> {
        self.all.get(&time)
    }

    fn drop_one(&mut self, time: u64) {
        if let Some(old) = self.all.remove(&time) {
            self.bytes -= old.data.len() + EACH;
        }
    }

    /// Everything that begins in there, and what cannot be decoded without it.
    fn remove(&mut self, from: u64, to: u64) {
        if from >= to {
            return;
        }
        let inside: Vec<u64> = self.all.range(from..to).map(|f| *f.0).collect();
        if inside.is_empty() {
            return;
        }
        let after: Vec<u64> = self.all.range(to..).take_while(|f| !f.1.is_key).map(|f| *f.0).collect();
        inside.into_iter().chain(after).for_each(|t| self.drop_one(t));
    }

    /// The time here of what is shown at `shown`; `decoded` as in [`Piece`]. `mixed`: it can
    /// be decoded after what is shown later.
    fn place(&mut self, shown: u64, decoded: Option<i64>, is_key: bool, mixed: bool) -> u64 {
        let last = self.recent.map(|r| r.0);
        let Some(decoded) = decoded else {
            // Then they follow one another as far as anyone can tell.
            let near = self.recent.filter(|r| mixed && !is_key && r.0.abs_diff(shown) < 10 * SLACK);
            return near.map_or(shown, |(last, lasts)| last + lasts.max(1));
        };
        let before = self.order.zip(last).map(|((at, add), last)| (decoded - at, add, last)).filter(|b| (1..2 * SLACK as i64).contains(&b.0));
        let time = match (before, self.order) {
            // No gap where there is none: others can still come that are shown before this one.
            (Some((since, _, last)), _) if is_key => shown.clamp(last + 1, last + since as u64),
            (_, Some((_, add))) if !is_key => (decoded + add).max(0) as u64,
            _ => shown,
        };
        self.order = Some((decoded, time as i64 - decoded));
        time
    }

    fn add(&mut self, shown: u64, decoded: Option<i64>, piece: Piece, about: &Rc<About>) {
        let time = self.place(shown, decoded, piece.is_key, matches!(about.kind, Kind::Pictures(Codec::H264 | Codec::H265)));
        let lasts = match (piece.lasts, self.recent) {
            (Some(lasts), _) => lasts.min(MAX_LASTS),
            (None, Some((_, usual))) => usual,
            _ => USUAL,
        };
        let goes_on = self.recent.filter(|(last, long)| time > *last && time - last <= (2 * long).max(2 * SLACK));
        if goes_on.is_none() {
            self.needs_key = true;
        }
        if self.needs_key {
            if !piece.is_key {
                return;
            }
            self.needs_key = false;
            self.group = self.group.wrapping_add(1);
        }
        let mut lasts = lasts;
        if let Some((last, _)) = goes_on {
            // Now it is known how long the last one lasted.
            if piece.lasts.is_none() {
                lasts = time - last;
                if let Some(f) = self.all.get_mut(&last) {
                    f.lasts = lasts;
                }
            }
        }
        // What was there before gives way. Times are not exact, so its neighbours do not.
        self.remove(goes_on.map_or(time, |g| g.0 + 1), time + (lasts / 2).max(1));
        self.recent = Some((time, lasts));
        self.drop_one(time);
        self.bytes += piece.data.len() + EACH;
        self.all.insert(time, Frame { shown, lasts, is_key: piece.is_key, data: piece.data, about: about.clone(), group: self.group });
    }

    fn ranges(&self) -> Ranges {
        let mut all: Ranges = Vec::new();
        for (time, frame) in &self.all {
            let end = time + frame.lasts;
            match all.last_mut() {
                Some(last) if *time <= last.1 + SLACK => last.1 = last.1.max(end),
                _ => all.push((*time, end)),
            }
        }
        all
    }

    /// How much there is without a gap from this time on, as far as anyone wants to know.
    /// `None`: nothing for this time.
    pub fn ahead(&self, time: u64, most: u64) -> Option<u64> {
        let before = self.all.range(..=time).next_back().map(|(t, f)| t + f.lasts).filter(|end| end + SLACK >= time);
        let mut end = match before {
            Some(end) => end.max(time),
            None => {
                let (next, _) = self.all.range(time..).next().filter(|n| *n.0 - time <= SLACK)?;
                *next
            }
        };
        for (t, f) in self.all.range(time + 1..) {
            if *t > end + SLACK {
                return Some(end - time);
            }
            end = end.max(t + f.lasts);
            if end - time >= most {
                return Some(most);
            }
        }
        Some(if self.ended { most } else { end - time })
    }

    /// Nothing more comes after this time.
    pub fn is_after_all(&self, time: u64) -> bool {
        self.ended && self.all.range(time..).next().is_none()
    }

    pub fn next(&self, place: &mut Place) -> Step {
        let step = self.look(place);
        if let Step::Take(time) = step {
            if let Some(f) = self.get(time) {
                place.last = Some((time, time + f.lasts, f.group));
            }
        }
        step
    }

    fn look(&self, place: &Place) -> Step {
        let end_or_wait = if self.ended { Step::End } else { Step::Wait };
        if let Some((last, end, group)) = place.last {
            let Some((time, next)) = self.all.range(last + 1..).next() else { return end_or_wait };
            if *time > end + SLACK {
                return Step::Wait;
            }
            if next.is_key || next.group == group {
                return Step::Take(*time);
            }
            // Something else has taken the place of what was here; it began earlier.
            let start = self.all.range(..time).rev().take_while(|f| f.1.group == next.group).find(|f| f.1.is_key);
            return start.map_or(Step::Wait, |f| Step::Take(*f.0));
        }
        let from = place.from;
        // The last with which one can start, if everything from there on is there.
        let mut next = None;
        for (time, frame) in self.all.range(..=from).rev() {
            let reaches = next.map_or(from.saturating_sub(SLACK) <= time + frame.lasts, |n| time + frame.lasts + SLACK >= n);
            if !reaches {
                break;
            }
            if frame.is_key {
                return Step::Take(*time);
            }
            next = Some(*time);
        }
        match self.all.range(from..).find(|f| f.1.is_key) {
            Some((time, _)) if *time <= from + LATER => Step::Take(*time),
            Some(_) => Step::Wait,
            None => end_or_wait,
        }
    }

    /// Takes away what was played already, only as much as needed.
    fn make_room(&mut self, at: u64, most: usize) {
        let until = at.saturating_sub(KEEP);
        while self.bytes > most {
            let Some((&first, _)) = self.all.first_key_value() else { break };
            if first >= until {
                break;
            }
            let next = self.all.range(first + 1..=until).find(|f| f.1.is_key).map(|f| *f.0);
            let Some(next) = next else { break };
            while self.all.first_key_value().is_some_and(|f| *f.0 < next) {
                let Some((_, old)) = self.all.pop_first() else { break };
                self.bytes -= old.data.len() + EACH;
            }
        }
    }
}

/// What both have.
fn both(a: &Ranges, b: &Ranges) -> Ranges {
    let (mut i, mut j, mut all) = (0, 0, Vec::new());
    while let (Some(x), Some(y)) = (a.get(i), b.get(j)) {
        let (from, to) = (x.0.max(y.0), x.1.min(y.1));
        if from < to {
            all.push((from, to));
        }
        if x.1 < y.1 { i += 1 } else { j += 1 }
    }
    all
}

/// Where a piece is put.
#[derive(Debug, Clone, Copy)]
pub struct Placing {
    pub offset: i64,
    /// Only what is between these is taken.
    pub from: u64,
    pub to: u64,
    /// One after the other, whatever times they say.
    pub in_sequence: bool,
}

/// What pages call a `SourceBuffer`: gets pieces with sound or pictures, or both.
pub struct Feed {
    parser: Parser,
    tracks: Vec<(Rc<About>, Shared)>,
    /// In a sequence: what is added to the times now, and the end so far.
    shift: Option<i64>,
    end: u64,
}

impl Feed {
    pub fn new(is_webm: bool) -> Self {
        Self { parser: Parser::new(is_webm), tracks: Vec::new(), shift: None, end: 0 }
    }

    /// From now on it gets something of another kind.
    pub fn change(&mut self, is_webm: bool) {
        self.parser = Parser::new(is_webm);
        self.restart();
    }

    /// Something new begins, wherever the last piece was cut.
    pub fn restart(&mut self) {
        self.parser.restart();
        self.shift = None;
        for (_, frames) in &self.tracks {
            let mut frames = frames.borrow_mut();
            (frames.needs_key, frames.recent, frames.order) = (true, None, None);
        }
    }

    pub fn append(&mut self, data: &[u8], placing: &Placing) -> Result<(), String> {
        let mut found = Vec::new();
        let result = self.parser.add(data, &mut found);
        for one in found {
            match one {
                Found::Tracks(new) => self.begin(new)?,
                Found::Piece(piece) => self.put(piece, placing),
            }
        }
        result
    }

    fn begin(&mut self, new: Vec<About>) -> Result<(), String> {
        let is_first = self.tracks.is_empty();
        for about in new {
            let is_film = |a: &About| matches!(a.kind, Kind::Pictures(_));
            match self.tracks.iter_mut().find(|t| is_film(&t.0) == is_film(&about)) {
                Some(old) if is_first || old.0.number == about.number && *old.0 == about => {}
                Some(old) => {
                    old.0 = Rc::new(about);
                    old.1.borrow_mut().needs_key = true;
                }
                None if is_first => self.tracks.push((Rc::new(about), Shared::default())),
                None => {}
            }
        }
        if self.tracks.is_empty() { Err("there is nothing in it to be played".into()) } else { Ok(()) }
    }

    fn put(&mut self, piece: Piece, placing: &Placing) {
        let Some((about, frames)) = self.tracks.iter().find(|t| t.0.number == piece.track) else { return };
        let mut offset = placing.offset.clamp(-(1 << 60), 1 << 60);
        if placing.in_sequence {
            offset = *self.shift.get_or_insert(self.end as i64 - piece.time);
        }
        let time = piece.time + offset;
        let lasts = piece.lasts.unwrap_or(USUAL).min(MAX_LASTS) as i64;
        // What begins a little too early is heard and seen nevertheless.
        if time + lasts <= 0 || (time.max(0) as u64) < placing.from || time.max(0) as u64 + lasts as u64 > placing.to {
            frames.borrow_mut().needs_key = true;
            return;
        }
        let time = time.max(0) as u64;
        self.end = self.end.max(time + lasts as u64);
        frames.borrow_mut().add(time, piece.decoded.map(|d| d.saturating_add(offset)), piece, about);
    }

    pub fn remove(&mut self, from: u64, to: u64) {
        for (_, frames) in &self.tracks {
            let mut frames = frames.borrow_mut();
            frames.remove(from, to);
            // What comes next cannot go on where something is missing.
            if frames.recent.is_some_and(|r| !frames.all.contains_key(&r.0)) {
                (frames.recent, frames.needs_key) = (None, true);
            }
        }
    }

    pub fn end(&mut self, ended: bool) {
        self.tracks.iter().for_each(|t| t.1.borrow_mut().ended = ended);
    }

    /// Whether it is known what it contains.
    pub fn is_known(&self) -> bool {
        !self.tracks.is_empty()
    }

    /// In milliseconds, if it says that.
    pub fn length(&self) -> Option<u64> {
        self.parser.length
    }

    pub fn ranges(&self) -> Ranges {
        let mut all = self.tracks.iter().map(|t| t.1.borrow().ranges());
        let first = all.next().unwrap_or_default();
        all.fold(first, |a, b| both(&a, &b))
    }

    pub fn bytes(&self) -> usize {
        self.tracks.iter().map(|t| t.1.borrow().bytes).sum()
    }

    pub fn make_room(&mut self, at: u64, most: usize) {
        let all = self.bytes().max(1);
        for (_, frames) in &self.tracks {
            let share = frames.borrow().bytes as u128 * most as u128 / all as u128;
            frames.borrow_mut().make_room(at, share as usize);
        }
    }

    fn of(&self, film: bool) -> Option<Shared> {
        self.tracks.iter().find(|t| matches!(t.0.kind, Kind::Pictures(_)) == film).map(|t| t.1.clone())
    }

    pub fn sound(&self) -> Option<Shared> {
        self.of(false)
    }

    /// With what they are, which can change later.
    pub fn pictures(&self) -> Option<(Rc<About>, Shared)> {
        Some((self.tracks.iter().find(|t| matches!(t.0.kind, Kind::Pictures(_)))?.0.clone(), self.of(true)?))
    }
}

// --- Sound ---

enum Voice {
    Aac(Box<aac::Decoder>),
    Vorbis(Box<Packets>),
    Opus(Box<dyn Opus>),
}

impl Voice {
    /// With pairs of samples per second.
    fn new(about: &About, opus: Start) -> Result<(Self, u32), String> {
        Ok(match about.kind {
            Kind::Aac => {
                let (decoder, rate) = aac::Decoder::of(&about.config)?;
                (Self::Aac(Box::new(decoder)), rate)
            }
            Kind::Vorbis => {
                let packets = heads(&about.config).and_then(|h| Packets::new(h[0], h[2])).ok_or("this piece of sound is damaged")?;
                let rate = packets.rate;
                (Self::Vorbis(Box::new(packets)), rate)
            }
            Kind::Opus => (Self::Opus(opus(&about.config)?), RATE),
            Kind::Pictures(_) => return Err("there is no sound in it".into()),
        })
    }

    fn restart(&mut self) -> Result<(), String> {
        match self {
            Self::Aac(d) => d.restart(),
            Self::Vorbis(d) => d.restart(),
            Self::Opus(d) => d.restart()?,
        }
        Ok(())
    }

    fn read(&mut self, data: &[u8], out: &mut Vec<Pair>) -> Result<(), String> {
        match self {
            Self::Aac(d) => d.read(data, out),
            Self::Vorbis(d) => d.read(data, out),
            Self::Opus(d) => d.read(data, out)?,
        }
        Ok(())
    }
}

/// Decodes the sound of a stream.
pub struct Listener {
    frames: Shared,
    place: Place,
    voice: Option<(Rc<About>, Voice)>,
    opus: Start<'static>,
    converter: Converter,
    /// Pairs at [`RATE`] since the start of the film.
    position: u64,
    /// Nothing was heard yet since it went to another place.
    is_new: bool,
    /// What comes next is not there yet.
    pub waits: bool,
}

fn pairs(time: u64) -> i64 {
    (time as u128 * RATE as u128 / 1_000_000).min(1 << 60) as i64
}

impl Listener {
    pub fn new(frames: Shared, opus: Start<'static>) -> Self {
        Self { frames, place: Place::default(), voice: None, opus, converter: Converter::new(RATE), position: 0, is_new: true, waits: false }
    }

    pub fn position(&self) -> u64 {
        self.position
    }

    pub fn seek(&mut self, to: u64) {
        self.position = to.min(1 << 50);
        let time = (self.position as u128 * 1_000_000 / RATE as u128) as u64;
        self.place = Place::new(time.saturating_sub(BEFORE));
        (self.is_new, self.waits) = (true, false);
        self.converter = Converter::new(self.converter.from);
        // What is wrong with it is said when it is used.
        if let Some((_, voice)) = &mut self.voice {
            let _ = voice.restart();
        }
    }

    /// See [`crate::Sound::read`].
    pub fn read(&mut self, out: &mut Vec<Pair>) -> Result<bool, String> {
        let frames = self.frames.borrow();
        let step = frames.next(&mut self.place);
        self.waits = step == Step::Wait;
        let Step::Take(time) = step else {
            if step == Step::End {
                self.converter.finish(out);
            }
            return Ok(step == Step::Wait);
        };
        let Some(frame) = frames.get(time) else { return Ok(true) };
        if self.voice.as_ref().is_none_or(|v| !Rc::ptr_eq(&v.0, &frame.about)) {
            let (voice, rate) = Voice::new(&frame.about, self.opus)?;
            self.voice = Some((frame.about.clone(), voice));
            self.converter = Converter::new(rate);
        }
        let Some((_, voice)) = &mut self.voice else { return Ok(true) };
        let (mut own, mut new) = (Vec::new(), Vec::new());
        voice.read(&frame.data, &mut own)?;
        if own.is_empty() {
            return Ok(true);
        }
        self.converter.convert(&own, &mut new);
        // So much of it was heard already; or so much is missing before it.
        let late = self.position as i64 - pairs(time);
        if self.is_new && late > 0 || late > MAX_DRIFT {
            new.drain(..new.len().min(late as usize));
        } else if late < -MAX_DRIFT {
            // No more than what counts as together.
            let silence = (-late).min(pairs(LATER + SLACK + BEFORE)) as usize;
            out.resize(out.len() + silence, [0; 2]);
            self.position += silence as u64;
        }
        self.is_new &= new.is_empty();
        self.position += new.len() as u64;
        out.append(&mut new);
        Ok(true)
    }
}
