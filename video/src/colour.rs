//! From brightness and two colours to red, green and blue.

use alloc::vec;
use alloc::vec::Vec;

use crate::Picture;

/// Parts of 65536 of the two colours in red, green and blue, and how brightness grows.
struct Mix {
    dark: i32,
    bright: i32,
    red: i32,
    green: (i32, i32),
    blue: i32,
}

impl Mix {
    /// By how much red and blue count for brightness (see H.273).
    fn new(matrix: i32, full: bool, height: usize) -> Self {
        let (r, b) = match matrix {
            1 => (0.2126, 0.0722),
            4 => (0.30, 0.11),
            5 | 6 => (0.299, 0.114),
            7 => (0.212, 0.087),
            9 | 10 => (0.2627, 0.0593),
            // Not said: small ones are like television was.
            _ if height >= 720 => (0.2126, 0.0722),
            _ => (0.299, 0.114),
        };
        let g = 1.0 - r - b;
        let (y, c) = if full { (1.0, 1.0) } else { (255.0 / 219.0, 255.0 / 224.0) };
        let part = |f: f64| (f * 65536.0) as i32;
        Self {
            dark: if full { 0 } else { 16 },
            bright: part(y),
            red: part(2.0 * (1.0 - r) * c),
            green: (part(2.0 * b * (1.0 - b) / g * c), part(2.0 * r * (1.0 - r) / g * c)),
            blue: part(2.0 * (1.0 - b) * c),
        }
    }

    fn pixel(&self, y: u8, u: u8, v: u8) -> u32 {
        let y = (y as i32 - self.dark) * self.bright + 32768;
        let (u, v) = (u as i32 - 128, v as i32 - 128);
        let part = |n: i32| (n >> 16).clamp(0, 255) as u32;
        part(y + v * self.red) << 16 | part(y - u * self.green.0 - v * self.green.1) << 8 | part(y + u * self.blue)
    }
}

/// The means of squares of values: a row of the smaller picture.
fn row(p: &Picture, plane: usize, y: usize, across: usize, down: usize, sums: &mut [u32], out: &mut [u8]) {
    let from = &p.planes[plane];
    let over = p.depth - 8;
    if across == 1 && down == 1 && over == 0 {
        let row = from.row(y);
        let len = row.len().min(out.len());
        out[..len].copy_from_slice(&row[..len]);
        return;
    }
    sums.fill(0);
    let rows = down.min(from.height - (y * down).min(from.height - 1));
    for i in 0..rows {
        let row = from.row(y * down + i);
        if over == 0 {
            for (sum, part) in sums.iter_mut().zip(row.chunks(across)) {
                *sum += part.iter().map(|v| *v as u32).sum::<u32>();
            }
        } else {
            for (sum, part) in sums.iter_mut().zip(row.chunks(across * 2)) {
                *sum += part.chunks_exact(2).map(|v| u16::from_le_bytes([v[0], v[1]]) as u32).sum::<u32>();
            }
        }
    }
    let values = from.width;
    for (i, (sum, to)) in sums.iter().zip(out).enumerate() {
        let count = across.min(values.saturating_sub(i * across)).max(1) * rows;
        *to = ((sum / count as u32) >> over).min(255) as u8;
    }
}

pub fn pixels(p: &Picture, shrink: usize, out: &mut Vec<u32>) -> (usize, usize) {
    let shrink = shrink.max(1);
    let (w, h) = (p.width.div_ceil(shrink), p.height.div_ceil(shrink));
    let mix = Mix::new(p.matrix, p.full, p.height);
    // Of the colours there are fewer: how many of them make one here, and how many here share one.
    let part = |half: bool| if !half { (shrink, 1) } else if shrink % 2 == 0 { (shrink / 2, 1) } else { (shrink, 2) };
    let ((across, share_x), (down, share_y)) = (part(p.half.0), part(p.half.1));
    let mut sums = vec![0; w];
    let (mut bright, mut blue, mut red) = (vec![0; w], vec![128; w], vec![128; w]);
    let mut few = vec![0; w];
    let mut have = usize::MAX;
    out.reserve(w * h);
    for y in 0..h {
        row(p, 0, y, shrink, shrink, &mut sums, &mut bright);
        if p.has_colours && have != y / share_y {
            have = y / share_y;
            let len = w.div_ceil(share_x);
            for (plane, to) in [(1, &mut blue), (2, &mut red)] {
                if share_x == 1 {
                    row(p, plane, have, across, down, &mut sums, to);
                } else {
                    row(p, plane, have, across, down, &mut sums[..len], &mut few[..len]);
                    to.chunks_mut(2).zip(&few).for_each(|(two, one)| two.fill(*one));
                }
            }
        }
        if p.matrix == 0 && p.has_colours && p.half == (false, false) {
            // Green, blue and red themselves.
            out.extend((0..w).map(|x| (red[x] as u32) << 16 | (bright[x] as u32) << 8 | blue[x] as u32));
        } else {
            out.extend(bright.iter().zip(blue.iter().zip(&red)).map(|(y, (u, v))| mix.pixel(*y, *u, *v)));
        }
    }
    (w, h)
}
