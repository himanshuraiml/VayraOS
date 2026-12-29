//! What a file says about its music: title, artist, album and a picture.

use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::{flac, mp4, vorbis, read_exactly, Source};

const MAX_PICTURE: u64 = 4 << 20;
const MAX_TEXT: u64 = 64 * 1024;

#[derive(Debug, Default, Clone, PartialEq)]
pub struct Tags {
    pub title: String,
    pub artist: String,
    pub album: String,
    /// A file, mostly JPEG or PNG; empty if there is none.
    pub picture: Vec<u8>,
}

/// The size of the tags at the start of a file with everything, if there are any.
pub fn id3_size(start: &[u8]) -> Option<u64> {
    let [b'I', b'D', b'3', _, _, flags, sizes @ ..] = start else { return None };
    let size = sizes.get(..4)?.iter().fold(0, |n, b| n << 7 | (b & 0x7F) as u64);
    Some(10 + size + if flags & 0x10 != 0 { 10 } else { 0 })
}

/// Reads them. Whatever is damaged or missing is empty.
pub fn tags(source: &mut impl Source) -> Tags {
    let mut tags = Tags::default();
    let _ = match flac::start(source) {
        Ok(Some(at)) => from_flac(source, at, &mut tags),
        _ if read_exactly(source, 0, 4).is_ok_and(|s| s == b"OggS") => {
            vorbis::comments(source).map(|data| comments(&data, &mut tags))
        }
        _ if read_exactly(source, 0, 8).is_ok_and(|s| mp4::is_mp4(&s)) => {
            let text = |data: Vec<u8>| String::from_utf8_lossy(&data).into_owned();
            mp4::tags(source, MAX_PICTURE, |name, data| match name {
                b"\xA9nam" => tags.title = text(data),
                b"\xA9ART" => tags.artist = text(data),
                b"\xA9alb" => tags.album = text(data),
                b"covr" => tags.picture = data,
                _ => {}
            })
        }
        _ => from_id3(source, &mut tags),
    };
    for text in [&mut tags.title, &mut tags.artist, &mut tags.album] {
        let clean: String = text.chars().filter(|c| !c.is_control()).take(300).collect();
        *text = clean.trim().to_string();
    }
    tags
}

/// The next text, which has its length before it.
fn piece(rest: &mut &[u8]) -> Option<String> {
    let (size, after) = rest.split_first_chunk::<4>()?;
    let (text, after) = after.split_at_checked(u32::from_le_bytes(*size) as usize)?;
    *rest = after;
    Some(String::from_utf8_lossy(text).into_owned())
}

fn from_flac(source: &mut impl Source, at: u64, tags: &mut Tags) -> Result<(), String> {
    for (kind, at, len) in flac::parts(source, at)?.0 {
        match kind {
            4 => comments(&read_exactly(source, at, len.min(MAX_TEXT) as usize)?, tags),
            6 if tags.picture.is_empty() && len < MAX_PICTURE => {
                tags.picture = picture(&read_exactly(source, at, len as usize)?);
            }
            _ => {}
        }
    }
    Ok(())
}

/// Lines like `TITLE=...`, as in FLAC and OGG files.
fn comments(data: &[u8], tags: &mut Tags) {
    let mut rest = data;
    piece(&mut rest); // The program that made the file.
    rest = rest.get(4..).unwrap_or(&[]);
    while let Some(line) = piece(&mut rest) {
        let Some((name, value)) = line.split_once('=') else { continue };
        let to = match name.to_ascii_lowercase().as_str() {
            "title" => &mut tags.title,
            "artist" => &mut tags.artist,
            "album" => &mut tags.album,
            "metadata_block_picture" if tags.picture.is_empty() => {
                tags.picture = picture(&base64(value));
                continue;
            }
            _ => continue,
        };
        if to.is_empty() {
            *to = value.into();
        }
    }
}

fn base64(text: &str) -> Vec<u8> {
    let (mut out, mut all, mut bits) = (Vec::with_capacity(text.len() / 4 * 3), 0u32, 0);
    for b in text.bytes() {
        let n = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => continue,
        };
        (all, bits) = (all << 6 | n as u32, bits + 6);
        if bits >= 8 {
            bits -= 8;
            out.push((all >> bits) as u8);
        }
    }
    out
}

/// The picture in a block that also describes it.
fn picture(data: &[u8]) -> Vec<u8> {
    let number = |at: usize| data.get(at..at.checked_add(4)?).map(|b| u32::from_be_bytes(b.try_into().unwrap()) as usize);
    let find = || {
        let kind_end = 8usize.checked_add(number(4)?)?;
        let text_end = kind_end.checked_add(4)?.checked_add(number(kind_end)?)?;
        let from = text_end.checked_add(20)?;
        data.get(from..from.checked_add(number(text_end + 16)?)?)
    };
    find().unwrap_or(&[]).to_vec()
}

/// Text in one of the four encodings; the first byte says which.
fn text(data: &[u8]) -> String {
    let Some((kind, data)) = data.split_first() else { return String::new() };
    let wide = |data: &[u8], big: bool| {
        let units = data.chunks_exact(2).map(|b| if big { u16::from_be_bytes([b[0], b[1]]) } else { u16::from_le_bytes([b[0], b[1]]) });
        char::decode_utf16(units.take_while(|u| *u != 0)).map(|c| c.unwrap_or('\u{FFFD}')).collect()
    };
    match (kind, data) {
        (1, [0xFE, 0xFF, rest @ ..]) => wide(rest, true),
        (1, [0xFF, 0xFE, rest @ ..]) => wide(rest, false),
        (1, rest) => wide(rest, false),
        (2, rest) => wide(rest, true),
        (3, rest) => String::from_utf8_lossy(rest.split(|b| *b == 0).next().unwrap_or(&[])).into_owned(),
        // Many programs write other encodings here all the same.
        (_, rest) => old_text(rest),
    }
}

fn old_text(data: &[u8]) -> String {
    let data = data.split(|b| *b == 0).next().unwrap_or(&[]);
    core::str::from_utf8(data).map_or_else(|_| data.iter().map(|b| *b as char).collect(), String::from)
}

/// What is left of `data` after a text that ends with a zero.
fn after_text(kind: u8, data: &[u8]) -> &[u8] {
    if matches!(kind, 1 | 2) {
        let at = data.chunks_exact(2).position(|c| c == [0, 0]).map_or(data.len(), |i| i * 2 + 2);
        return &data[at..];
    }
    let at = data.iter().position(|b| *b == 0).map_or(data.len(), |i| i + 1);
    &data[at..]
}

fn from_id3(source: &mut impl Source, tags: &mut Tags) -> Result<(), String> {
    let start = read_exactly(source, 0, 10)?;
    if let Some(end) = id3_size(&start) {
        let version = start[3];
        // The oldest kind has shorter names and sizes.
        let short = version == 2;
        let mut at = 10;
        if start[5] & 0x40 != 0 && !short {
            let size = read_exactly(source, at, 4)?;
            let size = size.iter().fold(0u64, |n, b| if version == 4 { n << 7 } else { n << 8 } | *b as u64);
            at += size + if version == 4 { 0 } else { 4 };
        }
        for _ in 0..500 {
            let head = read_exactly(source, at, if short { 6 } else { 10 })?;
            if at >= end || head.len() < 6 || head[0] == 0 {
                break;
            }
            let (name, size) = head.split_at(if short { 3 } else { 4 });
            let size = match version {
                2 => size.iter().fold(0, |n, b| n << 8 | *b as u64),
                4 => size.iter().take(4).fold(0, |n, b| n << 7 | *b as u64),
                _ => size.iter().take(4).fold(0, |n, b| n << 8 | *b as u64),
            };
            at += head.len() as u64;
            let to = match name {
                b"TIT2" | b"TT2" => Some(&mut tags.title),
                b"TPE1" | b"TP1" => Some(&mut tags.artist),
                b"TALB" | b"TAL" => Some(&mut tags.album),
                _ => None,
            };
            if let Some(to) = to {
                *to = text(&read_exactly(source, at, size.min(MAX_TEXT) as usize)?);
            } else if matches!(name, b"APIC" | b"PIC") && size < MAX_PICTURE && tags.picture.is_empty() {
                let data = read_exactly(source, at, size as usize)?;
                if let Some((kind, rest)) = data.split_first() {
                    // Its kind as text, a number, and words about it.
                    let rest = if short { rest.get(3..).unwrap_or(&[]) } else { after_text(0, rest) };
                    tags.picture = after_text(*kind, rest.get(1..).unwrap_or(&[])).to_vec();
                }
            }
            at += size;
        }
    }
    if tags.title.is_empty() && source.size() > 128 {
        // The very old kind stands at the end.
        let old = read_exactly(source, source.size() - 128, 128)?;
        if let Some(rest) = old.strip_prefix(b"TAG").filter(|r| r.len() == 125) {
            tags.title = old_text(&rest[..30]);
            for (to, from) in [(&mut tags.artist, 30), (&mut tags.album, 60)] {
                if to.is_empty() {
                    *to = old_text(&rest[from..from + 30]);
                }
            }
        }
    }
    Ok(())
}
