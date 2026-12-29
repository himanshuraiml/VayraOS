//! The sound of WebM files that is Vorbis.

use alloc::string::String;
use alloc::vec::Vec;

use crate::vorbis::Packets;
use crate::webm::{self, Block};
use crate::{read_exactly, Facts, Pair, Source};

const MAX_PACKET: usize = 1 << 20;

pub struct Webm {
    webm: webm::Webm,
    packets: Packets,
}

/// The three packets that stand together before the sound of Vorbis.
pub fn heads(config: &[u8]) -> Option<[&[u8]; 3]> {
    let (count, mut rest) = config.split_first()?;
    let mut lens = [0; 2];
    for len in &mut lens {
        loop {
            let (b, after) = rest.split_first()?;
            (rest, *len) = (after, *len + *b as usize);
            if *b < 255 {
                break;
            }
        }
    }
    let (first, rest) = rest.split_at_checked(lens[0])?;
    let (second, third) = rest.split_at_checked(lens[1])?;
    (*count == 2).then_some([first, second, third])
}

/// The first sound of a file, and what kind it is.
pub fn open(source: &mut impl Source) -> Result<(webm::Webm, webm::Track), String> {
    let (webm, track) = webm::Webm::open(source, webm::SOUND)?.ok_or("there is no sound in this file")?;
    match &track.codec[..] {
        _ if track.is_wrapped => Err("the sound of this film is protected".into()),
        "A_VORBIS" | "A_OPUS" => Ok((webm, track)),
        _ => Err("this film contains another kind of sound, only Opus and Vorbis can be played".into()),
    }
}

impl Webm {
    pub fn new(webm: webm::Webm, track: webm::Track) -> Result<(Self, Facts), String> {
        let packets = heads(&track.config).and_then(|h| Packets::new(h[0], h[2])).ok_or("this WebM file is damaged")?;
        let rate = packets.rate;
        let length = webm.length.map(|ms| ms.saturating_mul(rate as u64) / 1000);
        Ok((Self { webm, packets }, Facts { rate, length }))
    }

    fn samples(&self, ms: u64) -> u64 {
        ms.saturating_mul(self.packets.rate as u64) / 1000
    }

    fn load(source: &mut impl Source, block: &Block) -> Result<Vec<u8>, String> {
        read_exactly(source, block.at, block.len.min(MAX_PACKET))
    }

    pub fn seek(&mut self, source: &mut impl Source, to: u64) -> u64 {
        self.packets.restart();
        self.begin(source, to).unwrap_or(None).unwrap_or(to)
    }

    fn begin(&mut self, source: &mut impl Source, to: u64) -> Result<Option<u64>, String> {
        self.webm.seek(source, to * 1000 / self.packets.rate as u64)?;
        // The first packet only prepares the next one.
        if let Some(block) = self.webm.next(source)? {
            self.packets.read(&Self::load(source, &block)?, &mut Vec::new());
        }
        let place = self.webm.place();
        let next = self.webm.next(source)?;
        self.webm.go(place);
        Ok(next.map(|b| self.samples(b.time)))
    }

    pub fn read(&mut self, source: &mut impl Source, out: &mut Vec<Pair>) -> Result<bool, String> {
        let Some(block) = self.webm.next(source)? else { return Ok(false) };
        self.packets.read(&Self::load(source, &block)?, out);
        Ok(true)
    }
}
