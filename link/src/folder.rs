//! A folder on its way: everything in it, one after the other. For each file and folder there
//! is a head (kind, length of the name, size, name), and then the content of the file.

use alloc::string::String;
use alloc::vec::Vec;

const HEAD: usize = 11;
const MAX_PATH: usize = 1000;
const MAX_DEPTH: usize = 32;

/// What stands before the content. `path` is relative; folders come before what is in them.
pub fn head(path: &str, size: Option<u64>) -> Option<Vec<u8>> {
    safe_path(path)?;
    let len = (path.len() as u16).to_le_bytes();
    let kind = size.is_none() as u8;
    Some([&[kind], &len[..], &size.unwrap_or(0).to_le_bytes(), path.as_bytes()].concat())
}

/// A path from another device: one that stays in the folder it is meant for.
fn safe_path(path: &str) -> Option<&str> {
    let fine = |part: &str| !matches!(part, "" | "." | "..");
    let short = path.len() <= MAX_PATH && path.split('/').count() <= MAX_DEPTH;
    (short && path.split('/').all(fine) && !path.chars().any(char::is_control)).then_some(path)
}

pub enum Part<'a> {
    Folder(&'a str),
    File(&'a str),
    /// The next content of the last file.
    Data(&'a [u8]),
}

/// Takes the stream apart, in whatever pieces it comes.
#[derive(Default)]
pub struct Unpacker {
    head: Vec<u8>,
    left: u64,
}

impl Unpacker {
    /// Fails with what `take` says, or if the stream makes no sense.
    pub fn push(&mut self, mut data: &[u8], mut take: impl FnMut(Part) -> Result<(), String>) -> Result<(), String> {
        const WRONG: &str = "the folder is damaged";
        while !data.is_empty() {
            if self.left > 0 {
                let len = self.left.min(data.len() as u64) as usize;
                take(Part::Data(&data[..len]))?;
                self.left -= len as u64;
                data = &data[len..];
                continue;
            }
            let wanted = match self.head[..] {
                [_, a, b, ..] if self.head.len() >= HEAD => HEAD + u16::from_le_bytes([a, b]) as usize,
                _ => HEAD,
            };
            let len = (wanted - self.head.len()).min(data.len());
            self.head.extend_from_slice(&data[..len]);
            data = &data[len..];
            if self.head.len() < wanted || wanted == HEAD {
                // The length of the name is known now; a name cannot be empty.
                if wanted == HEAD && self.head.len() == HEAD {
                    let len = u16::from_le_bytes([self.head[1], self.head[2]]) as usize;
                    if len == 0 || len > MAX_PATH {
                        return Err(WRONG.into());
                    }
                }
                continue;
            }
            let head = core::mem::take(&mut self.head);
            let (numbers, name) = head.split_at(HEAD);
            let size = numbers[3..].iter().rev().fold(0, |n, b| n << 8 | *b as u64);
            let name = core::str::from_utf8(name).ok().and_then(safe_path).ok_or(WRONG)?;
            match numbers[0] {
                0 => {
                    self.left = size;
                    take(Part::File(name))?;
                }
                1 if size == 0 => take(Part::Folder(name))?,
                _ => return Err(WRONG.into()),
            }
        }
        Ok(())
    }

    /// Whether nothing is missing.
    pub fn is_complete(&self) -> bool {
        self.left == 0 && self.head.is_empty()
    }
}
