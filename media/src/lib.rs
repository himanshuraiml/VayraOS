//! Reads sound files (MP3, AAC, FLAC, OGG, Opus and WAV) and the sound of films (WebM and MP4), and brings them to the format of the sound server:
//! 48 kHz, left and right, 16 bits. Only small parts of a file are in memory at a time.
//!
//! Files come from strangers: whatever they contain, reading ends, does not panic and needs
//! little memory.
#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

mod aac;
mod aac_codes;
mod flac;
mod movie;
mod mp3;
mod mp4;
mod ogg;
mod opus;
mod pieces;
mod rate;
pub mod stream;
pub mod subtitles;
mod tags;
mod units;
mod vorbis;
mod wav;
mod webm;
mod webm_sound;

pub use movie::{Codec, Movie, Packet};
pub use opus::{Opus, Start};
pub use tags::{tags, Tags};

use alloc::string::String;
use alloc::vec::Vec;

use rate::Converter;

/// Pairs of samples per second in everything that comes out.
pub const RATE: u32 = 48_000;

pub type Pair = [i16; 2];

/// Where the bytes of a file come from.
pub trait Source {
    fn size(&self) -> u64;
    /// Some bytes from `at` on, at least one before the end.
    fn read(&mut self, at: u64) -> Result<Vec<u8>, String>;
}

/// Up to `len` bytes from `at` on; fewer only at the end of the file.
fn read_exactly(source: &mut impl Source, at: u64, len: usize) -> Result<Vec<u8>, String> {
    let mut data = Vec::new();
    while data.len() < len {
        let part = source.read(at + data.len() as u64)?;
        if part.is_empty() {
            break;
        }
        data.extend_from_slice(&part);
    }
    data.truncate(len);
    Ok(data)
}

/// What a decoder found out about a file.
struct Facts {
    /// Pairs of samples per second.
    rate: u32,
    /// Number of pairs, if known; may be an estimate.
    length: Option<u64>,
}

enum Decoder {
    Aac(alloc::boxed::Box<aac::Aac>),
    Mp3(mp3::Mp3),
    Flac(flac::Flac),
    // Large, and there is only one of it.
    Vorbis(alloc::boxed::Box<vorbis::Vorbis>),
    Wav(wav::Wav),
    Webm(alloc::boxed::Box<webm_sound::Webm>),
    Opus(opus::File),
}

/// The sound of a file, or of what comes in pieces.
pub struct Sound<S>(Inner<S>);

#[allow(clippy::large_enum_variant)] // There is only one of it.
enum Inner<S> {
    File(Whole<S>),
    Stream(stream::Listener),
}

impl<S: Source> Sound<S> {
    /// Without Opus.
    pub fn open(source: S) -> Result<Self, String> {
        Self::open_with(source, &|_| Err("Opus cannot be played here".into()))
    }

    /// `opus`: decodes it, if the file contains Opus.
    pub fn open_with(source: S, opus: Start) -> Result<Self, String> {
        Whole::open(source, opus).map(|w| Self(Inner::File(w)))
    }

    /// What is put in there while it plays.
    pub fn of_stream(frames: stream::Shared, opus: Start<'static>) -> Self {
        Self(Inner::Stream(stream::Listener::new(frames, opus)))
    }

    /// In pairs of samples at [`RATE`]; may be an estimate.
    pub fn length(&self) -> Option<u64> {
        match &self.0 {
            Inner::File(w) => w.length(),
            Inner::Stream(_) => None,
        }
    }

    pub fn position(&self) -> u64 {
        match &self.0 {
            Inner::File(w) => w.converted(w.position),
            Inner::Stream(l) => l.position(),
        }
    }

    /// Goes on near this place, as exactly as the file allows.
    pub fn seek(&mut self, to: u64) {
        match &mut self.0 {
            Inner::File(w) => w.seek(to),
            Inner::Stream(l) => l.seek(to),
        }
    }

    /// Adds some more sound to `out`. `false` at the end. Adding nothing does not mean the
    /// end: files can have long parts without sound.
    pub fn read(&mut self, out: &mut Vec<Pair>) -> Result<bool, String> {
        match &mut self.0 {
            Inner::File(w) => w.read(out),
            Inner::Stream(l) => l.read(out),
        }
    }

    /// What comes next has not arrived yet, so there is no use in reading.
    pub fn waits(&self) -> bool {
        matches!(&self.0, Inner::Stream(l) if l.waits)
    }
}

struct Whole<S> {
    source: S,
    decoder: Decoder,
    facts: Facts,
    /// In pairs of the file.
    position: u64,
    converter: Converter,
    decoded: Vec<Pair>,
}

impl<S: Source> Whole<S> {
    fn open(mut source: S, opus: Start) -> Result<Self, String> {
        let start = read_exactly(&mut source, 0, 12)?;
        let is_wav = start.starts_with(b"RIFF") && start.ends_with(b"WAVE");
        let (decoder, facts) = if is_wav {
            let (d, f) = wav::Wav::open(&mut source)?;
            (Decoder::Wav(d), f)
        } else if start.starts_with(b"OggS") {
            if let Some((d, f)) = opus::File::of_ogg(&mut source, opus)? {
                (Decoder::Opus(d), f)
            } else {
                let (d, f) = vorbis::Vorbis::open(&mut source)?;
                (Decoder::Vorbis(alloc::boxed::Box::new(d)), f)
            }
        } else if webm::is_webm(&start) {
            let (webm, track) = webm_sound::open(&mut source)?;
            if track.codec == "A_OPUS" {
                let (d, f) = opus::File::of_webm(webm, &track.config, opus)?;
                (Decoder::Opus(d), f)
            } else {
                let (d, f) = webm_sound::Webm::new(webm, track)?;
                (Decoder::Webm(alloc::boxed::Box::new(d)), f)
            }
        } else if let Some(at) = flac::start(&mut source)? {
            let (d, f) = flac::Flac::open(&mut source, at)?;
            (Decoder::Flac(d), f)
        } else if let Some((d, f)) = aac::Aac::open(&mut source, tags::id3_size(&start).unwrap_or(0))? {
            (Decoder::Aac(alloc::boxed::Box::new(d)), f)
        } else {
            let (d, f) = mp3::Mp3::open(&mut source)?;
            (Decoder::Mp3(d), f)
        };
        Ok(Self {
            source,
            decoder,
            converter: Converter::new(facts.rate),
            facts,
            position: 0,
            decoded: Vec::new(),
        })
    }

    fn converted(&self, pairs: u64) -> u64 {
        (pairs as u128 * RATE as u128 / self.facts.rate as u128) as u64
    }

    fn length(&self) -> Option<u64> {
        self.facts.length.map(|l| self.converted(l))
    }

    fn seek(&mut self, to: u64) {
        let Some(length) = self.facts.length else { return };
        let to = ((to as u128 * self.facts.rate as u128 / RATE as u128) as u64).min(length);
        self.position = match &mut self.decoder {
            Decoder::Aac(d) => d.seek(to),
            Decoder::Mp3(d) => d.seek(to, length),
            Decoder::Flac(d) => d.seek(&mut self.source, to),
            Decoder::Vorbis(d) => d.seek(&mut self.source, to),
            Decoder::Wav(d) => d.seek(to),
            Decoder::Webm(d) => d.seek(&mut self.source, to),
            Decoder::Opus(d) => d.seek(&mut self.source, to),
        };
        self.converter = Converter::new(self.facts.rate);
    }

    fn read(&mut self, out: &mut Vec<Pair>) -> Result<bool, String> {
        self.decoded.clear();
        let (more, rate) = match &mut self.decoder {
            Decoder::Aac(d) => (d.read(&mut self.source, &mut self.decoded)?, self.facts.rate),
            Decoder::Mp3(d) => d.read(&mut self.source, &mut self.decoded)?,
            Decoder::Flac(d) => (d.read(&mut self.source, &mut self.decoded)?, self.facts.rate),
            Decoder::Vorbis(d) => (d.read(&mut self.source, &mut self.decoded)?, self.facts.rate),
            Decoder::Wav(d) => (d.read(&mut self.source, &mut self.decoded)?, self.facts.rate),
            Decoder::Webm(d) => (d.read(&mut self.source, &mut self.decoded)?, self.facts.rate),
            Decoder::Opus(d) => (d.read(&mut self.source, &mut self.decoded)?, self.facts.rate),
        };
        self.position += self.decoded.len() as u64;
        if rate != self.converter.from {
            self.converter = Converter::new(rate); // A radio recording, perhaps.
        }
        self.converter.convert(&self.decoded, out);
        if !more {
            self.converter.finish(out);
        }
        Ok(more)
    }
}

#[cfg(test)]
mod stream_tests;
#[cfg(test)]
mod tests;
