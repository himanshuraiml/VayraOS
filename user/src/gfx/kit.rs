//! The pictures of the Sutra brand kit, which all programs share in memory. See
//! `scripts/bake_kit` for what is in the file.

use crate::pictures::{self, Picture};
use crate::thread;
use new_os_abi::syscall::fonts::KIT;

use super::fonts::file;

/// Icons are squares of this many pixels.
pub const ICON: usize = 72;
/// So are the logo and its rings.
pub const LOGO: usize = 128;
/// And cursors.
pub const CURSOR: usize = 32;
const NAME: usize = 24;
const ENTRY: usize = NAME + 8;

pub fn find(name: &str) -> Option<&'static [u8]> {
    let kit = file(KIT)?;
    let number = |at: usize| Some(u32::from_le_bytes(*kit.get(at..)?.first_chunk()?) as usize);
    let entries = kit.get(4..)?.chunks_exact(ENTRY).take(number(0)?);
    let same = |e: &[u8]| e[..NAME].strip_prefix(name.as_bytes()).is_some_and(|rest| rest.iter().all(|b| *b == 0));
    let at = 4 + ENTRY * entries.into_iter().position(same)?;
    kit.get(number(at + NAME)?..)?.get(..number(at + NAME + 4)?)
}

/// Two bytes for each pixel: how much of it has the main color, and how much the accent.
pub fn icon(name: &str) -> Option<&'static [u8]> {
    let mut full = [0; NAME];
    let len = 5 + name.len();
    full.get_mut(..5)?.copy_from_slice(b"icon/");
    full.get_mut(5..len)?.copy_from_slice(name.as_bytes());
    find(core::str::from_utf8(&full[..len]).ok()?).filter(|i| i.len() == ICON * ICON * 2)
}

/// Decodes a wallpaper, such as `wall/nord`, unless it has more than `most` pixels.
pub fn picture(name: &str, most: usize) -> Option<Picture> {
    let file = find(name)?;
    // That needs more stack than a program has.
    thread::spawn(move || pictures::decode(file, most)).ok()?.join()?
}
