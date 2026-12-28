//! Pictures from files: PNG, JPEG, WebP, GIF, SVG and BMP. Pixels are `0xAARRGGBB`.

use alloc::vec::Vec;

use crate::gfx::mix;
pub use vayra_picture::gif;
use vayra_picture::{svg, webp};
use zune_core::bytestream::ZCursor;
use zune_core::colorspace::ColorSpace;
use zune_core::options::DecoderOptions;

pub struct Picture {
    pub pixels: Vec<u32>,
    pub w: usize,
    pub h: usize,
}

/// Whether a file can probably be shown, by its name.
pub fn is_picture(name: &str) -> bool {
    let end = name.rsplit('.').next().unwrap_or("");
    ["png", "jpg", "jpeg", "webp", "gif", "svg", "bmp"].iter().any(|e| end.eq_ignore_ascii_case(e))
}

fn is_png(data: &[u8]) -> bool {
    data.starts_with(b"\x89PNG")
}

fn is_jpeg(data: &[u8]) -> bool {
    data.starts_with(&[0xFF, 0xD8, 0xFF])
}

/// Whether [`decode`] knows this kind of file.
pub fn is_known(data: &[u8]) -> bool {
    is_png(data) || is_jpeg(data) || webp::is(data) || gif::is(data) || svg::is(data) || data.starts_with(b"BM")
}

impl From<vayra_picture::Picture> for Picture {
    fn from(p: vayra_picture::Picture) -> Self {
        Self { pixels: p.pixels, w: p.w, h: p.h }
    }
}

/// Like [`decode`], and tells the size that a picture has by itself. A drawing is drawn as
/// large as `wanted`, where 0 is no wish.
pub fn decode_for(data: &[u8], wanted: (usize, usize), most: usize) -> Option<Option<(Picture, (usize, usize))>> {
    if svg::is(data) {
        return Some(svg::decode(data, wanted, most).map(|(p, own)| (p.into(), own)));
    }
    let picture = decode(data, most)?;
    Some(picture.map(|p| {
        let own = (p.w, p.h);
        (p, own)
    }))
}

/// `None` if it is another kind of file; `Some(None)` if it is damaged or has more than
/// `most` pixels. Of a film, the first picture.
pub fn decode(data: &[u8], most: usize) -> Option<Option<Picture>> {
    match data {
        _ if is_png(data) => Some(png(data, most)),
        _ if is_jpeg(data) => Some(jpeg(data, most).map(|p| p.turned(orientation(data)))),
        _ if webp::is(data) => Some(webp::decode(data, most).map(Picture::from)),
        _ if gif::is(data) => Some(gif::Gif::new(data, most).and_then(|mut film| {
            film.next()?;
            Some(film.into_shown().into())
        })),
        _ if svg::is(data) => Some(svg::decode(data, (0, 0), most).map(|p| p.0.into())),
        [b'B', b'M', ..] => Some(new_os_hal::bmp::decode(data, most).map(|(pixels, w, h)| Picture { pixels, w, h })),
        _ => None,
    }
}

fn options() -> DecoderOptions {
    DecoderOptions::default().set_max_width(16_000).set_max_height(16_000)
}

fn png(data: &[u8], most: usize) -> Option<Picture> {
    let options = options().png_set_strip_to_8bit(true).png_set_add_alpha_channel(true);
    let mut decoder = zune_png::PngDecoder::new_with_options(ZCursor::new(data), options);
    decoder.decode_headers().ok()?;
    let (w, h) = decoder.dimensions()?;
    if w * h > most {
        return None;
    }
    let bytes = decoder.decode_raw().ok()?;
    let pixel = |r: u8, g: u8, b: u8, a: u8| u32::from_be_bytes([a, r, g, b]);
    let pixels: Vec<u32> = match decoder.colorspace()? {
        ColorSpace::RGBA => bytes.chunks_exact(4).map(|p| pixel(p[0], p[1], p[2], p[3])).collect(),
        ColorSpace::RGB => bytes.chunks_exact(3).map(|p| pixel(p[0], p[1], p[2], 255)).collect(),
        ColorSpace::LumaA => bytes.chunks_exact(2).map(|p| pixel(p[0], p[0], p[0], p[1])).collect(),
        ColorSpace::Luma => bytes.iter().map(|p| pixel(*p, *p, *p, 255)).collect(),
        _ => return None,
    };
    (pixels.len() == w * h).then_some(Picture { pixels, w, h })
}

fn jpeg(data: &[u8], most: usize) -> Option<Picture> {
    let options = options().jpeg_set_out_colorspace(ColorSpace::RGB);
    let mut decoder = zune_jpeg::JpegDecoder::new_with_options(ZCursor::new(data), options);
    decoder.decode_headers().ok()?;
    let (w, h) = decoder.dimensions()?;
    if w * h > most {
        return None;
    }
    let bytes = decoder.decode().ok()?;
    let pixels: Vec<u32> = bytes.chunks_exact(3).map(|p| u32::from_be_bytes([255, p[0], p[1], p[2]])).collect();
    (pixels.len() == w * h).then_some(Picture { pixels, w, h })
}

/// How a camera was held, 1 to 8, from the EXIF part of a JPEG file.
fn orientation(data: &[u8]) -> u16 {
    let find = || {
        let mut at = 2;
        loop {
            let [0xFF, kind, a, b] = *data.get(at..at + 4)? else { return None };
            let len = u16::from_be_bytes([a, b]) as usize;
            let part = data.get(at + 4..at + 2 + len)?;
            if let (0xE1, Some(tiff)) = (kind, part.strip_prefix(b"Exif\0\0")) {
                let little = tiff.starts_with(b"II");
                let number = |at: usize, len: usize| {
                    let bytes = tiff.get(at..at + len)?.iter();
                    let add = |n: usize, b: &u8| n << 8 | *b as usize;
                    Some(if little { bytes.rev().fold(0, add) } else { bytes.fold(0, add) })
                };
                let table = number(4, 4)?;
                return (0..number(table, 2)?)
                    .map(|i| table + 2 + i * 12)
                    .find(|e| number(*e, 2) == Some(0x112))
                    .and_then(|e| number(e + 8, 2))
                    .map(|n| n as u16);
            }
            if kind == 0xDA {
                return None; // The picture itself.
            }
            at += 2 + len;
        }
    };
    find().unwrap_or(1)
}

impl Picture {
    /// Makes one of `w` x `h` pixels, where `from` tells for each pixel which one it was.
    fn rebuilt(&self, w: usize, h: usize, from: impl Fn(usize, usize) -> (usize, usize)) -> Self {
        let mut pixels = Vec::with_capacity(w * h);
        for y in 0..h {
            pixels.extend((0..w).map(|x| {
                let (x, y) = from(x, y);
                self.pixels[y * self.w + x]
            }));
        }
        Self { pixels, w, h }
    }

    /// Fills `nw` x `nh` pixels: as large as needed, and cut off at the edges.
    pub fn covering(self, nw: usize, nh: usize) -> Vec<u32> {
        let (w, h) = (self.w, self.h);
        if (w, h) == (nw, nh) {
            return self.pixels;
        }
        // Places in the picture in 1/256 of a pixel; the middle stays in the middle.
        let step = (w * 256 / nw).min(h * 256 / nh).max(1);
        let place = |i: usize, new: usize, old: usize| {
            let at = ((old * 256 - new * step) / 2 + i * step).min((old - 1) * 256);
            (at / 256, (at / 256 + 1).min(old - 1), at as u32 % 256)
        };
        let mut out = Vec::with_capacity(nw * nh);
        for y in 0..nh {
            let (top, below, part_y) = place(y, nh, h);
            let [top, below] = [top, below].map(|y| &self.pixels[y * w..][..w]);
            out.extend((0..nw).map(|x| {
                let (left, right, part_x) = place(x, nw, w);
                let [top, below] = [top, below].map(|row| mix(row[right], row[left], part_x));
                mix(below, top, part_y)
            }));
        }
        out
    }

    /// Only a part of it.
    pub fn part(&self, x: usize, y: usize, w: usize, h: usize) -> Self {
        self.rebuilt(w, h, |px, py| (px + x, py + y))
    }

    /// As a PNG file.
    pub fn to_png(&self) -> Vec<u8> {
        let clear = self.pixels.iter().any(|p| p >> 24 != 255);
        let bytes = if clear { 4 } else { 3 };
        // Each row as the difference to the pixels at the left, which can be packed better.
        let mut raw = Vec::with_capacity((self.w * bytes + 1) * self.h);
        for row in self.pixels.chunks_exact(self.w) {
            raw.push(1);
            let mut last = [0u8; 4];
            for p in row {
                let [a, r, g, b] = p.to_be_bytes();
                let now = [r, g, b, a];
                raw.extend((0..bytes).map(|i| now[i].wrapping_sub(last[i])));
                last = now;
            }
        }
        let packed = miniz_oxide::deflate::compress_to_vec_zlib(&raw, 4);
        drop(raw);
        let mut out = Vec::from(*b"\x89PNG\r\n\x1a\n");
        let mut add = |name: &[u8; 4], data: &[u8]| {
            out.extend_from_slice(&(data.len() as u32).to_be_bytes());
            let from = out.len();
            out.extend_from_slice(name);
            out.extend_from_slice(data);
            let sum = new_os_hal::crc::crc32(&out[from..]);
            out.extend_from_slice(&sum.to_be_bytes());
        };
        let mut head = Vec::new();
        head.extend_from_slice(&(self.w as u32).to_be_bytes());
        head.extend_from_slice(&(self.h as u32).to_be_bytes());
        head.extend_from_slice(&[8, if clear { 6 } else { 2 }, 0, 0, 0]);
        add(b"IHDR", &head);
        add(b"IDAT", &packed);
        add(b"IEND", &[]);
        out
    }

    /// A quarter turn to the right.
    pub fn right(&self) -> Self {
        self.rebuilt(self.h, self.w, |x, y| (y, self.h - 1 - x))
    }

    fn turned(self, orientation: u16) -> Self {
        let (w, h) = (self.w, self.h);
        match orientation {
            2 => self.rebuilt(w, h, |x, y| (w - 1 - x, y)),
            3 => self.rebuilt(w, h, |x, y| (w - 1 - x, h - 1 - y)),
            4 => self.rebuilt(w, h, |x, y| (x, h - 1 - y)),
            5 => self.rebuilt(h, w, |x, y| (y, x)),
            6 => self.right(),
            7 => self.rebuilt(h, w, |x, y| (w - 1 - y, h - 1 - x)),
            8 => self.rebuilt(h, w, |x, y| (w - 1 - y, x)),
            _ => self,
        }
    }

    /// A smaller one: each new pixel is the average of what it covers.
    pub fn shrunk(&self, nw: usize, nh: usize) -> Self {
        let (w, h) = (self.w, self.h);
        let mut out = Vec::with_capacity(nw * nh);
        for y in 0..nh {
            let rows = y * h / nh..((y + 1) * h).div_ceil(nh);
            for x in 0..nw {
                let columns = x * w / nw..((x + 1) * w).div_ceil(nw);
                // Transparent pixels must not add their colour.
                let (mut sum, mut alpha, mut count) = ([0u64; 3], 0u64, 0u64);
                for row in rows.clone() {
                    for p in &self.pixels[row * w + columns.start..row * w + columns.end] {
                        let [a, r, g, b] = p.to_be_bytes().map(u64::from);
                        sum = [sum[0] + r * a, sum[1] + g * a, sum[2] + b * a];
                        alpha += a;
                        count += 1;
                    }
                }
                let [r, g, b] = sum.map(|s| (s / alpha.max(1)) as u8);
                out.push(u32::from_be_bytes([(alpha / count) as u8, r, g, b]));
            }
        }
        Self { pixels: out, w: nw, h: nh }
    }
}
