//! Reads BMP pictures: 1, 4, 8, 16, 24 and 32 bits, also packed with run lengths.

use alloc::vec::Vec;

fn number(data: &[u8], at: usize, len: usize) -> Option<u32> {
    Some(data.get(at..at.checked_add(len)?)?.iter().rev().fold(0, |n, b| n << 8 | *b as u32))
}

/// The part of a pixel that a mask selects, as 0 to 255.
fn channel(pixel: u32, mask: u32) -> u32 {
    if mask == 0 {
        return 0;
    }
    let most = mask >> mask.trailing_zeros();
    let value = (pixel & mask) >> mask.trailing_zeros();
    ((value as u64 * 255 + most as u64 / 2) / most as u64) as u32
}

/// Pixels as `0xAARRGGBB`, width and height. `None` if it is damaged, unknown or has more
/// than `most` pixels.
pub fn decode(data: &[u8], most: usize) -> Option<(Vec<u32>, usize, usize)> {
    if !data.starts_with(b"BM") {
        return None;
    }
    let start = number(data, 10, 4)? as usize;
    let head = number(data, 14, 4)? as usize;
    // The oldest kind has short numbers.
    let old = head == 12;
    let (w, h) = match old {
        true => (number(data, 18, 2)? as i32, number(data, 20, 2)? as i32),
        false => (number(data, 18, 4)? as i32, number(data, 22, 4)? as i32),
    };
    let from_top = h < 0;
    let (w, h) = (usize::try_from(w).ok()?, h.unsigned_abs() as usize);
    if w == 0 || h == 0 || w > 1 << 20 || h > 1 << 20 || w * h > most {
        return None;
    }
    let bits = number(data, if old { 24 } else { 28 }, 2)? as usize;
    let packing = if old { 0 } else { number(data, 30, 4)? };
    let mut masks = match bits {
        16 => [0x7C00, 0x03E0, 0x001F, 0],
        _ => [0xFF_0000, 0xFF00, 0xFF, 0],
    };
    if matches!(packing, 3 | 6) {
        for (i, mask) in masks.iter_mut().enumerate().take(if packing == 6 || head >= 56 { 4 } else { 3 }) {
            *mask = number(data, 54 + 4 * i, 4)?;
        }
    }
    let mut colors = [0xFF00_0000u32; 256];
    if bits <= 8 {
        let size = if old { 3 } else { 4 };
        let count = match if old { 0 } else { number(data, 46, 4)? as usize } {
            0 => 1 << bits,
            n => n.min(256),
        };
        for (i, color) in colors.iter_mut().enumerate().take(count) {
            *color |= number(data, 14 + head + i * size, 3)?;
        }
    }
    let mut pixels = alloc::vec![0; w * h];
    // Rows go up from the last one, unless the height is negative.
    let row_of = |y: usize| if from_top { y } else { h - 1 - y };
    match (packing, bits) {
        (1, 8) | (2, 4) => unpack(data.get(start..)?, bits == 4, w, h, |x, y, i| {
            pixels[row_of(y) * w + x] = colors[i as usize];
        }),
        (0 | 3 | 6, 1 | 4 | 8 | 16 | 24 | 32) => {
            let stride = (w * bits).div_ceil(32) * 4;
            for y in 0..h {
                let row = data.get(start.checked_add(y * stride)?..)?;
                let row = row.get(..(w * bits).div_ceil(8))?;
                for x in 0..w {
                    pixels[row_of(y) * w + x] = if bits <= 8 {
                        let shift = 8 - bits - x * bits % 8;
                        colors[(row[x * bits / 8] >> shift) as usize & ((1 << bits) - 1)]
                    } else {
                        let p = number(row, x * bits / 8, bits / 8)?;
                        let alpha = if masks[3] == 0 { 255 } else { channel(p, masks[3]) };
                        alpha << 24 | channel(p, masks[0]) << 16 | channel(p, masks[1]) << 8 | channel(p, masks[2])
                    };
                }
            }
        }
        _ => return None,
    }
    Some((pixels, w, h))
}

/// Run lengths. What is left out stays transparent, and a damaged end is left out.
fn unpack(data: &[u8], half: bool, w: usize, h: usize, mut put: impl FnMut(usize, usize, u8)) {
    let (mut x, mut y) = (0, 0);
    let mut rest = data;
    let index = |b: u8, i: usize| match half {
        true if i % 2 == 0 => b >> 4,
        true => b & 15,
        false => b,
    };
    while let [count, value, after @ ..] = rest {
        rest = after;
        match (count, value) {
            (0, 0) => (x, y) = (0, y + 1),
            (0, 1) => return,
            (0, 2) => {
                let [right, up, after @ ..] = rest else { return };
                (x, y) = (x + *right as usize, y + *up as usize);
                rest = after;
            }
            (0, n) => {
                let n = *n as usize;
                let bytes = if half { n.div_ceil(2) } else { n };
                let Some(part) = rest.get(..bytes) else { return };
                for i in 0..n {
                    if x < w && y < h {
                        put(x, y, index(part[if half { i / 2 } else { i }], i));
                    }
                    x += 1;
                }
                rest = rest.get(bytes.next_multiple_of(2)..).unwrap_or(&[]);
            }
            (n, value) => {
                for i in 0..*n as usize {
                    if x < w && y < h {
                        put(x, y, index(*value, i));
                    }
                    x += 1;
                }
            }
        }
        if y >= h {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec;

    fn file(w: i32, h: i32, bits: u16, packing: u32, colors: &[u32], data: &[u8]) -> Vec<u8> {
        let mut f = b"BM\0\0\0\0\0\0\0\0".to_vec();
        f.extend((54 + colors.len() as u32 * 4).to_le_bytes());
        f.extend(40u32.to_le_bytes());
        f.extend(w.to_le_bytes());
        f.extend(h.to_le_bytes());
        f.extend(1u16.to_le_bytes());
        f.extend(bits.to_le_bytes());
        f.extend(packing.to_le_bytes());
        f.extend([0; 12]);
        f.extend((if bits <= 8 { colors.len() as u32 } else { 0 }).to_le_bytes());
        f.extend([0; 4]);
        colors.iter().for_each(|c| f.extend(c.to_le_bytes()));
        f.extend(data);
        f
    }

    const RED: u32 = 0xFFFF_0000;
    const BLUE: u32 = 0xFF00_00FF;

    #[test]
    fn all_kinds() {
        // The lower row comes first; rows end at a multiple of four bytes.
        let f = file(2, 2, 24, 0, &[], &[255, 0, 0, 255, 0, 0, 0, 0, 0, 0, 255, 0, 0, 255, 0, 0]);
        assert_eq!(decode(&f, 4), Some((vec![RED, RED, BLUE, BLUE], 2, 2)));
        assert_eq!(decode(&f, 3), None);
        let f = file(1, -2, 32, 0, &[], &[0, 0, 255, 9, 255, 0, 0, 9]);
        assert_eq!(decode(&f, 4), Some((vec![RED, BLUE], 1, 2)));
        let f = file(3, 1, 1, 0, &[0x0000FF, 0xFF0000], &[0b0100_0000, 0, 0, 0]);
        assert_eq!(decode(&f, 4), Some((vec![BLUE, RED, BLUE], 3, 1)));
        let f = file(3, 1, 4, 0, &[0x0000FF, 0xFF0000], &[0x10, 0x10, 0, 0]);
        assert_eq!(decode(&f, 4), Some((vec![RED, BLUE, RED], 3, 1)));
        let f = file(2, 1, 16, 0, &[], &[0, 0x7C, 0x1F, 0]);
        assert_eq!(decode(&f, 4), Some((vec![RED, BLUE], 2, 1)));
        let f = file(1, 1, 16, 3, &[0xF800, 0x07E0, 0x001F], &[0, 0xF8, 0, 0]);
        assert_eq!(decode(&f, 4), Some((vec![RED], 1, 1)));
        let runs = [2, 1, 0, 0, 0, 3, 0, 1, 0, 0, 0, 1];
        let f = file(3, 2, 8, 1, &[0x0000FF, 0xFF0000], &runs);
        assert_eq!(decode(&f, 6), Some((vec![BLUE, RED, BLUE, RED, RED, 0], 3, 2)));
    }

    #[test]
    fn takes_anything() {
        let good = file(3, 2, 8, 1, &[1, 2], &[2, 1, 0, 0, 0, 3, 0, 1, 0, 0, 0, 1]);
        for i in 0..good.len() {
            let _ = decode(&good[..i], 100);
            for b in [0, 1, 2, 4, 8, 16, 24, 32, 127, 128, 255] {
                let mut bad = good.clone();
                bad[i] = b;
                let _ = decode(&bad, 100);
            }
        }
    }
}
