//! What the devices tell each other inside a session.

use alloc::string::String;
use alloc::vec::Vec;

use blake2::{Blake2s256, Digest};

use crate::MAX_CONTENT;

/// Data in one message.
pub const CHUNK: usize = 4096;
/// Largest text for the clipboard and largest state of an app.
pub const MAX_IN_MEMORY: u64 = 1 << 20;
pub const MAX_LABEL: usize = 300;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Kind {
    /// Label: file name.
    File = 1,
    Clipboard = 2,
    /// Label: name of the app. Content: its state.
    App = 3,
    /// Label: name of the folder. Content: see [`crate::folder`].
    Folder = 4,
}

/// Shows that both have the same first part of something large.
#[derive(Default, Clone)]
pub struct Sum(Blake2s256);

impl Sum {
    pub const LEN: usize = 32;

    pub fn add(&mut self, data: &[u8]) {
        self.0.update(data);
    }

    /// Of everything so far; more can follow.
    pub fn now(&self) -> [u8; Self::LEN] {
        self.0.clone().finalize().into()
    }
}

impl Kind {
    /// Large ones are written to the disk, and go on where they were cut off.
    pub fn is_large(self) -> bool {
        matches!(self, Self::File | Self::Folder)
    }

    pub fn from_code(code: u8) -> Option<Self> {
        [Self::File, Self::Clipboard, Self::App, Self::Folder].into_iter().find(|k| *k as u8 == code)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Message {
    /// The first one in each direction; shows that the session is real.
    Hello,
    /// Something of `size` bytes follows as `Data`. In each direction one of each kind can be
    /// on the way. The sender counts them with `number`.
    Start { kind: Kind, number: u32, size: u64, label: String },
    Data(Kind, Vec<u8>),
    /// How the receiver fared with that number: nothing, or what went wrong.
    Result(Kind, u32, Option<String>),
    /// The sender gives up on what it started.
    Cancel(Kind),
    /// The answer to the start of something large: so much of it is here from the last time,
    /// with this sum. The sender goes on from there, or cancels it and starts again.
    Have { kind: Kind, number: u32, got: u64, sum: [u8; Sum::LEN] },
    /// The devices are not partners any more.
    Forget,
}

impl Message {
    pub fn encode(&self) -> Vec<u8> {
        match self {
            Self::Hello => Vec::from([1]),
            Self::Start { kind, number, size, label } => {
                let number = number.to_le_bytes();
                [&[2, *kind as u8], &number[..], &size.to_le_bytes(), label.as_bytes()].concat()
            }
            Self::Data(kind, d) => [&[3, *kind as u8], &d[..]].concat(),
            Self::Result(kind, number, why) => {
                let op = if why.is_none() { 4 } else { 5 };
                let why = why.as_deref().unwrap_or("");
                [&[op, *kind as u8], &number.to_le_bytes()[..], why.as_bytes()].concat()
            }
            Self::Cancel(kind) => Vec::from([6, *kind as u8]),
            Self::Forget => Vec::from([7]),
            Self::Have { kind, number, got, sum } => {
                [&[8, *kind as u8], &number.to_le_bytes()[..], &got.to_le_bytes(), sum].concat()
            }
        }
    }

    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() > MAX_CONTENT {
            return None;
        }
        let text = |b: &[u8]| {
            let t = core::str::from_utf8(b).ok()?;
            (t.len() <= MAX_LABEL && !t.chars().any(char::is_control)).then(|| t.into())
        };
        match b {
            [1] => return Some(Self::Hello),
            [7] => return Some(Self::Forget),
            _ => {}
        }
        let [op, kind, rest @ ..] = b else { return None };
        let kind = Kind::from_code(*kind)?;
        let numbered = || rest.split_first_chunk().map(|(n, rest)| (u32::from_le_bytes(*n), rest));
        Some(match op {
            2 => {
                let (number, rest) = numbered()?;
                let (size, label) = rest.split_first_chunk()?;
                Self::Start { kind, number, size: u64::from_le_bytes(*size), label: text(label)? }
            }
            3 if !rest.is_empty() && rest.len() <= CHUNK => Self::Data(kind, rest.into()),
            4 | 5 => {
                let (number, why) = numbered()?;
                let why = text(why)?;
                let failed = *op == 5;
                if !failed && !why.is_empty() {
                    return None;
                }
                Self::Result(kind, number, failed.then_some(why))
            }
            6 if rest.is_empty() => Self::Cancel(kind),
            8 => {
                let (number, rest) = numbered()?;
                let (got, sum) = rest.split_first_chunk()?;
                Self::Have { kind, number, got: u64::from_le_bytes(*got), sum: sum.try_into().ok()? }
            }
            _ => return None,
        })
    }
}

/// A file name from another device: one that stays in the folder it is meant for.
pub fn safe_name(name: &str) -> Option<&str> {
    let fine = !name.is_empty() && name.len() <= 100 && name != "." && name != "..";
    (fine && !name.contains('/') && !name.chars().any(char::is_control)).then_some(name)
}
