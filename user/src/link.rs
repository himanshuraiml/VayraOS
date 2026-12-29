//! The link to the user's other device. The server (`linkd`) keeps it; programs that were
//! not given access to it cannot reach the other device.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use vayra_link::folder;
use vayra_link::message::{Kind, Sum, CHUNK};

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
    /// Kind (a large one), size (`u64`), the pairing it is for (`u32`, 0 for any), then a name.
    /// The answer is a text if it failed, or else 0, how much the other device already has
    /// (`u64`), the pairing, and the sum of what it has.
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

const NONE: &str = "Sutra Link is not available";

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

/// Why sending ended, if it can go on later.
pub const LOST: &str = "the connection was lost";
/// So long it waits for the other device to come back.
const WAIT_MS: u64 = 120_000;

/// A file, or something in a folder: its place, the name there, and the size of a file.
struct Item {
    path: String,
    name: String,
    size: Option<u64>,
}

fn items(path: &str, name: String, all: &mut Vec<Item>) -> Result<(), String> {
    let stat = trees::say(path, files::stat(path))?;
    let is_file = stat.kind == files::Kind::File;
    if !name.is_empty() {
        all.push(Item { path: path.into(), name: name.clone(), size: is_file.then_some(stat.size) });
    }
    if !is_file {
        let mut inside = trees::say(path, files::list(path))?;
        // Always in the same order, so that it can go on after an interruption.
        inside.sort_by(|a, b| a.name.cmp(&b.name));
        for e in inside {
            let inner = if name.is_empty() { e.name.clone() } else { format!("{name}/{}", e.name) };
            items(&files::join(path, &e.name), inner, all)?;
        }
    }
    Ok(())
}

/// Sends a file or a folder; returns when the other device has saved it. If the connection is
/// lost, it waits and goes on where it was; `waiting` is called then.
pub fn send(path: &str, mut waiting: impl FnMut()) -> Result<(), String> {
    // What was begun for one device never goes on to another.
    let mut pairing = 0;
    loop {
        match send_once(path, &mut pairing) {
            // Before the first answer it is not known for whom it is.
            Err(e) if e == LOST && pairing != 0 => waiting(),
            result => return result,
        }
        let end = time_ms() + WAIT_MS;
        while !state()?.connected {
            if time_ms() > end {
                return Err(LOST.into());
            }
            sleep_ms(500);
        }
    }
}

fn send_once(path: &str, pairing: &mut u32) -> Result<(), String> {
    let is_folder = trees::say(path, files::stat(path))?.kind == files::Kind::Dir;
    let mut all = Vec::new();
    if is_folder {
        items(path, String::new(), &mut all)?;
    } else {
        items(path, files::file_name(path).into(), &mut all)?;
    }
    let mut size = 0;
    for item in &all {
        let head = if is_folder { head(item)?.len() as u64 } else { 0 };
        size += head + item.size.unwrap_or(0);
    }
    let kind = if is_folder { Kind::Folder } else { Kind::File };
    let mut start = || {
        let name = files::file_name(path).as_bytes();
        let numbers = [&size.to_le_bytes()[..], &pairing.to_le_bytes()].concat();
        let start = [&[request::SEND_START, kind as u8], &numbers[..], name].concat();
        let mut buf = [0; 1024];
        let n = env::request(env::link().ok_or(NONE)?, &start, &mut buf).map_err(|_| NONE)?;
        let known = buf[..n].strip_prefix(&[0]).and_then(|b| b.split_first_chunk::<8>());
        let known = known.and_then(|(got, rest)| Some((got, rest.split_first_chunk::<4>()?)));
        let (got, (own, sum)) = known.ok_or_else(|| String::from_utf8_lossy(&buf[..n]).into_owned())?;
        *pairing = u32::from_le_bytes(*own);
        Ok::<_, String>((u64::from_le_bytes(*got), Vec::from(sum)))
    };
    let (mut got, sum) = start()?;
    if got > 0 {
        // Only if what is there is the beginning of this.
        let mut own = Sum::default();
        let mut left = got;
        let read = content(&all, is_folder, &mut |data| {
            let len = left.min(data.len() as u64) as usize;
            own.add(&data[..len]);
            left -= len as u64;
            Ok(left > 0)
        });
        if read.is_err() || own.now()[..] != sum[..] {
            got = start()?.0; // The second time, from the beginning.
        }
    }
    let mut waiting = Vec::new();
    content(&all, is_folder, &mut |data| {
        let known = got.min(data.len() as u64);
        got -= known;
        waiting.extend_from_slice(&data[known as usize..]);
        let full = waiting.len() / CHUNK * CHUNK;
        for part in waiting[..full].chunks(CHUNK) {
            tell(request::SEND_DATA, part)?;
        }
        waiting.drain(..full);
        Ok(true)
    })?;
    if !waiting.is_empty() {
        tell(request::SEND_DATA, &waiting)?;
    }
    tell(request::SEND_END, &[])
}

fn head(item: &Item) -> Result<Vec<u8>, String> {
    folder::head(&item.name, item.size).ok_or_else(|| format!("{}: the name is not allowed or too long", item.path))
}

/// Hands on everything that is sent, until `take` has enough.
fn content(
    all: &[Item],
    is_folder: bool,
    take: &mut dyn FnMut(&[u8]) -> Result<bool, String>,
) -> Result<(), String> {
    for item in all {
        if is_folder && !take(&head(item)?)? {
            return Ok(());
        }
        let (mut at, size) = (0, item.size.unwrap_or(0));
        while at < size {
            let data = trees::say(&item.path, files::read(&item.path, at))?;
            if data.is_empty() {
                return Err(format!("{}: became shorter while it was sent", item.path));
            }
            let left = (size - at).min(data.len() as u64) as usize;
            if !take(&data[..left])? {
                return Ok(());
            }
            at += left as u64;
        }
    }
    Ok(())
}
