//! `webload`: downloads one page, style sheet or picture for the Browser and unpacks it.
//! Started by the Browser only; it has no access to files.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use vayra_user::http::{self, Extras, Url};
use vayra_user::load::{answer, Loaded, MAX_BYTES, MAX_PIXELS};
use vayra_user::*;
use zune_core::bytestream::ZCursor;
use zune_core::colorspace::ColorSpace;
use zune_core::options::DecoderOptions;

entry!(main);

/// While being unpacked: about 64 MiB of memory.
const MAX_UNPACKED: usize = 16_000_000;
/// Taken from one answer.
const MAX_COOKIES: usize = 60;

fn main(_: u64) -> u32 {
    let (Some(to), Some(address)) = (env::console(), env::args().get(1)) else { return 1 };
    let size = |i: usize| env::args().get(i).and_then(|a| a.parse().ok()).unwrap_or(0);
    let extras = env::take_state().and_then(|s| Extras::decode(&s)).unwrap_or_default();
    let result = load(address, (size(2), size(3)), &extras, to).unwrap_or_else(Loaded::Failed);
    answer(to, &result).is_err() as u32
}

fn load(address: &str, wanted: (usize, usize), extras: &Extras, to: Cap) -> Result<Loaded, String> {
    let url = Url::parse(address).ok_or("this is not a valid address")?;
    let mut download = http::ask(&url, None, true, extras)?;
    for line in download.head.cookies.iter().take(MAX_COOKIES) {
        let _ = answer(to, &Loaded::Cookie(line.clone()));
    }
    let status = download.head.status;
    if let Some(to) = download.moved() {
        // The Browser starts another program for that: this one cannot tell it from where a
        // page came, and does not see more than one server.
        return Ok(Loaded::Moved(to.into(), matches!(status, 307 | 308)));
    }
    let mut data = Vec::new();
    while let Some(part) = download.next()? {
        data.extend_from_slice(&part);
        if data.len() > MAX_BYTES * 2 {
            return Err("it is too large to show".into());
        }
    }
    // Many explain in a page of their own what went wrong.
    let explained = download.head.content_type.starts_with("text/html") && !data.is_empty();
    match status {
        200..=299 => {}
        _ if extras.raw => {}
        _ if explained => {}
        404 => return Err(format!("{}: there is no such page (404)", url.host)),
        _ => return Err(format!("{}: the server answered {status}", url.host)),
    }
    if download.head.gzip {
        data = unpack(&data).ok_or("it is damaged or too large to show")?;
    }
    let picture = match data.get(..4).filter(|_| !extras.raw) {
        Some(b"\x89PNG") => Some(png(&data)),
        Some([0xFF, 0xD8, 0xFF, _]) => Some(jpeg(&data)),
        _ => None,
    };
    if let Some(picture) = picture {
        let (pixels, w, h) = picture.ok_or("this picture is damaged or too large")?;
        let (pixels, size) = fit(pixels, (w, h), wanted);
        return Ok(Loaded::Picture(pixels, size, (w as i32, h as i32)));
    }
    if data.len() > MAX_BYTES {
        return Err("it is too large to show".into());
    }
    Ok(Loaded::Content(data, download.head.content_type.clone(), status, download.head.allowed.clone()))
}

/// The content of a `gzip` file.
fn unpack(data: &[u8]) -> Option<Vec<u8>> {
    let [0x1F, 0x8B, 8, flags, ..] = *data else { return None };
    let mut at = 10;
    if flags & 4 != 0 {
        at += 2 + u16::from_le_bytes([*data.get(at)?, *data.get(at + 1)?]) as usize;
    }
    // Name and comment end with a zero byte.
    for flag in [8, 16] {
        if flags & flag != 0 {
            at += data.get(at..)?.iter().position(|b| *b == 0)? + 1;
        }
    }
    at += (flags & 2) as usize;
    miniz_oxide::inflate::decompress_to_vec_with_limit(data.get(at..)?, MAX_BYTES).ok()
}

type Picture = (Vec<u32>, usize, usize);

fn options() -> DecoderOptions {
    DecoderOptions::default().set_max_width(16_000).set_max_height(16_000)
}

fn png(data: &[u8]) -> Option<Picture> {
    let options = options().png_set_strip_to_8bit(true).png_set_add_alpha_channel(true);
    let mut decoder = zune_png::PngDecoder::new_with_options(ZCursor::new(data), options);
    decoder.decode_headers().ok()?;
    let (w, h) = decoder.dimensions()?;
    if w * h > MAX_UNPACKED {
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
    (pixels.len() == w * h).then_some((pixels, w, h))
}

fn jpeg(data: &[u8]) -> Option<Picture> {
    let options = options().jpeg_set_out_colorspace(ColorSpace::RGB);
    let mut decoder = zune_jpeg::JpegDecoder::new_with_options(ZCursor::new(data), options);
    decoder.decode_headers().ok()?;
    let (w, h) = decoder.dimensions()?;
    if w * h > MAX_UNPACKED {
        return None;
    }
    let bytes = decoder.decode().ok()?;
    let pixels: Vec<u32> = bytes.chunks_exact(3).map(|p| u32::from_be_bytes([255, p[0], p[1], p[2]])).collect();
    (pixels.len() == w * h).then_some((pixels, w, h))
}

/// Makes a picture smaller, never larger: each new pixel is the average of what it covers.
fn fit(pixels: Vec<u32>, (w, h): (usize, usize), wanted: (usize, usize)) -> (Vec<u32>, (i32, i32)) {
    // Of the two sizes wanted, the one that needs more pixels; 0 is no wish.
    let scale = |want: usize, have: usize| if want == 0 { 0 } else { (want << 16).div_ceil(have) };
    let mut by = match scale(wanted.0, w).max(scale(wanted.1, h)) {
        0 => 1 << 16,
        n => n.min(1 << 16),
    };
    let size = |by: usize| (((w * by) >> 16).max(1), ((h * by) >> 16).max(1));
    while size(by).0 * size(by).1 > MAX_PIXELS {
        by = by * 15 / 16;
    }
    let (nw, nh) = size(by);
    if (nw, nh) == (w, h) {
        return (pixels, (w as i32, h as i32));
    }
    let mut out = Vec::with_capacity(nw * nh);
    for y in 0..nh {
        let rows = y * h / nh..((y + 1) * h).div_ceil(nh);
        for x in 0..nw {
            let columns = x * w / nw..((x + 1) * w).div_ceil(nw);
            // Transparent pixels must not add their colour.
            let (mut sum, mut alpha, mut count) = ([0u64; 3], 0u64, 0u64);
            for row in rows.clone() {
                for p in &pixels[row * w + columns.start..row * w + columns.end] {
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
    (out, (nw as i32, nh as i32))
}
