//! Between the Browser and `websock`, which keeps a WebSocket open for a script. Messages are
//! written as those of `scripts.rs`.

use crate::env::Command;
use crate::http::Extras;
use crate::{share, Cap, Rights, SysError};

/// To the Browser: how to reach the program.
pub const HELLO: u8 = 200;
/// With the protocol that the server chose.
pub const OPENED: u8 = 201;
/// To the Browser: code (`u16`), 1 if it ended properly, reason. To the program without the 1.
pub const CLOSE: u8 = 202;
/// In both directions.
pub const TEXT: u8 = 203;
pub const DATA: u8 = 204;

/// `extras`: cookies, the origin of the page, and as method the protocols that it knows.
pub fn start(address: &str, extras: &Extras, reports: Cap) -> Result<u64, SysError> {
    let console = reports.restrict(Rights::WRITE)?;
    let extras = extras.encode();
    let state = share(&extras)?;
    let args = [address.into()];
    let command = Command { console: Some(console), state: Some((state, extras.len() as u32)), files: None, link: None, sound: None, windows: None, ..Command::new("websock", &args) };
    let pid = command.start();
    console.close()?;
    state.close()?;
    pid
}
