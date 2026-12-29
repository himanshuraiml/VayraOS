//! H.264 and H.265 in files: each packet is a row of "units" (NAL) with their lengths before
//! them, and what describes the pictures stands apart (`avcC`, `hvcC`). Decoders get "byte
//! streams" (Annex B) instead: a mark before each unit, and the description before each picture
//! with which one can start.

use alloc::vec::Vec;

use crate::Codec;

const MARK: [u8; 4] = [0, 0, 0, 1];

/// What decoders need to know, and how it stands in packets.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Setup {
    /// Comes before each packet with which one can start.
    pub config: Vec<u8>,
    /// Bytes of the lengths before units. 0: packets are given as they are.
    lengths: usize,
}

impl Setup {
    /// `None`: it is damaged.
    pub fn of(codec: Codec, about: &[u8]) -> Option<Self> {
        match codec {
            // Four bytes describe it, then comes what the decoder reads.
            Codec::Av1 => Some(Self { config: about.get(4..).unwrap_or(&[]).to_vec(), lengths: 0 }),
            Codec::Vp8 | Codec::Vp9 => Some(Self::default()),
            Codec::H264 => {
                let mut own = Self { config: Vec::new(), lengths: (*about.get(4)? & 3) as usize + 1 };
                let rest = own.take(about.get(6..)?, about[5] & 31)?;
                let (&count, rest) = rest.split_first()?;
                own.take(rest, count)?;
                Some(own)
            }
            Codec::H265 => {
                let mut own = Self { config: Vec::new(), lengths: (*about.get(21)? & 3) as usize + 1 };
                let (&kinds, mut rest) = about.get(22..)?.split_first()?;
                for _ in 0..kinds {
                    let (&[_, high, low], units) = rest.split_first_chunk::<3>()?;
                    rest = (0..u16::from_be_bytes([high, low])).try_fold(units, |rest, _| own.take(rest, 1))?;
                }
                Some(own)
            }
        }
    }

    /// Takes units with two bytes of length each, and returns what follows.
    fn take<'a>(&mut self, mut data: &'a [u8], count: u8) -> Option<&'a [u8]> {
        for _ in 0..count {
            let (len, rest) = data.split_first_chunk::<2>()?;
            let (unit, after) = rest.split_at_checked(u16::from_be_bytes(*len) as usize)?;
            self.config.extend(MARK);
            self.config.extend(unit);
            data = after;
        }
        Some(data)
    }

    /// A packet for the decoder. What is damaged of it is left out.
    pub fn packet(&self, data: &[u8], is_key: bool) -> Vec<u8> {
        let config = if is_key { &self.config[..] } else { &[] };
        let mut all = Vec::with_capacity(config.len() + data.len() + 16);
        all.extend(config);
        if self.lengths == 0 {
            all.extend(data);
            return all;
        }
        let mut rest = data;
        while let Some((len, after)) = rest.split_at_checked(self.lengths) {
            let len = len.iter().fold(0, |n, b| n << 8 | *b as usize);
            let unit = &after[..len.min(after.len())];
            // Empty ones would be read as zeros of the next.
            if !unit.is_empty() {
                all.extend(MARK);
                all.extend(unit);
            }
            rest = &after[unit.len()..];
        }
        all
    }
}
