//! How the Browser gets pages and pictures: a program of its own (`webload`) downloads and
//! unpacks each, so that what strangers send is first looked at where there is nothing to
//! take, and its memory is free again afterwards.

use alloc::string::String;
use alloc::vec::Vec;

use crate::env::Command;
use crate::http::Extras;
use crate::{read_shared, share, Cap, Rights, SysError};

/// Pixels in a picture, and bytes of a page: what fits into shared memory.
pub const MAX_PIXELS: usize = new_os_abi::syscall::MAX_MAP as usize / 4;
pub const MAX_BYTES: usize = new_os_abi::syscall::MAX_MAP as usize;

const FAILED: u8 = 200;
const CONTENT: u8 = 201;
const PICTURE: u8 = 202;
const MOVED: u8 = 203;
const COOKIE: u8 = 204;

pub enum Loaded {
    /// Bytes, content type, the status, which may be an error with an explanation, and
    /// which other sites may read it (see `Head::allowed`).
    Content(Vec<u8>, String, u16, String),
    /// The server says that it is there now (see [`crate::http::follow`]), and
    /// whether a form is to be sent there again.
    Moved(String, bool),
    /// A `Set-Cookie` line. The real answer follows.
    Cookie(String),
    /// Pixels (`0xAARRGGBB`), their width and height, and the size that the picture had.
    Picture(Vec<u32>, (i32, i32), (i32, i32)),
    Failed(String),
}

/// Starts loading. The answer comes on `reports`, from the pid that is returned. Pictures
/// get smaller to fit `size`; each 0 for any.
/// `extras`: cookies and a form to send.
pub fn start(address: &str, size: (i32, i32), extras: &Extras, reports: Cap) -> Result<u64, SysError> {
    use alloc::string::ToString;
    let args = [address.into(), size.0.to_string(), size.1.to_string()];
    let console = reports.restrict(Rights::WRITE)?;
    let extras = extras.encode();
    // Not as arguments, which are limited.
    let state = share(&extras)?;
    let command = Command { console: Some(console), state: Some((state, extras.len() as u32)), files: None, link: None, sound: None, windows: None, ..Command::new("webload", &args) };
    let pid = command.start();
    console.close()?;
    state.close()?;
    pid
}

/// Sends the answer, from the loading program.
pub fn answer(to: Cap, what: &Loaded) -> Result<(), SysError> {
    let send = |head: &[u8], data: &[u8]| {
        let memory = share(data)?;
        to.send_with(head, memory)
    };
    let cut = |text: &str, most: usize| -> Vec<u8> { text.bytes().take(most).collect() };
    match what {
        Loaded::Failed(why) => to.send(&[&[FAILED], &cut(why, 500)[..]].concat()),
        Loaded::Moved(address, again) => to.send(&[&[MOVED, *again as u8], &cut(address, 4000)[..]].concat()),
        Loaded::Cookie(line) if line.len() < 5000 => to.send(&[&[COOKIE], line.as_bytes()].concat()),
        Loaded::Cookie(_) => Ok(()),
        Loaded::Content(data, kind, status, allowed) => {
            let len = (data.len() as u32).to_le_bytes();
            let words = [cut(kind, 200), cut(allowed, 300)].join(&0);
            send(&[&[CONTENT], &len[..], &status.to_le_bytes(), &words].concat(), data)
        }
        Loaded::Picture(pixels, size, natural) => {
            let mut head = Vec::from([PICTURE]);
            [size.0, size.1, natural.0, natural.1].iter().for_each(|n| head.extend_from_slice(&n.to_le_bytes()));
            let bytes = unsafe { core::slice::from_raw_parts(pixels.as_ptr() as *const u8, pixels.len() * 4) };
            send(&head, bytes)
        }
    }
}

/// Understands an answer. The program that sent it may have been taken over by what it
/// loaded, so nothing in it is trusted.
pub fn read(message: &[u8], cap: Option<Cap>) -> Option<Loaded> {
    let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
    let number = |i: usize| message.get(1 + i * 4..5 + i * 4).map(|b| u32::from_le_bytes(b.try_into().unwrap()));
    match *message.first()? {
        MOVED => Some(Loaded::Moved(text(message.get(2..)?), message[1] != 0)),
        COOKIE => Some(Loaded::Cookie(text(&message[1..]))),
        FAILED => Some(Loaded::Failed(text(&message[1..]))),
        CONTENT => {
            let data = read_shared(cap?, number(0)? as usize)?;
            let status = u16::from_le_bytes(message.get(5..7)?.try_into().unwrap());
            let words = text(&message[7..]);
            let (kind, allowed) = words.split_once('\0').unwrap_or((&words, ""));
            Some(Loaded::Content(data, kind.into(), status, allowed.into()))
        }
        PICTURE => {
            let [w, h, nw, nh] = [number(0)?, number(1)?, number(2)?, number(3)?];
            let fine = |n: u32| (1..=100_000).contains(&n);
            let count = (w as usize).checked_mul(h as usize).filter(|c| *c <= MAX_PIXELS)?;
            if ![w, h, nw, nh].into_iter().all(fine) {
                return None;
            }
            let data = read_shared(cap?, count * 4)?;
            let pixels = data.chunks_exact(4).map(|p| u32::from_le_bytes(p.try_into().unwrap())).collect();
            Some(Loaded::Picture(pixels, (w as i32, h as i32), (nw as i32, nh as i32)))
        }
        _ => None,
    }
}
