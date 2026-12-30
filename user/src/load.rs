//! How the Browser gets pages and pictures: a program of its own (`webload`) downloads and
//! unpacks each, so that what strangers send is first looked at where there is nothing to
//! take, and its memory is free again afterwards.

use alloc::string::String;
use alloc::vec::Vec;

use crate::env::Command;
use crate::http::{Extras, Says};
use crate::{read_shared, share, Cap, Rights, SysError};

/// Pixels in a picture, and bytes of a page or script. Large sites have scripts of 10 MB. With
/// what the server says about it, it must fit into shared memory.
pub const MAX_PIXELS: usize = new_os_abi::syscall::MAX_MAP as usize / 4;
pub const MAX_BYTES: usize = new_os_abi::syscall::MAX_SHARED as usize - (1 << 20);

const FAILED: u8 = 200;
const CONTENT: u8 = 201;
const PICTURE: u8 = 202;
const MOVED: u8 = 203;
const COOKIE: u8 = 204;
const FILE: u8 = 205;
const PART: u8 = 206;
const END: u8 = 207;
const WANT: u8 = 208;

/// Files are handed over in parts of this size.
pub const FILE_PART: usize = 256 * 1024;

pub enum Loaded {
    /// Bytes, content type, the status, which may be an error with an explanation, and
    /// what the server says about its use.
    Content(Vec<u8>, String, u16, Says),
    /// The server says that it is there now (see [`crate::http::follow`]), and
    /// whether a form is to be sent there again.
    Moved(String, bool),
    /// A `Set-Cookie` line. The real answer follows.
    Cookie(String),
    /// Pixels (`0xAARRGGBB`), their width and height, and the size that the picture had.
    Picture(Vec<u32>, (i32, i32), (i32, i32)),
    Failed(String),
    /// It is to be saved: the name that the server gives it, or none, its content type and
    /// its length, if that is known. Its parts follow, then the end or `Failed`.
    File(String, String, Option<u64>),
    Part(Vec<u8>),
    End,
    /// Wants a part of a file that is to be sent: its number, and from where on.
    /// See [`give_part`].
    Want(usize, u64),
}

/// Argument passed to `webload` when a picture's `data:` address is in shared state.
pub const DATA: &str = "data:";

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

/// Starts decoding a `data:` picture in `webload`. The address goes in shared state because
/// command-line arguments are limited.
pub fn start_data(address: &str, size: (i32, i32), reports: Cap) -> Result<u64, SysError> {
    use alloc::string::ToString;
    if address.len() > vayra_web::MAX_DATA {
        return Err(SysError::Invalid);
    }
    let args = [DATA.into(), size.0.to_string(), size.1.to_string()];
    let console = reports.restrict(Rights::WRITE)?;
    let state = share(address.as_bytes())?;
    let command = Command { console: Some(console), state: Some((state, address.len() as u32)), files: None, link: None, sound: None, windows: None, ..Command::new("webload", &args) };
    let pid = command.start();
    console.close()?;
    state.close()?;
    pid
}

/// Sends the answer, from the loading program.
pub fn answer(to: Cap, what: &Loaded) -> Result<(), SysError> {
    let send = |head: &[u8], data: &[u8]| {
        let memory = share(data)?;
        let sent = to.send_with(head, memory);
        memory.close()?;
        sent
    };
    let cut = |text: &str, most: usize| -> Vec<u8> { text.bytes().take(most).collect() };
    match what {
        Loaded::Failed(why) => to.send(&[&[FAILED], &cut(why, 500)[..]].concat()),
        Loaded::Moved(address, again) => to.send(&[&[MOVED, *again as u8], &cut(address, 4000)[..]].concat()),
        Loaded::File(name, kind, length) => {
            let words = [cut(name, 1000), cut(kind, 200)].join(&0);
            to.send(&[&[FILE], &length.unwrap_or(u64::MAX).to_le_bytes()[..], &words].concat())
        }
        Loaded::Part(data) => send(&[&[PART], &(data.len() as u32).to_le_bytes()[..]].concat(), data),
        Loaded::End => to.send(&[END]),
        Loaded::Want(..) => Ok(()), // See `want_part`.
        Loaded::Cookie(line) if line.len() < 5000 => to.send(&[&[COOKIE], line.as_bytes()].concat()),
        Loaded::Cookie(_) => Ok(()),
        Loaded::Content(data, kind, status, says) => {
            let says = says.encode();
            let lengths = [says.len() as u32, data.len() as u32].map(u32::to_le_bytes).concat();
            send(&[&[CONTENT], &lengths[..], &status.to_le_bytes(), &cut(kind, 200)].concat(), &[says, data.to_vec()].concat())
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
        FILE => {
            let length = u64::from_le_bytes(message.get(1..9)?.try_into().unwrap());
            let words = text(&message[9..]);
            let (name, kind) = words.split_once('\0').unwrap_or((&words, ""));
            Some(Loaded::File(name.into(), kind.into(), (length != u64::MAX).then_some(length)))
        }
        PART => {
            let len = number(0)? as usize;
            (len <= FILE_PART).then(|| read_shared(cap?, len).map(Loaded::Part))?
        }
        END => Some(Loaded::End),
        WANT => Some(Loaded::Want(number(0)? as usize, u64::from_le_bytes(message.get(5..13)?.try_into().unwrap()))),
        CONTENT => {
            let (says, data) = (number(0)? as usize, number(1)? as usize);
            let status = u16::from_le_bytes(message.get(9..11)?.try_into().unwrap());
            let mut all = read_shared(cap?, says.checked_add(data)?)?;
            let data = all.split_off(says);
            Some(Loaded::Content(data, text(&message[11..]), status, Says::decode(&all)))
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

/// Asks the Browser for a part of a file that is to be sent.
pub fn want_part(browser: Cap, file: usize, from: u64) -> Option<Vec<u8>> {
    let request = [&[WANT], &(file as u32).to_le_bytes()[..], &from.to_le_bytes()].concat();
    let mut answer = [0; 4];
    let r = crate::env::request_cap(browser, &request, &mut answer).ok()?;
    let memory = r.cap?;
    let data = read_shared(memory, u32::from_le_bytes(answer) as usize);
    let _ = memory.close();
    data
}

/// Answers that. The one who asked goes on without it if there is nothing in it.
pub fn give_part(to: Cap, data: &[u8]) {
    if let Ok(memory) = share(data) {
        let _ = to.try_send_with(&(data.len() as u32).to_le_bytes(), memory);
        let _ = memory.close();
    }
}
