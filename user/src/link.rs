//! The link to the user's other device. The server (`linkd`) keeps it; programs that were
//! not given access to it cannot reach the other device.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::files;
use crate::*;

/// Files from the other device arrive here.
pub const RECEIVED: &str = "/Documents/Received";

/// Labels of what programs get. Without one, everything is allowed.
pub mod role {
    /// May send files and see the state.
    pub const SENDER: u32 = 1;
    /// May pair and forget, too. For Settings.
    pub const OWNER: u32 = 2;
}

/// To the server; the first byte is the operation. Attached, except for the last two: where
/// to answer. The answer is empty, or says as text what went wrong.
pub mod request {
    /// A role. The answer carries a capability for it.
    pub const GRANT: u8 = 1;
    /// Answered with `name=value` lines, see [`super::State`].
    pub const STATE: u8 = 2;
    /// Show a code, so that the other device can pair.
    pub const SHOW: u8 = 3;
    pub const STOP: u8 = 4;
    /// Address of the device that shows a code (4 bytes), then the code.
    pub const ENTER: u8 = 5;
    pub const FORGET: u8 = 6;
    /// 1 or 0: whether the clipboard is shared.
    pub const SHARE_CLIPBOARD: u8 = 7;
    /// Size (`u64`), then a name.
    pub const SEND_START: u8 = 8;
    pub const SEND_DATA: u8 = 9;
    /// Answered when the other device has all of it.
    pub const SEND_END: u8 = 10;
    /// Name of this device. Attached: where to send events.
    pub const SUBSCRIBE: u8 = 11;
    /// Kind of content (`vayra_link::message::Kind`), length (`u32`), label. Attached:
    /// shared memory.
    pub const SHARE: u8 = 12;
}

/// To the subscriber, which is the desktop.
pub mod event {
    /// 1 or 0, then the name of the other device.
    pub const CONNECTED: u8 = 1;
    /// Like `request::SHARE`.
    pub const SHARED: u8 = 2;
    /// Something to tell the user.
    pub const NOTICE: u8 = 3;
}

/// How things stand.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct State {
    /// Why nothing works, if so.
    pub trouble: String,
    pub partner: String,
    pub connected: bool,
    pub clipboard: bool,
    /// What this device shows for pairing.
    pub code: String,
    /// Devices nearby that show a code: address and name.
    pub found: Vec<([u8; 4], String)>,
    /// A code was entered and is being checked.
    pub pairing: bool,
    /// How the last pairing went.
    pub message: String,
}

impl State {
    pub fn encode(&self) -> String {
        let mut text = format!(
            "trouble={}\npartner={}\nconnected={}\nclipboard={}\ncode={}\npairing={}\nmessage={}\n",
            self.trouble,
            self.partner,
            self.connected as u8,
            self.clipboard as u8,
            self.code,
            self.pairing as u8,
            self.message
        );
        for ([a, b, c, d], name) in &self.found {
            text += &format!("found={a}.{b}.{c}.{d} {name}\n");
        }
        text
    }

    fn decode(text: &str) -> Self {
        let mut s = Self::default();
        for (name, value) in text.lines().filter_map(|l| l.split_once('=')) {
            match name {
                "trouble" => s.trouble = value.into(),
                "partner" => s.partner = value.into(),
                "connected" => s.connected = value == "1",
                "clipboard" => s.clipboard = value == "1",
                "code" => s.code = value.into(),
                "pairing" => s.pairing = value == "1",
                "message" => s.message = value.into(),
                "found" => {
                    let device = value.split_once(' ');
                    s.found.extend(device.and_then(|(a, name)| Some((address(a)?, name.into()))));
                }
                _ => {}
            }
        }
        s
    }
}

/// Reads `10.0.2.16`.
pub fn address(text: &str) -> Option<[u8; 4]> {
    let mut address = [0; 4];
    let mut parts = text.split('.');
    for a in &mut address {
        *a = parts.next()?.parse().ok()?;
    }
    parts.next().is_none().then_some(address)
}

const NONE: &str = "no link to other devices available";

fn ask(op: u8, data: &[u8]) -> Result<String, String> {
    let server = env::link().ok_or(NONE)?;
    let mut buf = alloc::vec![0; MAX_MESSAGE];
    let n = env::request(server, &[&[op], data].concat(), &mut buf).map_err(|_| NONE)?;
    Ok(String::from_utf8_lossy(&buf[..n]).into_owned())
}

/// For requests with an answer that is empty or says what went wrong.
pub fn tell(op: u8, data: &[u8]) -> Result<(), String> {
    match ask(op, data)? {
        e if e.is_empty() => Ok(()),
        e => Err(e),
    }
}

pub fn state() -> Result<State, String> {
    ask(request::STATE, &[]).map(|text| State::decode(&text))
}

/// A capability for the server with one of the roles.
pub fn grant(role: u32) -> Option<Cap> {
    env::request_cap(env::link()?, &[request::GRANT, role as u8], &mut [0; 1]).ok()?.cap
}

/// Sends a file; returns when the other device has saved it.
pub fn send_file(path: &str) -> Result<(), String> {
    let stat = trees::say(path, files::stat(path))?;
    if stat.kind != files::Kind::File {
        return Err(format!("{path}: is a folder; only files can be sent"));
    }
    let name = files::file_name(path).as_bytes();
    tell(request::SEND_START, &[&stat.size.to_le_bytes(), name].concat())?;
    let mut at = 0;
    while at < stat.size {
        let data = trees::say(path, files::read(path, at))?;
        if data.is_empty() {
            return Err(format!("{path}: became shorter while it was sent"));
        }
        let left = (stat.size - at).min(data.len() as u64) as usize;
        for part in data[..left].chunks(4096) {
            tell(request::SEND_DATA, part)?;
        }
        at += left as u64;
    }
    tell(request::SEND_END, &[])
}
