//! `pdfread`: reads and draws a PDF for the viewer (see `vayra_user::pdf`). It has no access to
//! files, windows, sound, link or the network.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;

use vayra_pdf::{Document, Trouble};
use vayra_user::pdf::{chunk_size, code, order, report, MAX_PAGES};
use vayra_user::scripts::{read_bytes, send_bytes};
use vayra_user::*;

entry!(main);

fn trouble_code(t: Trouble) -> u8 {
    match t {
        Trouble::Damaged => code::DAMAGED,
        Trouble::NeedsPassword => code::NEEDS_PASSWORD,
        Trouble::WrongPassword => code::WRONG_PASSWORD,
        Trouble::TooLarge => code::TOO_LARGE,
    }
}

fn recv(from: Cap, buf: &mut [u8]) -> Option<(u8, Vec<u8>)> {
    let received = from.receive(buf).ok()?;
    let parsed = read_bytes(&buf[..received.len], received.cap);
    if let Some(cap) = received.cap {
        let _ = cap.close();
    }
    parsed
}

fn rotate_pixels(pixels: Vec<u32>, w: usize, h: usize, turns: u8) -> Option<(usize, usize, Vec<u32>)> {
    if turns & 3 == 0 {
        return Some((w, h, pixels));
    }
    let total = w.checked_mul(h)?;
    let mut out = Vec::new();
    out.try_reserve_exact(total).ok()?;
    out.resize(total, 0);
    match turns & 3 {
        1 => {
            for y in 0..h {
                for x in 0..w {
                    out[x * h + (h - 1 - y)] = pixels[y * w + x];
                }
            }
            Some((h, w, out))
        }
        2 => {
            for y in 0..h {
                for x in 0..w {
                    out[(h - 1 - y) * w + (w - 1 - x)] = pixels[y * w + x];
                }
            }
            Some((w, h, out))
        }
        _ => {
            for y in 0..h {
                for x in 0..w {
                    out[(w - 1 - x) * h + y] = pixels[y * w + x];
                }
            }
            Some((h, w, out))
        }
    }
}

fn receive_document(to: Cap, from: Cap, buf: &mut [u8]) -> Option<(Vec<u8>, String)> {
    let (what, open) = recv(from, buf)?;
    if what != order::OPEN || open.len() < 8 {
        return None;
    }
    let total = u64::from_le_bytes(open[..8].try_into().ok()?) as usize;
    let password = String::from_utf8(open[8..].to_vec()).ok()?;
    if total == 0 || total as u64 > free_memory() / 2 {
        let _ = send_bytes(to, report::FAILED, &[code::TOO_LARGE], true);
        return None;
    }
    let mut data = Vec::new();
    if data.try_reserve_exact(total).is_err() {
        let _ = send_bytes(to, report::FAILED, &[code::TOO_LARGE], true);
        return None;
    }
    while data.len() < total {
        let want = data.len() as u64;
        if send_bytes(to, report::NEED, &want.to_le_bytes(), true).is_err() {
            return None;
        }
        let (what, part) = recv(from, buf)?;
        if what != order::DATA || part.len() < 8 {
            return None;
        }
        let off = u64::from_le_bytes(part[..8].try_into().ok()?) as usize;
        let bytes = &part[8..];
        if off != data.len() || bytes.is_empty() || data.len().saturating_add(bytes.len()) > total {
            return None;
        }
        data.extend_from_slice(bytes);
    }
    Some((data, password))
}

fn main(_: u64) -> u32 {
    // What a PDF asks for may be any number, and it is not checked everywhere.
    limit_heap((free_memory() / 4 * 3) as usize);
    let (Some(to), Some(from)) = (env::console(), env::inbox()) else { return 1 };
    let mut buf = [0u8; MAX_MESSAGE];
    let Some((data, password)) = receive_document(to, from, &mut buf) else { return 1 };
    let doc = match Document::open(data, &password) {
        Ok(doc) => doc,
        Err(t) => {
            let _ = send_bytes(to, report::FAILED, &[trouble_code(t)], true);
            return 0;
        }
    };
    let count = doc.len();
    if count == 0 || count > MAX_PAGES {
        let _ = send_bytes(to, report::FAILED, &[code::DAMAGED], true);
        return 0;
    }
    let mut sizes = Vec::with_capacity(4 + count * 8);
    sizes.extend_from_slice(&(count as u32).to_le_bytes());
    for i in 0..count {
        let (w, h) = doc.size(i).unwrap_or((612.0, 792.0));
        sizes.extend_from_slice(&w.to_le_bytes());
        sizes.extend_from_slice(&h.to_le_bytes());
    }
    if send_bytes(to, report::OPENED, &sizes, true).is_err() {
        return 1;
    }

    while let Some((what, body)) = recv(from, &mut buf) {
        if what != order::DRAW || body.len() != 21 {
            return 1;
        }
        let id = u32::from_le_bytes(body[0..4].try_into().unwrap());
        let page = u32::from_le_bytes(body[4..8].try_into().unwrap()) as usize;
        let scale = f32::from_le_bytes(body[8..12].try_into().unwrap());
        let turns = body[12] & 3;
        let most_pixels = u64::from_le_bytes(body[13..21].try_into().unwrap()) as usize;

        let drawn = match doc.draw(page, scale, most_pixels) {
            Ok(p) => p,
            Err(t) => {
                let mut err = Vec::with_capacity(9);
                err.extend_from_slice(&id.to_le_bytes());
                err.extend_from_slice(&(page as u32).to_le_bytes());
                err.push(trouble_code(t));
                if send_bytes(to, report::DRAW_FAILED, &err, true).is_err() {
                    return 1;
                }
                continue;
            }
        };

        let Some((w, h, pixels)) = rotate_pixels(drawn.pixels, drawn.w, drawn.h, turns) else {
            let mut err = Vec::with_capacity(9);
            err.extend_from_slice(&id.to_le_bytes());
            err.extend_from_slice(&(page as u32).to_le_bytes());
            err.push(code::TOO_LARGE);
            if send_bytes(to, report::DRAW_FAILED, &err, true).is_err() {
                return 1;
            }
            continue;
        };
        let mut head = Vec::with_capacity(16);
        head.extend_from_slice(&id.to_le_bytes());
        head.extend_from_slice(&(page as u32).to_le_bytes());
        head.extend_from_slice(&(w as u32).to_le_bytes());
        head.extend_from_slice(&(h as u32).to_le_bytes());
        if send_bytes(to, report::PIXELS_HEAD, &head, true).is_err() {
            return 1;
        }

        let per_chunk = (chunk_size() / 4).max(1024);
        let mut offset_px = 0usize;
        while offset_px < pixels.len() {
            let Some((next_what, next_body)) = recv(from, &mut buf) else { return 1 };
            if next_what != order::NEXT || next_body != id.to_le_bytes() {
                return 1;
            }
            let end_px = (offset_px + per_chunk).min(pixels.len());
            let mut part = Vec::with_capacity(8 + (end_px - offset_px) * 4);
            part.extend_from_slice(&id.to_le_bytes());
            part.extend_from_slice(&((offset_px * 4) as u32).to_le_bytes());
            for &px in &pixels[offset_px..end_px] {
                part.extend_from_slice(&px.to_le_bytes());
            }
            if send_bytes(to, report::PIXELS_PART, &part, true).is_err() {
                return 1;
            }
            offset_px = end_px;
        }
    }
    0
}
