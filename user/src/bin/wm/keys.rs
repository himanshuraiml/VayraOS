//! Keyboard state and what the keys type. The keyboards are those of `settings::KEYBOARDS`.

use vayra_user::windows::{ALT, CTRL, SHIFT};

pub const TAB: i32 = 15;
pub const C: i32 = 46;
pub const L: i32 = 38;
pub const V: i32 = 47;
pub const N: i32 = 49;
pub const F4: i32 = 62;
pub const SUPER: i32 = 125;
pub const MUTE: i32 = 113;
pub const QUIETER: i32 = 114;
pub const LOUDER: i32 = 115;

/// Characters of the keys from code 0 on, without and with Shift. `\0`: none.
const PLAIN: &[u8; 58] = b"\0\x001234567890-=\0\0qwertyuiop[]\0\0asdfghjkl;'`\0\\zxcvbnm,./\0\0\0 ";
const SHIFTED: &[u8; 58] =
    b"\0\0!@#$%^&*()_+\0\0QWERTYUIOP{}\0\0ASDFGHJKL:\"~\0|ZXCVBNM<>?\0\0\0 ";

const RIGHT_ALT: usize = 5;

/// What is different on other keyboards: key code, without and with Shift.
const UK: [(i32, char, char); 6] = [
    (3, '2', '"'),
    (4, '3', '\u{a3}'),
    (40, '\'', '@'),
    (41, '`', '\u{ac}'),
    (43, '#', '~'),
    (86, '\\', '|'),
];
/// The key beside the left Shift, which not every keyboard has.
const EXTRA: i32 = 86;
const FOUR: i32 = 5;
/// How many there are, and the number of those that differ from the first.
pub const LAYOUTS: usize = 3;
const UK_LAYOUT: usize = 1;
const INDIA: usize = 2;

#[derive(Default)]
pub struct Keyboard {
    /// One bit for each modifier key held: both Shifts, both Ctrls, both Alts.
    held: u8,
    caps_lock: bool,
    /// Its number in `settings::KEYBOARDS`.
    pub layout: usize,
}

impl Keyboard {
    pub fn modifiers(&self) -> i32 {
        let mut m = 0;
        for (bits, modifier) in [(0b11, SHIFT), (0b1100, CTRL), (0b11_0000, ALT)] {
            if self.held & bits != 0 {
                m |= modifier;
            }
        }
        m
    }

    /// Follows modifier keys. `true` if `code` is one.
    pub fn track(&mut self, code: i32, down: bool) -> bool {
        const CAPS_LOCK: i32 = 58;
        if code == CAPS_LOCK {
            self.caps_lock ^= down;
            return true;
        }
        let Some(bit) = [42, 54, 29, 97, 56, 100].iter().position(|c| *c == code) else {
            return false;
        };
        match down {
            true => self.held |= 1 << bit,
            false => self.held &= !(1 << bit),
        }
        true
    }

    /// The character that a key types on the chosen keyboard, or `'\0'`.
    pub fn character(&self, code: i32) -> char {
        self.character_on(self.layout, code)
    }

    pub fn character_on(&self, layout: usize, code: i32) -> char {
        if self.held & 1 << RIGHT_ALT != 0 && code == FOUR {
            match layout {
                UK_LAYOUT => return '\u{20ac}',
                INDIA => return '\u{20b9}',
                _ => {}
            }
        }
        let shift = self.modifiers() & SHIFT != 0;
        let other = UK.iter().find(|k| k.0 == code && layout == UK_LAYOUT);
        if let Some((_, plain, shifted)) = other {
            return if shift { *shifted } else { *plain };
        }
        if code == EXTRA {
            return if shift { '>' } else { '<' };
        }
        let at = |table: &[u8; 58]| table.get(code as usize).copied().unwrap_or(0);
        let upper = shift != (self.caps_lock && at(PLAIN).is_ascii_lowercase());
        at(if upper { SHIFTED } else { PLAIN }) as char
    }

    /// For apps: right Alt that has made another character is not Alt any more.
    pub fn modifiers_with(&self, typed: char) -> i32 {
        self.modifiers() & if typed.is_ascii() { !0 } else { !ALT }
    }
}
