//! `webload`: downloads one page, style sheet or picture for the Browser and unpacks it.
//! Started by the Browser only; it has no access to files.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use new_os_hal::saved;
use vayra_user::http::{self, Download, Extras, Save, Url};
use vayra_user::load::{self, answer, Loaded, FILE_PART, MAX_BYTES, MAX_PIXELS};
use vayra_user::pictures::Picture;
use vayra_user::*;

entry!(main);

/// While being unpacked: about 64 MiB of memory.
const MAX_UNPACKED: usize = 16_000_000;
/// Taken from one answer.
const MAX_COOKIES: usize = 60;

fn main(_: u64) -> u32 {
    let (Some(to), Some(address)) = (env::console(), env::args().get(1)) else { return 1 };
    let size = |i: usize| env::args().get(i).and_then(|a| a.parse().ok()).unwrap_or(0);
    let state = env::take_state();
    let result = if address == load::DATA {
        let data = state.and_then(|s| String::from_utf8(s).ok());
        data.as_deref().map_or_else(|| Err("this is not a valid picture".into()), |a| load_data(a, (size(2), size(3))))
    } else {
        let extras = state.and_then(|s| Extras::decode(&s)).unwrap_or_default();
        load(address, (size(2), size(3)), &extras, to)
    }
    .unwrap_or_else(Loaded::Failed);
    answer(to, &result).is_err() as u32
}

/// Decodes a `data:` picture without touching the network.
fn load_data(address: &str, wanted: (usize, usize)) -> Result<Loaded, String> {
    let (_, data) = vayra_web::data_url(address).ok_or("this is not a valid picture")?;
    let (picture, own) = pictures::decode_for(&data, wanted, MAX_UNPACKED).ok_or("this is not a picture")?.ok_or("this picture is damaged or too large")?;
    let whole = (own.0 as i32, own.1 as i32);
    let (pixels, size) = fit(picture, wanted);
    Ok(Loaded::Picture(pixels, size, whole))
}

fn load(address: &str, wanted: (usize, usize), extras: &Extras, to: Cap) -> Result<Loaded, String> {
    if vayra_web::is_data(address) {
        return Err("this is not a valid address".into());
    }
    let url = Url::parse(address).ok_or("this is not a valid address")?;
    // A file is saved as it comes, so it must not come compressed.
    let compressed = extras.save != Save::Always;
    let mut download = http::ask_with(&url, None, compressed, extras, &mut |file, from| load::want_part(to, file, from))?;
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
    // Errors are explained with a page.
    let may_save = extras.save != Save::Never && (200..=299).contains(&status);
    let (attached, name) = saved::disposition(&download.head.disposition);
    if may_save && (extras.save == Save::Always || attached) {
        return save(download, name, data, to);
    }
    while let Some(part) = download.next()? {
        data.extend_from_slice(&part);
        // Once there is enough to know what it is.
        if may_save && !download.head.gzip && data.len() >= 512 && is_for_saving(&data, &download.head.content_type) {
            return save(download, name, data, to);
        }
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
    if let Some(picture) = Some(&data).filter(|_| !extras.raw).and_then(|d| pictures::decode_for(d, wanted, MAX_UNPACKED)) {
        let (picture, own) = picture.ok_or("this picture is damaged or too large")?;
        let whole = (own.0 as i32, own.1 as i32);
        let (pixels, size) = fit(picture, wanted);
        return Ok(Loaded::Picture(pixels, size, whole));
    }
    if may_save && is_for_saving(&data, &download.head.content_type) {
        return save_all(data, name, &download.head.content_type, to);
    }
    if data.len() > MAX_BYTES {
        return Err("it is too large to show".into());
    }
    Ok(Loaded::Content(data, download.head.content_type.clone(), status, download.head.says.clone()))
}

/// Whether this can neither be shown as text nor as a picture.
fn is_for_saving(data: &[u8], kind: &str) -> bool {
    let start = &data[..data.len().min(1000)];
    !kind.starts_with("text/html") && (start.contains(&0) || start.starts_with(b"%PDF-")) && !pictures::is_known(data)
}

/// Hands over a file while it arrives. `data` is what was received of it so far.
fn save(mut download: Download, name: Option<String>, mut data: Vec<u8>, to: Cap) -> Result<Loaded, String> {
    if download.head.gzip {
        while let Some(part) = download.next()? {
            data.extend_from_slice(&part);
            if data.len() > MAX_BYTES * 2 {
                return Err("it is too large to unpack".into());
            }
        }
        let data = unpack(&data).ok_or("it is damaged or too large to unpack")?;
        return save_all(data, name, &download.head.content_type, to);
    }
    let gone = |_| String::from("the Browser does not answer");
    answer(to, &Loaded::File(name.unwrap_or_default(), download.head.content_type.clone(), download.length)).map_err(gone)?;
    loop {
        while data.len() >= FILE_PART {
            let rest = data.split_off(FILE_PART);
            answer(to, &Loaded::Part(core::mem::replace(&mut data, rest))).map_err(gone)?;
        }
        match download.next()? {
            Some(part) => data.extend_from_slice(&part),
            None => break,
        }
    }
    answer(to, &Loaded::Part(data)).map_err(gone)?;
    Ok(Loaded::End)
}

/// Hands over a file that is there already.
fn save_all(data: Vec<u8>, name: Option<String>, kind: &str, to: Cap) -> Result<Loaded, String> {
    let gone = |_| String::from("the Browser does not answer");
    answer(to, &Loaded::File(name.unwrap_or_default(), kind.into(), Some(data.len() as u64))).map_err(gone)?;
    for part in data.chunks(FILE_PART) {
        answer(to, &Loaded::Part(part.to_vec())).map_err(gone)?;
    }
    Ok(Loaded::End)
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

/// Makes a picture smaller, never larger.
fn fit(Picture { pixels, w, h }: Picture, wanted: (usize, usize)) -> (Vec<u32>, (i32, i32)) {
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
    let small = Picture { pixels, w, h }.shrunk(nw, nh);
    (small.pixels, (nw as i32, nh as i32))
}
