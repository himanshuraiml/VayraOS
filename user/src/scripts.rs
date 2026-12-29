//! Between the Browser and `webscript`, the program in which the scripts of a page run. Each
//! message is a number (see `vayra_script::codes`) and a text; long texts are in shared memory.

use alloc::string::String;
use alloc::vec::Vec;

use crate::env::Command;
use crate::{free_memory, read_shared, share, Cap, Rights, SysError};

/// How the program ends if a page needs too much memory.
pub const NO_MEMORY: u32 = 3;

/// To the Browser: how to reach the program.
pub const HELLO: u8 = 200;
/// To the Browser, once for each click and Enter: `1` if what usually follows is to be done.
pub const DONE: u8 = 201;
/// To the program: address of a script, `1` if it was loaded, its text.
pub const SCRIPT: u8 = 202;
/// To the program: the cookies that scripts may see.
pub const COOKIES: u8 = 203;
/// To the Browser: number of an element, width and height, the first row, and pixels of a
/// picture that scripts draw.
pub const DRAWN: u8 = 204;

/// What fits into a message.
const SHORT: usize = 4000;

/// `begin`: address, width and height of the window, policy, cookies,
/// how many pages are around it, count of what is stored, its
/// names and values, and the HTML.
/// `zone`: minutes from UTC.
pub fn start(begin: &str, zone: i32, reports: Cap) -> Result<u64, SysError> {
    let console = reports.restrict(Rights::WRITE)?;
    let state = share(begin.as_bytes())?;
    let args = [alloc::format!("{zone}")];
    let command = Command {
        console: Some(console),
        state: Some((state, begin.len() as u32)),
        files: None,
        link: None,
        sound: None,
        windows: None,
        network: None,
        ..Command::new("webscript", &args)
    };
    let pid = command.start();
    console.close()?;
    state.close()?;
    pid
}

/// `wait`: until there is room in the queue.
pub fn send(to: Cap, what: u8, text: &str, wait: bool) -> Result<(), SysError> {
    send_bytes(to, what, text.as_bytes(), wait)
}

pub fn send_bytes(to: Cap, what: u8, content: &[u8], wait: bool) -> Result<(), SysError> {
    if content.len() <= SHORT {
        let data = [&[what, 0], content].concat();
        return if wait { to.send(&data) } else { to.try_send(&data) };
    }
    let memory = share(content)?;
    let mut data = Vec::from([what, 1]);
    data.extend_from_slice(&(content.len() as u32).to_le_bytes());
    let sent = if wait { to.send_with(&data, memory) } else { to.try_send_with(&data, memory) };
    memory.close()?;
    sent
}

/// Nothing in it is trusted.
pub fn read(message: &[u8], cap: Option<Cap>) -> Option<(u8, String)> {
    let (what, content) = read_bytes(message, cap)?;
    Some((what, String::from_utf8(content).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())))
}

pub fn read_bytes(message: &[u8], cap: Option<Cap>) -> Option<(u8, Vec<u8>)> {
    let (what, rest) = (*message.first()?, message.get(2..)?);
    let content = match message[1] {
        0 => rest.to_vec(),
        _ => {
            let len = u32::from_le_bytes(rest.get(..4)?.try_into().ok()?);
            // It is copied, so there must be room for more than that.
            read_shared(cap.filter(|_| len as u64 <= free_memory() / 2)?, len as usize)?
        }
    };
    Some((what, content))
}
