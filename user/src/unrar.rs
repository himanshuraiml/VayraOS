//! Between a program that opens a `rar` archive and `unrar`, which reads it. The reader is old and
//! large code from elsewhere, so it can do nothing else: what is in the archive and the bytes
//! of the archive itself go through here.

use alloc::string::String;
use alloc::vec::Vec;

use vayra_archive::{Entry, Guard, Sink, Source};

use crate::env::{pipe, Command};
use crate::scripts::{read_bytes, send_bytes};
use crate::{kill, wait, Cap, SysError, MAX_MESSAGE};

/// To the program that wants to know.
pub mod report {
    /// Where to read: a `u64`.
    pub const READ: u8 = 1;
    /// Size, 1 for a folder, name.
    pub const ENTRY: u8 = 2;
    pub const DATA: u8 = 3;
    pub const END: u8 = 4;
    pub const DONE: u8 = 5;
    /// Why.
    pub const FAILED: u8 = 6;
}

/// To `unrar`.
pub mod answer {
    pub const BYTES: u8 = 1;
    /// 1 if the content is wanted.
    pub const WANTED: u8 = 2;
}

/// No part is larger.
pub const PART: usize = 256 << 10;
/// So often it looks whether the user has cancelled.
const LOOK_MS: u64 = 100;

const BROKEN: &str = "the archive cannot be read: its reader has ended";

/// `size`: of all parts of the archive together. `check` fails to cancel.
pub fn read(source: &mut dyn Source, sink: &mut dyn Sink, check: &dyn Fn() -> Result<(), String>) -> Result<(), String> {
    let fail = |e: SysError| alloc::format!("cannot start the reader: {e:?}");
    let (theirs, reports) = pipe().map_err(fail)?;
    let (orders, inbox) = pipe().map_err(fail)?;
    let args = [alloc::format!("{}", source.size())];
    let command = Command {
        console: Some(theirs),
        inbox: Some(inbox),
        files: None,
        network: None,
        sound: None,
        link: None,
        windows: None,
        ..Command::new("unrar", &args)
    };
    let pid = command.start();
    // From here on only the program has these, so its end is noticed.
    let _ = (theirs.close(), inbox.close());
    let result = pid.map_err(fail).and_then(|pid| {
        let result = serve(source, sink, check, reports, orders);
        let _ = kill(pid);
        let _ = wait(pid);
        result
    });
    let _ = (reports.close(), orders.close());
    result
}

fn serve(source: &mut dyn Source, sink: &mut dyn Sink, check: &dyn Fn() -> Result<(), String>, reports: Cap, orders: Cap) -> Result<(), String> {
    let mut sink = Guard::new(sink);
    let mut buf = [0; MAX_MESSAGE];
    loop {
        check()?;
        let received = match reports.receive_within(&mut buf, LOOK_MS) {
            Err(SysError::TimedOut) => continue,
            received => received.map_err(|_| BROKEN)?,
        };
        let message = read_bytes(&buf[..received.len], received.cap);
        if let Some(cap) = received.cap {
            let _ = cap.close();
        }
        let (what, content) = message.filter(|m| m.1.len() <= PART).ok_or(BROKEN)?;
        // It waits for one answer at a time, so there is always room for it.
        let reply = |what, content: &[u8]| send_bytes(orders, what, content, false).map_err(|_| String::from(BROKEN));
        match what {
            report::READ => {
                let at = content.first_chunk().map(|b| u64::from_le_bytes(*b)).ok_or(BROKEN)?;
                let part: Vec<u8> = source.read(at)?;
                reply(answer::BYTES, &part)?;
            }
            report::ENTRY => {
                let (size, rest) = content.split_first_chunk().ok_or(BROKEN)?;
                let (is_folder, name) = rest.split_first().ok_or(BROKEN)?;
                let name = String::from_utf8(name.to_vec()).map_err(|_| BROKEN)?;
                let wanted = sink.begin(&Entry { name, size: u64::from_le_bytes(*size), is_folder: *is_folder != 0 })?;
                reply(answer::WANTED, &[wanted as u8])?;
            }
            report::DATA => sink.data(&content)?,
            report::END => sink.end()?,
            report::DONE if sink.is_done() => return Ok(()),
            report::FAILED => return Err(String::from_utf8_lossy(&content).chars().filter(|c| !c.is_control()).collect()),
            _ => return Err(BROKEN.into()),
        }
    }
}
