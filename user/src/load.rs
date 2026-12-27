//! How the Browser gets pages and pictures: a program of its own (`webload`) downloads and
//! unpacks each, so that what strangers send is first looked at where there is nothing to
//! take, and its memory is free again afterwards.

use alloc::string::String;
use alloc::vec::Vec;

use crate::env::Command;
use crate::{read_shared, share, Cap, Rights, SysError};

/// Pixels in a picture, and bytes of a page: what fits into shared memory.
pub const MAX_PIXELS: usize = new_os_abi::syscall::MAX_MAP as usize / 4;
pub const MAX_BYTES: usize = new_os_abi::syscall::MAX_MAP as usize;

const FAILED: u8 = 200;
const CONTENT: u8 = 201;
const PICTURE: u8 = 202;

pub enum Loaded {
    /// Bytes, content type and address in the end.
    Content(Vec<u8>, String, String),
    /// Pixels (`0xAARRGGBB`), their width and height, and the size that the picture had.
    Picture(Vec<u32>, (i32, i32), (i32, i32)),
    Failed(String),
}

/// Starts loading. The answer comes on `reports`, from the pid that is returned. Pictures
/// get smaller to fit `size`; each 0 for any.
pub fn start(address: &str, size: (i32, i32), reports: Cap) -> Result<u64, SysError> {
    use alloc::string::ToString;
    let args = [address.into(), size.0.to_string(), size.1.to_string()];
    let console = reports.restrict(Rights::WRITE)?;
    let command = Command { console: Some(console), files: None, link: None, windows: None, ..Command::new("webload", &args) };
    let pid = command.start();
    console.close()?;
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
        Loaded::Content(data, kind, address) => {
            let len = (data.len() as u32).to_le_bytes();
            send(&[&[CONTENT], &len[..], &cut(kind, 200), &[0], &cut(address, 4000)].concat(), data)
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
        FAILED => Some(Loaded::Failed(text(&message[1..]))),
        CONTENT => {
            let data = read_shared(cap?, number(0)? as usize)?;
            let rest = &message[5..];
            let end = rest.iter().position(|b| *b == 0)?;
            Some(Loaded::Content(data, text(&rest[..end]), text(&rest[end + 1..])))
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
