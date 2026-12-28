//! Keyboard state and the US layout.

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

#[derive(Default)]
pub struct Keyboard {
    /// One bit for each modifier key held: both Shifts, both Ctrls, both Alts.
    held: u8,
    caps_lock: bool,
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

    pub fn character(&self, code: i32) -> u8 {
        let at = |table: &[u8; 58]| table.get(code as usize).copied().unwrap_or(0);
        let shift = self.modifiers() & SHIFT != 0;
        let upper = shift != (self.caps_lock && at(PLAIN).is_ascii_lowercase());
        at(if upper { SHIFTED } else { PLAIN })
    }
}
