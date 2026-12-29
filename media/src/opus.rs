//! Opus, in OGG and WebM files. Its packets are only taken out here; decoding them is done
//! elsewhere (see [`Opus`]).

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use crate::ogg::Ogg;
use crate::webm::Webm;
use crate::{read_exactly, Facts, Pair, Source, RATE};

/// Whatever decodes the packets of one file.
pub trait Opus {
    /// Adds what is in a packet, at [`RATE`]. Damaged ones give nothing.
    fn read(&mut self, packet: &[u8], out: &mut Vec<Pair>) -> Result<(), String>;

    /// The next packet does not follow on the last one.
    fn restart(&mut self) -> Result<(), String>;
}

/// Starts a decoder. It gets the first packet of the file, which describes the sound.
pub type Start<'a> = &'a dyn Fn(&[u8]) -> Result<Box<dyn Opus>, String>;

const MAX_PACKET: usize = 1 << 20;
/// So much is decoded before the place to go on, until the sound is right.
const BEFORE: u64 = RATE as u64 * 80 / 1000;

enum Place {
    Ogg { ogg: Ogg, start: u64 },
    Webm(Webm),
}

pub struct File {
    place: Place,
    decoder: Box<dyn Opus>,
    /// At the start of every file is something that is not to be heard.
    before: u64,
    /// Of what comes next, this is not heard.
    drop: u64,
    /// Samples made since the start, with what is not heard.
    made: u64,
    packet: Vec<u8>,
}

fn before(head: &[u8]) -> Option<u64> {
    (head.starts_with(b"OpusHead") && head.len() >= 19).then(|| u16::from_le_bytes([head[10], head[11]]) as u64)
}

impl File {
    /// `None` if this OGG file contains something else.
    pub fn of_ogg(source: &mut impl Source, start: Start) -> Result<Option<(Self, Facts)>, String> {
        let (mut ogg, mut packet) = (Ogg::open(source)?, Vec::new());
        ogg.packet(source, &mut packet)?;
        let Some(before) = before(&packet) else { return Ok(None) };
        let decoder = start(&packet)?;
        // The texts.
        ogg.packet(source, &mut packet)?;
        let length = ogg.length(source)?.map(|l| l.saturating_sub(before)).filter(|l| *l > 0);
        let start = ogg.next_page();
        Ok(Some((Self::new(Place::Ogg { ogg, start }, decoder, before), Facts { rate: RATE, length })))
    }

    pub fn of_webm(webm: Webm, head: &[u8], start: Start) -> Result<(Self, Facts), String> {
        let before = before(head).ok_or("this WebM file is damaged")?;
        let length = webm.length.map(|ms| ms.saturating_mul(RATE as u64) / 1000);
        Ok((Self::new(Place::Webm(webm), start(head)?, before), Facts { rate: RATE, length }))
    }

    fn new(place: Place, decoder: Box<dyn Opus>, before: u64) -> Self {
        Self { place, decoder, before, drop: before, made: 0, packet: Vec::new() }
    }

    /// Returns where it goes on.
    pub fn seek(&mut self, source: &mut impl Source, to: u64) -> u64 {
        let to = to.min(1 << 50);
        let wanted = to + self.before;
        let early = wanted.saturating_sub(BEFORE);
        self.made = match &mut self.place {
            Place::Ogg { ogg, start } => ogg.seek(source, *start, early).unwrap_or_else(|_| {
                ogg.go_to(*start);
                0
            }),
            Place::Webm(webm) => {
                let place = webm.seek(source, early * 1000 / RATE as u64).and_then(|_| {
                    let here = webm.place();
                    let next = webm.next(source)?;
                    webm.go(here);
                    Ok(next.map_or(wanted, |b| b.time.saturating_mul(RATE as u64) / 1000))
                });
                place.unwrap_or(wanted)
            }
        };
        self.drop = wanted.saturating_sub(self.made);
        // What is wrong with the decoder is said when it is used.
        let _ = self.decoder.restart();
        (self.made + self.drop).saturating_sub(self.before)
    }

    pub fn read(&mut self, source: &mut impl Source, out: &mut Vec<Pair>) -> Result<bool, String> {
        let end = match &mut self.place {
            Place::Ogg { ogg, .. } => match ogg.packet(source, &mut self.packet)? {
                Some(end) => end.filter(|e| e.is_last).map(|e| e.position),
                None => return Ok(false),
            },
            Place::Webm(webm) => {
                let Some(block) = webm.next(source)? else { return Ok(false) };
                self.packet = read_exactly(source, block.at, block.len.min(MAX_PACKET))?;
                None
            }
        };
        let from = out.len();
        self.decoder.read(&self.packet, out)?;
        self.made += (out.len() - from) as u64;
        // The last packet is rarely needed up to its end.
        let too_much = end.map_or(0, |e| self.made.saturating_sub(e)).min((out.len() - from) as u64);
        out.truncate(out.len() - too_much as usize);
        let dropped = self.drop.min((out.len() - from) as u64);
        self.drop -= dropped;
        drop(out.drain(from..from + dropped as usize));
        Ok(true)
    }
}
