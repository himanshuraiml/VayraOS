//! Between the Browser and `websound`, which loads and plays the sound of an `<audio>` or
//! `<video>` of a page.

use alloc::string::String;
use alloc::vec::Vec;

use crate::env::Command;
use crate::http::Extras;
use crate::{share, Cap, Rights, SysError};

/// To the Browser; what follows the first byte is said here.
pub mod report {
    /// Attached: how to reach the program.
    pub const HELLO: u8 = 200;
    /// Its length in milliseconds, or [`super::UNKNOWN`].
    pub const READY: u8 = 201;
    /// What is heard now in milliseconds, and 1 if it goes on.
    pub const TIME: u8 = 202;
    /// Everything was heard.
    pub const ENDED: u8 = 203;
    /// Why.
    pub const FAILED: u8 = 204;
    /// Where the server says that it is.
    pub const MOVED: u8 = 205;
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
}

/// Something that the program reports.
#[derive(Debug, Clone, PartialEq)]
pub enum Report {
    Hello,
    Ready(Option<u64>),
    Time(u64, bool),
    Ended,
    Failed(String),
    Moved(String),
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
        report::READY => Report::Ready(number().filter(|n| *n != UNKNOWN).map(time)),
        report::TIME => Report::Time(time(number()?), rest.get(8) == Some(&1)),
        report::ENDED => Report::Ended,
        report::FAILED => Report::Failed(text()),
        report::MOVED => Report::Moved(text()),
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
