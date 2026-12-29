//! MP3 files. The decoder itself comes from the crate `nanomp3`; this finds the place and
//! the length in files of any size.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use nanomp3::{frames, id3v2_len, Channels, Decoder, VbrTag, MAX_SAMPLES_PER_FRAME};

use crate::{read_exactly, Facts, Pair, Source};

/// Enough for the largest frame and the ones that confirm where it is.
const AHEAD: usize = 16 * 1024;
/// Samples by which every decoder is late.
const DECODER_DELAY: u64 = 529;
/// Bytes without sound that are skipped in one call.
const MAX_SKIPPED: usize = 64 * 1024;

pub struct Mp3 {
    decoder: Box<Decoder>,
    /// Bytes from `at` on that are not decoded yet.
    data: Vec<u8>,
    at: u64,
    start: u64,
    size: u64,
    /// Where each hundredth of the time begins, in 256ths of the bytes.
    places: Option<[u8; 100]>,
    /// Pairs still to be left out: they are not part of the recording.
    skip: u64,
    rate: u32,
    /// Pairs until the recording ends, while that is known exactly.
    left: Option<u64>,
}

impl Mp3 {
    pub fn open(source: &mut impl Source) -> Result<(Self, Facts), String> {
        let mut start = 0;
        // Titles and pictures come first; some programs added them more than once.
        for _ in 0..8 {
            match id3v2_len(&read_exactly(source, start, 10)?) {
                0 => break,
                n => start += n as u64,
            }
        }
        let size = source.size();
        let data = read_exactly(source, start, AHEAD)?;
        let first = frames(&data).next().ok_or("this is not an MP3, AAC, FLAC, OGG, Opus or WAV file")?;
        let (rate, per_frame) = (first.sample_rate, first.samples as u64);
        if !(8000..=48_000).contains(&rate) {
            return Err("this MP3 file is damaged".into());
        }
        let mut mp3 = Self {
            decoder: Box::new(Decoder::new()),
            data: Vec::new(),
            at: start,
            start,
            size,
            places: None,
            skip: 0,
            rate,
            left: None,
        };
        let bitrate = first.bitrate_kbps as u64 * 1000;
        let mut length = (size.saturating_sub(start) * 8 * rate as u64).checked_div(bitrate);
        if let Some(tag) = VbrTag::parse(first.data) {
            // This frame has no sound but describes the others.
            let (delay, padding) = tag.encoder_delay_padding.unwrap_or((0, 0));
            if let Some(count) = tag.frames {
                let all = count as u64 * per_frame;
                let exact = all.saturating_sub(delay as u64 + padding as u64);
                length = Some(exact);
                mp3.left = tag.encoder_delay_padding.map(|_| exact);
            }
            if tag.encoder_delay_padding.is_some() {
                mp3.skip = delay as u64 + DECODER_DELAY;
            }
            mp3.places = places(first.data);
            mp3.at += (first.offset + first.data.len()) as u64;
        }
        Ok((mp3, Facts { rate, length }))
    }

    /// Returns where that is, in pairs.
    pub fn seek(&mut self, to: u64, length: u64) -> u64 {
        let bytes = self.size - self.start;
        // In 65536ths of the time and of the bytes.
        let time = ((to as u128) << 16) / length.max(1) as u128;
        let place = match &self.places {
            Some(places) => {
                let percent = time as u64 * 100;
                let i = (percent >> 16).min(99) as usize;
                let (a, b) = (places[i] as u64, places.get(i + 1).map_or(256, |b| *b as u64));
                (a << 8) + (b.saturating_sub(a) * (percent & 0xFFFF) >> 8)
            }
            None => time as u64,
        };
        self.data.clear();
        self.at = self.start + (bytes as u128 * place as u128 >> 16) as u64;
        *self.decoder = Decoder::new();
        (self.skip, self.left) = (0, None);
        to
    }

    /// Also returns how many pairs per second these are.
    pub fn read(&mut self, source: &mut impl Source, out: &mut Vec<Pair>) -> Result<(bool, u32), String> {
        let mut pcm = [0i16; MAX_SAMPLES_PER_FRAME];
        let mut skipped = 0;
        while skipped < MAX_SKIPPED {
            if self.left == Some(0) {
                return Ok((false, self.rate));
            }
            while self.data.len() < AHEAD / 2 {
                let part = source.read(self.at + self.data.len() as u64)?;
                if part.is_empty() {
                    break;
                }
                self.data.extend_from_slice(&part);
            }
            if self.data.is_empty() {
                return Ok((false, self.rate));
            }
            let (used, frame) = self.decoder.decode(&self.data, &mut pcm);
            let used = used.clamp(1, self.data.len()); // Never stand still.
            self.data.drain(..used);
            self.at += used as u64;
            skipped += used;
            let Ok(info) = frame else { continue };
            if !(8000..=48_000).contains(&info.sample_rate) {
                continue;
            }
            self.rate = info.sample_rate;
            let count = info.samples_produced as u64;
            let from = self.skip.min(count);
            self.skip -= from;
            let to = self.left.map_or(count, |left| count.min(from + left));
            if let Some(left) = &mut self.left {
                *left -= to - from;
            }
            let pair = |i: u64| match info.channels {
                Channels::Mono => [pcm[i as usize]; 2],
                Channels::Stereo => [pcm[i as usize * 2], pcm[i as usize * 2 + 1]],
            };
            out.extend((from..to).map(pair));
            if to > from {
                break;
            }
        }
        Ok((true, self.rate))
    }
}

/// The table for finding places, from the frame that describes the file.
fn places(frame: &[u8]) -> Option<[u8; 100]> {
    let at = frame.windows(4).take(40).position(|w| w == b"Xing" || w == b"Info")?;
    let flags = *frame.get(at + 7)?;
    if flags & 4 == 0 {
        return None;
    }
    let before = 8 + 4 * (flags & 1) as usize + 2 * (flags & 2) as usize;
    frame.get(at + before..at + before + 100)?.try_into().ok()
}
