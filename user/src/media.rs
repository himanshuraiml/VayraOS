//! Between the Browser and `websound`, which loads and plays an `<audio>` or `<video>` of a
//! page.

use alloc::string::String;
use alloc::vec::Vec;

use crate::env::Command;
use crate::http::Extras;
use crate::{share, Cap, Rights, SysError};

/// To the Browser; what follows the first byte is said here.
pub mod report {
    /// Attached: how to reach the program.
    pub const HELLO: u8 = 200;
    /// Its length in milliseconds, or [`super::UNKNOWN`], and width and height of its pictures
    /// (`u32`), 0 without any.
    pub const READY: u8 = 201;
    /// What is heard now in milliseconds, and 1 if it goes on.
    pub const TIME: u8 = 202;
    /// Everything was heard.
    pub const ENDED: u8 = 203;
    /// Why.
    pub const FAILED: u8 = 204;
    /// Where the server says that it is.
    pub const MOVED: u8 = 205;
    /// Width and height (`u32`). Attached: the pixels. The next one comes after `order::SEEN`.
    pub const PICTURE: u8 = 206;
    /// Why it has no pictures, or no sound.
    pub const LACKS: u8 = 207;
}

pub const UNKNOWN: u64 = u64::MAX;

/// To the program.
pub mod order {
    /// 1 to play, 0 to pause.
    pub const PLAY: u8 = 1;
    /// To this place, in milliseconds.
    pub const SEEK: u8 = 2;
    /// 0 to 100.
    pub const VOLUME: u8 = 3;
    /// The last picture was seen.
    pub const SEEN: u8 = 4;
    /// Width and height (`u32`) in which the pictures are shown.
    pub const SIZE: u8 = 5;
}

/// Something that the program reports.
#[derive(Debug, Clone, PartialEq)]
pub enum Report {
    Hello,
    Ready(Option<u64>, Option<(u32, u32)>),
    Time(u64, bool),
    Ended,
    Failed(String),
    Moved(String),
    Picture(u32, u32),
    Lacks(String),
}

/// Of a picture.
const MAX_SIDE: u32 = 16_384;

pub fn pair(data: &[u8]) -> Option<(u32, u32)> {
    let half = |at: usize| Some(u32::from_le_bytes(data.get(at..at + 4)?.try_into().ok()?));
    Some((half(0)?, half(4)?))
}

/// Nothing in a message is trusted.
pub fn read(message: &[u8]) -> Option<Report> {
    let (what, rest) = message.split_first()?;
    let number = || rest.first_chunk().map(|b| u64::from_le_bytes(*b));
    let text = || String::from_utf8_lossy(rest).into_owned();
    // Longer than any file; adding to it does no harm.
    let time = |ms: u64| ms.min(1 << 40);
    Some(match *what {
        report::HELLO => Report::Hello,
        report::READY => {
            let size = rest.get(8..).and_then(pair).filter(|s| (1..=MAX_SIDE).contains(&s.0) && (1..=MAX_SIDE).contains(&s.1));
            Report::Ready(number().filter(|n| *n != UNKNOWN).map(time), size)
        }
        report::TIME => Report::Time(time(number()?), rest.get(8) == Some(&1)),
        report::ENDED => Report::Ended,
        report::FAILED => Report::Failed(text()),
        report::MOVED => Report::Moved(text()),
        report::PICTURE => {
            let (w, h) = pair(rest).filter(|s| s.0 <= MAX_SIDE && s.1 <= MAX_SIDE)?;
            Report::Picture(w, h)
        }
        report::LACKS => Report::Lacks(text()),
        _ => return None,
    })
}

/// `extras`: cookies. `data`: the file itself if it is not on the web.
pub fn start(address: &str, extras: &Extras, data: &[u8], reports: Cap) -> Result<u64, SysError> {
    let console = reports.restrict(Rights::WRITE)?;
    let extras = extras.encode();
    let all: Vec<u8> = [&(extras.len() as u32).to_le_bytes()[..], &extras, data].concat();
    let state = share(&all)?;
    let args = [address.into()];
    let command = Command { console: Some(console), state: Some((state, all.len() as u32)), files: None, link: None, windows: None, ..Command::new("websound", &args) };
    let pid = command.start();
    console.close()?;
    state.close()?;
    pid
}
