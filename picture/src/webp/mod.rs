//! WebP pictures, with and without loss, and the first picture of a moving one.
//!
//! The decoders in this folder come from the `image-webp` project 0.2.4 (MIT or Apache-2.0, see
//! the licences next to this file), changed to need no operating system. This file and `io.rs`
//! are ours.

#[allow(dead_code)]
mod huffman;
mod io;
#[allow(dead_code)]
mod loop_filter;
#[allow(dead_code)]
mod lossless;
#[allow(dead_code)]
mod lossless_transform;
#[allow(dead_code)]
mod transform;
#[allow(dead_code)]
mod vp8;
#[allow(dead_code)]
mod vp8_arithmetic_decoder;
#[allow(dead_code)]
mod yuv;

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use crate::Picture;

#[derive(Debug)]
#[allow(dead_code)]
pub(crate) enum DecodingError {
    LosslessSignatureInvalid(u8),
    VersionNumberInvalid(u8),
    InvalidColorCacheBits(u8),
    HuffmanError,
    BitStreamError,
    TransformError,
    Vp8MagicInvalid([u8; 3]),
    NotEnoughInitData,
    ColorSpaceInvalid(u8),
    LumaPredictionModeInvalid(i8),
    IntraPredictionModeInvalid(i8),
    ChromaPredictionModeInvalid(i8),
    InconsistentImageSizes,
    UnsupportedFeature(String),
}

#[derive(Clone, Copy)]
#[allow(dead_code)]
pub(crate) enum UpsamplingMethod {
    Bilinear,
    Simple,
}

pub fn is(data: &[u8]) -> bool {
    data.starts_with(b"RIFF") && data.get(8..12) == Some(b"WEBP")
}

/// The named parts of a file. A cut off part gives what there is of it.
fn parts(mut data: &[u8]) -> impl Iterator<Item = (&[u8], &[u8])> {
    core::iter::from_fn(move || {
        let (head, rest) = data.split_at_checked(8)?;
        let len = u32::from_le_bytes(head[4..].try_into().ok()?) as usize;
        let part = &rest[..len.min(rest.len())];
        data = rest.get(len.saturating_add(len & 1)..).unwrap_or(&[]);
        Some((&head[..4], part))
    })
}

fn number(data: &[u8], at: usize) -> Option<usize> {
    let b = data.get(at..at + 3)?;
    Some(b[0] as usize | (b[1] as usize) << 8 | (b[2] as usize) << 16)
}

pub fn decode(data: &[u8], most: usize) -> Option<Picture> {
    let data = data.get(12..)?;
    let head = parts(data).find(|p| p.0 == b"VP8X").map(|p| p.1);
    let Some(frame) = parts(data).find(|p| p.0 == b"ANMF").map(|p| p.1) else { return still(data, most) };
    // The first picture of a moving one covers only a part of the whole.
    let (w, h) = (number(head?, 4)? + 1, number(head?, 7)? + 1);
    if w.checked_mul(h)? > most {
        return None;
    }
    let (x, y) = (number(frame, 0)? * 2, number(frame, 3)? * 2);
    let part = still(frame.get(16..)?, most)?;
    if x + part.w > w || y + part.h > h {
        return None;
    }
    if (part.w, part.h) == (w, h) {
        return Some(part);
    }
    let mut pixels = vec![0; w * h];
    for (row, from) in part.pixels.chunks_exact(part.w).enumerate() {
        pixels[(y + row) * w + x..][..part.w].copy_from_slice(from);
    }
    Some(Picture { pixels, w, h })
}

fn still(data: &[u8], most: usize) -> Option<Picture> {
    let part = |name: &[u8]| parts(data).find(|p| p.0 == name).map(|p| p.1);
    if let Some(data) = part(b"VP8L") {
        // The size stands in the first bits.
        let bits = u32::from_le_bytes(data.get(1..5)?.try_into().ok()?);
        let (w, h) = ((bits & 0x3FFF) as usize + 1, (bits >> 14 & 0x3FFF) as usize + 1);
        let clear = bits >> 28 & 1 != 0;
        let bytes = lossless(data, w, h, most, false)?;
        let pixel = |p: &[u8]| u32::from_be_bytes([if clear { p[3] } else { 255 }, p[0], p[1], p[2]]);
        return Some(Picture { pixels: bytes.chunks_exact(4).map(pixel).collect(), w, h });
    }
    let data = part(b"VP8 ")?;
    let size = |at: usize| Some((u16::from_le_bytes([*data.get(at)?, *data.get(at + 1)?]) & 0x3FFF) as usize);
    let (w, h) = (size(6)?, size(8)?);
    if w * h == 0 || w * h > most {
        return None;
    }
    let frame = vp8::Vp8Decoder::decode_frame(data).ok()?;
    let mut bytes = vec![0; w * h * 3];
    frame.fill_rgb(&mut bytes, UpsamplingMethod::Bilinear);
    let alpha = part(b"ALPH").and_then(|a| transparency(a, w, h, most));
    let alpha = |i: usize| alpha.as_ref().map_or(255, |a| a[i]);
    let pixels = bytes.chunks_exact(3).enumerate();
    Some(Picture { pixels: pixels.map(|(i, p)| u32::from_be_bytes([alpha(i), p[0], p[1], p[2]])).collect(), w, h })
}

fn lossless(data: &[u8], w: usize, h: usize, most: usize, bare: bool) -> Option<Vec<u8>> {
    if w * h > most {
        return None;
    }
    let mut out = vec![0; w * h * 4];
    lossless::LosslessDecoder::new(data).decode_frame(w as u32, h as u32, bare, &mut out).ok()?;
    Some(out)
}

/// How much is seen of each pixel of a picture with loss.
fn transparency(data: &[u8], w: usize, h: usize, most: usize) -> Option<Vec<u8>> {
    let (kind, data) = data.split_first()?;
    let mut out: Vec<u8> = match kind & 3 {
        0 => data.get(..w * h)?.to_vec(),
        1 => lossless(data, w, h, most, true)?.chunks_exact(4).map(|p| p[1]).collect(),
        _ => return None,
    };
    // Each value is only the difference to what its neighbours suggest.
    for i in 0..if kind >> 2 & 3 == 0 { 0 } else { w * h } {
        let (x, y) = (i % w, i / w);
        let guess = match (kind >> 2 & 3, x, y) {
            (_, 0, 0) => 0,
            (_, _, 0) | (1, 1.., _) => out[i - 1],
            (_, 0, _) | (2, ..) => out[i - w],
            _ => (out[i - 1] as i32 + out[i - w] as i32 - out[i - w - 1] as i32).clamp(0, 255) as u8,
        };
        out[i] = out[i].wrapping_add(guess);
    }
    Some(out)
}
