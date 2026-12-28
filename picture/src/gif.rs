//! GIF pictures. [`Gif`] gives one picture after the other, so that a long film needs no more
//! memory than two of them.

use alloc::vec;
use alloc::vec::Vec;

use crate::Picture;

pub struct Gif<D> {
    data: D,
    at: usize,
    /// Where the first picture starts.
    first: usize,
    colors: Vec<u32>,
    /// What is seen now.
    shown: Picture,
    /// What is done with the last picture before the next is drawn.
    after: After,
}

enum After {
    Keep,
    Clear([usize; 4]),
    Back(Vec<u32>),
}

pub fn is(data: &[u8]) -> bool {
    data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a")
}

/// Three bytes for each color.
fn colors(data: &[u8], at: &mut usize, flags: u8) -> Option<Vec<u32>> {
    if flags & 0x80 == 0 {
        return Some(Vec::new());
    }
    let len = 3 << ((flags & 7) + 1);
    let table = data.get(*at..*at + len)?;
    *at += len;
    Some(table.chunks_exact(3).map(|c| u32::from_be_bytes([255, c[0], c[1], c[2]])).collect())
}

impl<D: AsRef<[u8]>> Gif<D> {
    /// `None` if it is damaged or has more than `most` pixels.
    pub fn new(file: D, most: usize) -> Option<Self> {
        let data = file.as_ref();
        let number = |at: usize| Some(u16::from_le_bytes([*data.get(at)?, *data.get(at + 1)?]) as usize);
        let (w, h) = (number(6)?, number(8)?);
        if !is(data) || w * h == 0 || w * h > most {
            return None;
        }
        let mut at = 13;
        let colors = colors(data, &mut at, *data.get(10)?)?;
        let shown = Picture { pixels: vec![0; w * h], w, h };
        Some(Self { data: file, at, first: at, colors, shown, after: After::Keep })
    }

    pub fn shown(&self) -> &Picture {
        &self.shown
    }

    pub fn into_shown(self) -> Picture {
        self.shown
    }

    /// Starts from the beginning.
    pub fn again(&mut self) {
        self.at = self.first;
        self.after = After::Keep;
        self.shown.pixels.fill(0);
    }

    fn byte(&mut self) -> Option<u8> {
        self.at += 1;
        self.data.as_ref().get(self.at - 1).copied()
    }

    fn number(&mut self) -> Option<usize> {
        Some(u16::from_le_bytes([self.byte()?, self.byte()?]) as usize)
    }

    /// The next piece of up to 255 bytes; an empty one is the last.
    fn piece(&mut self) -> Option<&[u8]> {
        let len = self.byte()? as usize;
        let start = self.at.min(self.data.as_ref().len());
        self.at = start + len;
        let data = self.data.as_ref();
        Some(&data[start..self.at.min(data.len())])
    }

    /// Draws the next picture. How long it is shown, in milliseconds; `None` after the last one.
    pub fn next(&mut self) -> Option<u32> {
        let (mut flags, mut time, mut clear) = (0, 0, 0);
        loop {
            match self.byte()? {
                0x21 => {
                    let kind = self.byte()?;
                    let mut first = true;
                    loop {
                        let piece = self.piece()?;
                        if let (0xF9, true, [f, a, b, c, ..]) = (kind, first, piece) {
                            (flags, time, clear) = (*f, u16::from_le_bytes([*a, *b]) as u32 * 10, *c);
                        }
                        first = false;
                        if piece.is_empty() {
                            break;
                        }
                    }
                }
                0x2C => break,
                _ => return None,
            }
        }
        let [x, y, w, h] = [self.number()?, self.number()?, self.number()?, self.number()?];
        let about = self.byte()?;
        let own = colors(self.data.as_ref(), &mut self.at, about)?;
        let bits = self.byte()?;
        let mut packed = Vec::new();
        while let Some(piece) = self.piece().filter(|p| !p.is_empty()) {
            packed.extend_from_slice(piece);
        }
        match core::mem::replace(&mut self.after, After::Keep) {
            After::Keep => {}
            After::Clear([x, y, w, h]) => {
                for row in self.shown.pixels.chunks_exact_mut(self.shown.w).skip(y).take(h) {
                    let end = (x + w).min(row.len());
                    row[x.min(end)..end].fill(0);
                }
            }
            After::Back(pixels) => self.shown.pixels = pixels,
        }
        self.after = match flags >> 2 & 7 {
            2 => After::Clear([x, y, w, h]),
            3 => After::Back(self.shown.pixels.clone()),
            _ => After::Keep,
        };
        let colors = if own.is_empty() { &self.colors } else { &own };
        let hidden = (flags & 1 != 0).then_some(clear);
        // Pictures can come as every 8th row first, then those in between.
        let row_of = |i: usize| match about & 0x40 != 0 {
            false => i,
            true => {
                let parts = [(0, 8), (4, 8), (2, 4), (1, 2)];
                let mut i = i;
                for (start, step) in parts {
                    let count = h.saturating_sub(start).div_ceil(step);
                    if i < count {
                        return start + i * step;
                    }
                    i -= count;
                }
                h
            }
        };
        let (whole_w, whole_h) = (self.shown.w, self.shown.h);
        let pixels = &mut self.shown.pixels;
        let mut i = 0;
        let mut row = row_of(0);
        unpack(&packed, bits, w * h, |c| {
            let (px, py) = (x + i % w, y + row);
            if px < whole_w && py < whole_h && Some(c) != hidden {
                if let Some(color) = colors.get(c as usize) {
                    pixels[py * whole_w + px] = *color;
                }
            }
            i += 1;
            if i % w == 0 {
                row = row_of(i / w);
            }
        });
        // Films with no time given, or with nearly none, run at the usual ten per second.
        Some(if time < 20 { 100 } else { time })
    }
}

/// LZW with codes that get longer. Gives at most `most` values.
fn unpack(data: &[u8], bits: u8, most: usize, mut out: impl FnMut(u8)) {
    if !(1..=8).contains(&bits) {
        return;
    }
    let clear = 1usize << bits;
    // For each code the one before its last value, and that value.
    let mut before = [0u16; 4096];
    let mut last = [0u8; 4096];
    for (i, l) in last.iter_mut().enumerate().take(clear) {
        *l = i as u8;
    }
    let mut text = [0u8; 4097];
    let (mut len, mut next, mut old) = (bits as u32 + 1, clear + 2, None::<usize>);
    let (mut store, mut have, mut given, mut first) = (0u32, 0, 0, 0u8);
    for byte in data {
        store |= (*byte as u32) << have;
        have += 8;
        while have >= len {
            let code = store as usize & ((1 << len) - 1);
            store >>= len;
            have -= len;
            if code == clear {
                (len, next, old) = (bits as u32 + 1, clear + 2, None);
                continue;
            }
            if code == clear + 1 || code > next || code == next && old.is_none() {
                return;
            }
            // A code that is just being made is the last text and its own first value.
            let mut end = text.len();
            let mut c = code;
            if code == next || old.is_none() && code > clear {
                let Some(o) = old else { return };
                end -= 1;
                text[end] = first;
                c = o;
            }
            loop {
                end -= 1;
                text[end] = last[c];
                if c < clear {
                    break;
                }
                c = before[c] as usize;
            }
            first = text[end];
            for value in &text[end..] {
                if given == most {
                    return;
                }
                out(*value);
                given += 1;
            }
            if let Some(o) = old.filter(|_| next < 4096) {
                (before[next], last[next]) = (o as u16, first);
                next += 1;
                if next == 1 << len && len < 12 {
                    len += 1;
                }
            }
            old = Some(code);
        }
    }
}
