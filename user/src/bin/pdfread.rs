//! `pdfread`: reads, draws, inspects and fills a PDF for the viewer (see `vayra_user::pdf`).
//! It has no access to files, windows, sound, link or the network.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;

use vayra_pdf::{Document, Entry, Kind, Look, NoFill, Target, Trouble};
use vayra_user::pdf::{
    blob, chunk_size, code, fill_code, order, report, MAX_FILL_BYTES, MAX_LOOK_BYTES, MAX_LOOK_FIELDS, MAX_PAGES, MAX_URI_BYTES,
};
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

fn no_fill_code(err: NoFill) -> u8 {
    match err {
        NoFill::Locked => fill_code::LOCKED,
        NoFill::Signed => fill_code::SIGNED,
        NoFill::Damaged => fill_code::DAMAGED,
        NoFill::ReadOnly => fill_code::READ_ONLY,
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

fn sanitize_uri(url: &str) -> Option<String> {
    let mut out = String::with_capacity(url.len());
    for b in url.bytes() {
        if b == b' ' {
            out.push_str("%20");
        } else if (0x21..=0x7E).contains(&b) {
            out.push(b as char);
        } else {
            return None;
        }
    }
    (out.len() <= MAX_URI_BYTES).then_some(out)
}

fn encode_look(look: &Look) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let push_place = |out: &mut Vec<u8>, p: vayra_pdf::Place| {
        out.extend_from_slice(&p.x0.to_le_bytes());
        out.extend_from_slice(&p.y0.to_le_bytes());
        out.extend_from_slice(&p.x1.to_le_bytes());
        out.extend_from_slice(&p.y1.to_le_bytes());
    };
    let push_str = |out: &mut Vec<u8>, s: &str| {
        out.extend_from_slice(&(s.len() as u32).to_le_bytes());
        out.extend_from_slice(s.as_bytes());
    };

    let n = look.text.len().min(look.places.len());
    out.extend_from_slice(&(n as u32).to_le_bytes());
    for i in 0..n {
        out.extend_from_slice(&(look.text[i] as u32).to_le_bytes());
        push_place(&mut out, look.places[i]);
    }
    if out.len() > MAX_LOOK_BYTES {
        return None;
    }

    let mut safe_links: Vec<(vayra_pdf::Place, Target)> = Vec::with_capacity(look.links.len());
    for link in &look.links {
        match &link.to {
            Target::Page { page, y } => safe_links.push((link.place, Target::Page { page: *page, y: *y })),
            Target::Web(url) => {
                if let Some(clean) = sanitize_uri(url) {
                    safe_links.push((link.place, Target::Web(clean)));
                }
            }
        }
    }
    out.extend_from_slice(&(safe_links.len() as u32).to_le_bytes());
    for (place, to) in &safe_links {
        push_place(&mut out, *place);
        match to {
            Target::Page { page, y } => {
                out.push(0);
                out.extend_from_slice(&(*page as u32).to_le_bytes());
                out.push(y.is_some() as u8);
                out.extend_from_slice(&y.unwrap_or(0.0).to_le_bytes());
            }
            Target::Web(url) => {
                out.push(1);
                push_str(&mut out, url);
            }
        }
    }

    out.extend_from_slice(&(look.fields.len() as u32).to_le_bytes());
    for field in &look.fields {
        out.extend_from_slice(&field.id.to_le_bytes());
        push_place(&mut out, field.place);
        out.push(field.read_only as u8);
        let name = if field.name.len() > 1024 { &field.name[..floor_char(&field.name, 1024)] } else { &field.name };
        push_str(&mut out, name);
        match &field.kind {
            Kind::Text { value, lines, secret, most } => {
                out.push(0);
                out.push(*lines as u8);
                out.push(*secret as u8);
                out.push(most.is_some() as u8);
                out.extend_from_slice(&(most.unwrap_or(0) as u32).to_le_bytes());
                let val = if value.len() > 64_000 { &value[..floor_char(value, 64_000)] } else { value };
                push_str(&mut out, val);
            }
            Kind::Check { on } => {
                out.push(1);
                out.push(*on as u8);
            }
            Kind::Radio { on } => {
                out.push(2);
                out.push(*on as u8);
            }
            Kind::Choice { options, chosen, value, free } => {
                out.push(3);
                out.push(*free as u8);
                out.push(chosen.is_some() as u8);
                out.extend_from_slice(&(chosen.unwrap_or(0) as u32).to_le_bytes());
                let val = if value.len() > 64_000 { &value[..floor_char(value, 64_000)] } else { value };
                push_str(&mut out, val);
                out.extend_from_slice(&(options.len() as u32).to_le_bytes());
                for opt in options {
                    let s = if opt.len() > 4096 { &opt[..floor_char(opt, 4096)] } else { opt };
                    push_str(&mut out, s);
                }
            }
        }
        if out.len() > MAX_LOOK_BYTES {
            return None;
        }
    }
    Some(out)
}

fn floor_char(s: &str, mut end: usize) -> usize {
    end = end.min(s.len());
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    end
}

fn decode_fill_entries(data: &[u8]) -> Option<Vec<(u32, Entry)>> {
    let mut pos = 0usize;
    let take = |pos: &mut usize, n: usize| -> Option<&[u8]> {
        let end = pos.checked_add(n)?;
        let s = data.get(*pos..end)?;
        *pos = end;
        Some(s)
    };
    let count = u32::from_le_bytes(take(&mut pos, 4)?.try_into().ok()?) as usize;
    if count > MAX_LOOK_FIELDS {
        return None;
    }
    let mut out = Vec::with_capacity(count.min(32));
    for _ in 0..count {
        let id = u32::from_le_bytes(take(&mut pos, 4)?.try_into().ok()?);
        let kind = take(&mut pos, 1)?[0];
        let entry = match kind {
            0 => {
                let len = u32::from_le_bytes(take(&mut pos, 4)?.try_into().ok()?) as usize;
                if len > 64_000 {
                    return None;
                }
                let s = core::str::from_utf8(take(&mut pos, len)?).ok()?;
                Entry::Text(String::from(s))
            }
            1 => Entry::On(take(&mut pos, 1)?[0] != 0),
            2 => Entry::Choose(u32::from_le_bytes(take(&mut pos, 4)?.try_into().ok()?) as usize),
            _ => return None,
        };
        out.push((id, entry));
    }
    (pos == data.len()).then_some(out)
}

fn send_blob(to: Cap, from: Cap, buf: &mut [u8], id: u32, kind: u8, page: u32, data: &[u8]) -> bool {
    let mut head = Vec::with_capacity(13);
    head.extend_from_slice(&id.to_le_bytes());
    head.push(kind);
    head.extend_from_slice(&page.to_le_bytes());
    head.extend_from_slice(&(data.len() as u32).to_le_bytes());
    if send_bytes(to, report::BLOB_HEAD, &head, true).is_err() {
        return false;
    }
    let step = chunk_size().max(4096);
    let mut off = 0usize;
    while off < data.len() {
        let Some((next_what, next_body)) = recv(from, buf) else { return false };
        if next_what != order::NEXT || next_body != id.to_le_bytes() {
            return false;
        }
        let end = (off + step).min(data.len());
        let mut part = Vec::with_capacity(8 + (end - off));
        part.extend_from_slice(&id.to_le_bytes());
        part.extend_from_slice(&(off as u32).to_le_bytes());
        part.extend_from_slice(&data[off..end]);
        if send_bytes(to, report::BLOB_PART, &part, true).is_err() {
            return false;
        }
        off = end;
    }
    true
}

fn main(_: u64) -> u32 {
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
    let lock_code = match doc.form_lock() {
        None => 0u8,
        Some(NoFill::Locked) => fill_code::LOCKED,
        Some(NoFill::Signed) => fill_code::SIGNED,
        Some(NoFill::Damaged) | Some(NoFill::ReadOnly) => fill_code::DAMAGED,
    };
    let mut sizes = Vec::with_capacity(5 + count * 8);
    sizes.extend_from_slice(&(count as u32).to_le_bytes());
    sizes.push(lock_code);
    for i in 0..count {
        let (w, h) = doc.size(i).unwrap_or((612.0, 792.0));
        sizes.extend_from_slice(&w.to_le_bytes());
        sizes.extend_from_slice(&h.to_le_bytes());
    }
    if send_bytes(to, report::OPENED, &sizes, true).is_err() {
        return 1;
    }

    while let Some((what, body)) = recv(from, &mut buf) {
        match what {
            order::DRAW => {
                if body.len() != 21 {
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
            order::LOOK => {
                if body.len() != 8 {
                    return 1;
                }
                let id = u32::from_le_bytes(body[0..4].try_into().unwrap());
                let page = u32::from_le_bytes(body[4..8].try_into().unwrap()) as usize;
                let encoded = doc.look(page).ok().and_then(|l| encode_look(&l));
                match encoded {
                    Some(bytes) => {
                        if !send_blob(to, from, &mut buf, id, blob::LOOK, page as u32, &bytes) {
                            return 1;
                        }
                    }
                    None => {
                        let mut err = Vec::with_capacity(8);
                        err.extend_from_slice(&id.to_le_bytes());
                        err.extend_from_slice(&(page as u32).to_le_bytes());
                        if send_bytes(to, report::LOOK_FAILED, &err, true).is_err() {
                            return 1;
                        }
                    }
                }
            }
            order::FILL => {
                if body.len() < 4 {
                    return 1;
                }
                let id = u32::from_le_bytes(body[0..4].try_into().unwrap());
                let Some(entries) = decode_fill_entries(&body[4..]) else {
                    let mut err = Vec::with_capacity(5);
                    err.extend_from_slice(&id.to_le_bytes());
                    err.push(fill_code::DAMAGED);
                    if send_bytes(to, report::FILL_FAILED, &err, true).is_err() {
                        return 1;
                    }
                    continue;
                };
                match doc.fill(&entries) {
                    Ok(tail) if tail.len() <= MAX_FILL_BYTES => {
                        if !send_blob(to, from, &mut buf, id, blob::FILL, 0, &tail) {
                            return 1;
                        }
                    }
                    Ok(_) => {
                        let mut err = Vec::with_capacity(5);
                        err.extend_from_slice(&id.to_le_bytes());
                        err.push(fill_code::TOO_LARGE);
                        if send_bytes(to, report::FILL_FAILED, &err, true).is_err() {
                            return 1;
                        }
                    }
                    Err(e) => {
                        let mut err = Vec::with_capacity(5);
                        err.extend_from_slice(&id.to_le_bytes());
                        err.push(no_fill_code(e));
                        if send_bytes(to, report::FILL_FAILED, &err, true).is_err() {
                            return 1;
                        }
                    }
                }
            }
            _ => return 1,
        }
    }
    0
}
