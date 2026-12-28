//! The servers that `init` keeps running, seen from outside and from inside.

use alloc::string::String;

use crate::*;

/// To `init`. The first byte is the operation.
pub mod request {
    /// From a server: send the rest of this message, with the attached capability, to the
    /// server when it was started again. Replaces what began with the same byte.
    pub const KEEP: u8 = 1;
    /// Attached: where to send the list of servers as text.
    pub const LIST: u8 = 2;
    /// Name of a server to end; it is then started again. Attached: where to answer, with
    /// nothing or with what went wrong.
    pub const RESTART: u8 = 3;
    /// Turn the computer off, or start it anew if a 1 follows. Attached: where to send what
    /// went wrong. The desktop may ask for this, too.
    pub const POWER: u8 = 4;
}

/// How many labels each server may give out that is started again with the number of those
/// before it as its argument. The next one begins after them, whether or not it knows them, so
/// an old capability never gets what a new label allows.
pub const LABELS_EACH: u64 = 1 << 18;

/// The labels that this server may give out, without the first.
pub fn labels() -> core::ops::Range<u64> {
    let before: u64 = env::args().get(1).and_then(|n| n.parse().ok()).unwrap_or(0);
    before * LABELS_EACH..((before + 1) * LABELS_EACH).min(MAX_LABEL)
}

/// For a server: `message` will be sent to it again whenever it has to start anew. `false` if
/// `init` is too busy to take it.
pub fn keep(message: &[u8], cap: Option<Cap>) -> bool {
    env::ready().is_some_and(|to| {
        to.try_send_with(&[&[request::KEEP], message].concat(), cap.unwrap_or(Cap(0))).is_ok()
    })
}

fn ask(message: &[u8]) -> Result<String, String> {
    const NONE: &str = "only the console on the serial port may do this";
    let mut buf = [0; 1024];
    let n = env::request(env::services().ok_or(NONE)?, message, &mut buf).map_err(|_| NONE)?;
    Ok(String::from_utf8_lossy(&buf[..n]).into_owned())
}

pub fn list() -> Result<String, String> {
    ask(&[request::LIST])
}

/// Saves everything and turns the computer off, or starts it anew. Returns if that failed.
pub fn power(restart: bool) -> String {
    ask(&[request::POWER, restart as u8]).unwrap_or_else(|e| e)
}

pub fn restart(name: &str) -> Result<(), String> {
    match ask(&[&[request::RESTART], name.as_bytes()].concat())? {
        e if e.is_empty() => Ok(()),
        e => Err(e),
    }
}
