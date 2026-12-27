//! WAV files: a list of parts, one of which says how the samples in another are stored.

use alloc::string::String;
use alloc::vec::Vec;

use crate::{read_exactly, Facts, Pair, Source};

const MAX_PARTS: usize = 64;

pub struct Wav {
    start: u64,
    end: u64,
    at: u64,
    channels: usize,
    /// Of one sample.
    bytes: usize,
    is_float: bool,
}

impl Wav {
    pub fn open(source: &mut impl Source) -> Result<(Self, Facts), String> {
        let mut at = 12;
        let mut format = None;
        for _ in 0..MAX_PARTS {
            let head = read_exactly(source, at, 8 + 26)?;
            if head.len() < 8 {
                break;
            }
            let number = |i: usize| head.get(i..i + 4).map_or(0, |b| u32::from_le_bytes(b.try_into().unwrap()));
            let short = |i: usize| head.get(i..i + 2).map_or(0, |b| u16::from_le_bytes(b.try_into().unwrap()));
            let size = number(4) as u64;
            match &head[..4] {
                b"fmt " => {
                    // The extended kind says further back what it really is.
                    let kind = if short(8) == 0xFFFE { short(8 + 24) } else { short(8) };
                    format = Some((kind, short(10) as usize, number(12), short(22)));
                }
                b"data" => {
                    let (kind, channels, rate, bits) = format.ok_or("this WAV file is damaged")?;
                    let known = matches!((kind, bits), (1, 8 | 16 | 24 | 32) | (3, 32));
                    if !known || !(1..=16).contains(&channels) || !(1000..=400_000).contains(&rate) {
                        return Err("this kind of WAV file cannot be played".into());
                    }
                    let bytes = bits as usize / 8;
                    let (start, step) = (at + 8, (channels * bytes) as u64);
                    // Recordings that were cut off promise more than there is.
                    let length = size.min(source.size().saturating_sub(start)) / step;
                    let wav = Self {
                        start,
                        end: start + length * step,
                        at: start,
                        channels,
                        bytes,
                        is_float: kind == 3,
                    };
                    return Ok((wav, Facts { rate, length: Some(length) }));
                }
                _ => {}
            }
            at += 8 + size + size % 2;
        }
        Err("this WAV file is damaged".into())
    }

    fn step(&self) -> usize {
        self.channels * self.bytes
    }

    pub fn seek(&mut self, to: u64) -> u64 {
        self.at = (self.start + to * self.step() as u64).min(self.end);
        (self.at - self.start) / self.step() as u64
    }

    pub fn read(&mut self, source: &mut impl Source, out: &mut Vec<Pair>) -> Result<bool, String> {
        let step = self.step();
        let most = (4096 / step).max(1) * step;
        let data = read_exactly(source, self.at, most.min((self.end - self.at) as usize))?;
        let sample = |b: &[u8]| match b {
            [a, b, c, d] if self.is_float => libm::roundf(f32::from_le_bytes([*a, *b, *c, *d]) * 32767.0) as i16,
            [.., low, high] => i16::from_le_bytes([*low, *high]),
            [one] => (*one as i16 - 128) << 8,
            [] => 0,
        };
        for pair in data.chunks_exact(step) {
            let left = sample(&pair[..self.bytes]);
            let right = if self.channels > 1 { sample(&pair[self.bytes..][..self.bytes]) } else { left };
            out.push([left, right]);
        }
        self.at += data.len() as u64;
        Ok(data.len() >= step && self.at < self.end)
    }
}
