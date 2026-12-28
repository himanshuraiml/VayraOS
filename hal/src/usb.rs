//! What USB keyboards and mice say about themselves, and what they report. The events made
//! from it are those of [`crate::ps2`]. Nothing here trusts the device.

use crate::ps2::Event;

const KEY: u16 = 1;
const RELATIVE: u16 = 2;
const X: u16 = 0;
const Y: u16 = 1;
const WHEEL: u16 = 8;
const LEFT_BUTTON: u16 = 0x110;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Keyboard,
    Mouse,
}

/// A keyboard or mouse that can report in the simple way that all of them know ("boot
/// protocol"). One device may have several.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Interface {
    pub kind: Kind,
    pub number: u8,
    /// Where reports are read from, 1 to 15.
    pub endpoint: u8,
    pub packet: u16,
    /// How often to ask, in the unit of the speed of the device.
    pub interval: u8,
}

pub const MAX_INTERFACES: usize = 4;

/// Reads the description of a configuration. Returns its number and what can be used.
pub fn interfaces(all: &[u8]) -> Option<(u8, [Option<Interface>; MAX_INTERFACES])> {
    let mut found = [None; MAX_INTERFACES];
    let mut count = 0;
    let mut current: Option<(Kind, u8)> = None;
    let number = *all.get(5).filter(|_| all[1] == 2)?;
    let mut rest = all;
    while let Some(&len) = rest.first() {
        let Some((d, after)) = rest.split_at_checked(len as usize).filter(|(d, _)| d.len() >= 2) else { break };
        rest = after;
        match (d[1], d) {
            // Only the first way to set up an interface is used.
            (4, [_, _, n, 0, _, 3, 1, protocol @ (1 | 2), ..]) => {
                current = Some((if *protocol == 1 { Kind::Keyboard } else { Kind::Mouse }, *n));
            }
            (4, _) => current = None,
            (5, [_, _, address, attributes, low, high, interval, ..]) if address & 0x80 != 0 && attributes & 3 == 3 => {
                let packet = u16::from_le_bytes([*low, *high]) & 0x7FF;
                let endpoint = address & 15;
                if let Some((kind, number)) = current.filter(|_| endpoint != 0 && packet != 0 && count < MAX_INTERFACES) {
                    found[count] = Some(Interface { kind, number, endpoint, packet, interval: *interval });
                    count += 1;
                    current = None;
                }
            }
            _ => {}
        }
    }
    Some((number, found))
}

/// Number of a key in events, for each number that USB uses from 0 on.
const KEYS: [u8; 104] = [
    0, 0, 0, 0, 30, 48, 46, 32, 18, 33, 34, 35, 23, 36, 37, 38, 50, 49, 24, 25, 16, 19, 31, 20, 22, 47, 17, 45, 21, 44,
    2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 28, 1, 14, 15, 57, 12, 13, 26, 27, 43, 43, 39, 40, 41, 51, 52, 53, 58,
    59, 60, 61, 62, 63, 64, 65, 66, 67, 68, 87, 88, 99, 70, 119, 110, 102, 104, 111, 107, 109, 106, 105, 108, 103,
    69, 98, 55, 74, 78, 96, 79, 80, 81, 75, 76, 77, 71, 72, 73, 82, 83, 86, 127, 116, 117,
];
/// Ctrl, Shift, Alt and the system key, left and right.
const MODIFIERS: [u8; 8] = [29, 42, 56, 125, 97, 54, 100, 126];

fn key(usage: u8) -> u8 {
    match usage {
        127 => 113,
        128 => 115,
        129 => 114,
        _ => KEYS.get(usage as usize).copied().unwrap_or(0),
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Keyboard {
    modifiers: u8,
    keys: [u8; 6],
}

impl Keyboard {
    /// An empty report means that all keys are up, also if the keyboard is gone.
    pub fn report(&mut self, data: &[u8], mut event: impl FnMut(Event)) {
        let mut send = |code: u8, down: bool| {
            if code != 0 {
                event(Event { event_type: KEY, code: code as u16, value: down as u32 });
            }
        };
        let modifiers = data.first().copied().unwrap_or(0);
        let mut keys = [0; 6];
        keys.iter_mut().zip(data.iter().skip(2)).for_each(|(k, d)| *k = *d);
        // Too many keys at once: it does not know which.
        let unknown = keys.contains(&1);
        for old in self.keys.iter().filter(|k| !unknown && !keys.contains(k)) {
            send(key(*old), false);
        }
        for (i, code) in MODIFIERS.iter().enumerate() {
            if (modifiers ^ self.modifiers) & 1 << i != 0 {
                send(*code, modifiers & 1 << i != 0);
            }
        }
        self.modifiers = modifiers;
        if !unknown {
            for (i, new) in keys.iter().enumerate() {
                if !self.keys.contains(new) && !keys[..i].contains(new) {
                    send(key(*new), true);
                }
            }
            self.keys = keys;
        }
    }
}

/// Whether holding this key types it again and again.
pub fn repeats(code: u16) -> bool {
    !MODIFIERS.contains(&(code as u8)) && !matches!(code, 58 | 69 | 70 | 113 | 116)
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Mouse {
    buttons: u8,
}

impl Mouse {
    /// An empty report means that all buttons are up.
    pub fn report(&mut self, data: &[u8], mut event: impl FnMut(Event)) {
        let mut send = |event_type, code, value: i32| event(Event { event_type, code, value: value as u32 });
        let at = |i: usize| data.get(i).map_or(0, |v| *v as i8 as i32);
        for (code, value) in [(X, at(1)), (Y, at(2))] {
            if value != 0 {
                send(RELATIVE, code, value);
            }
        }
        let buttons = data.first().map_or(0, |b| b & 0b111);
        for n in (0..3).filter(|n| (buttons ^ self.buttons) & 1 << n != 0) {
            send(KEY, LEFT_BUTTON + n, (buttons >> n & 1) as i32);
        }
        self.buttons = buttons;
        if at(3) != 0 {
            send(RELATIVE, WHEEL, at(3));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A keyboard with a mouse in it, and something unknown in between.
    const BOTH: [u8; 9 + 9 + 9 + 7 + 9 + 7 + 9 + 9 + 7] = [
        9, 2, 75, 0, 3, 1, 0, 0xA0, 50, //
        9, 4, 0, 0, 1, 3, 1, 1, 0, 9, 0x21, 0x11, 1, 0, 1, 0x22, 65, 0, 7, 5, 0x81, 3, 8, 0, 10, //
        9, 4, 1, 0, 1, 3, 0, 0, 0, 7, 5, 0x82, 3, 8, 0, 10, //
        9, 4, 2, 0, 1, 3, 1, 2, 0, 9, 0x21, 0x11, 1, 0, 1, 0x22, 52, 0, 7, 5, 0x83, 3, 4, 0, 7,
    ];

    #[test]
    fn finds_what_can_be_used() {
        let (number, found) = interfaces(&BOTH).unwrap();
        assert_eq!(number, 1);
        assert_eq!(found[0], Some(Interface { kind: Kind::Keyboard, number: 0, endpoint: 1, packet: 8, interval: 10 }));
        assert_eq!(found[1], Some(Interface { kind: Kind::Mouse, number: 2, endpoint: 3, packet: 4, interval: 7 }));
        assert_eq!(found[2], None);
    }

    #[test]
    fn strange_descriptions_do_no_harm() {
        for i in 0..BOTH.len() {
            let _ = interfaces(&BOTH[..i]);
            for v in [0, 1, 0x7F, 0xFF] {
                let mut bad = BOTH;
                bad[i] = v;
                let _ = interfaces(&bad);
            }
        }
    }

    fn keys(k: &mut Keyboard, data: &[u8]) -> Vec<(u16, u32)> {
        let mut all = Vec::new();
        k.report(data, |e| all.push((e.code, e.value)));
        all
    }

    #[test]
    fn keys_go_down_and_up() {
        let mut k = Keyboard::default();
        assert_eq!(keys(&mut k, &[2, 0, 4, 0, 0, 0, 0, 0]), [(42, 1), (30, 1)]);
        assert_eq!(keys(&mut k, &[2, 0, 4, 5, 5, 0, 0, 0]), [(48, 1)]);
        assert_eq!(keys(&mut k, &[2, 0, 1, 1, 1, 1, 1, 1]), []);
        assert_eq!(keys(&mut k, &[0, 0, 5, 0, 0, 0, 0, 0]), [(30, 0), (42, 0)]);
        assert_eq!(keys(&mut k, &[0, 0, 0x4F, 0xFE]), [(48, 0), (106, 1)]);
        assert_eq!(keys(&mut k, &[]), [(106, 0)]);
    }

    #[test]
    fn mice_move_and_click() {
        let mut m = Mouse::default();
        let mut all = Vec::new();
        m.report(&[1, 0xFE, 3], |e| all.push((e.event_type, e.code, e.value as i32)));
        m.report(&[1, 0, 0, 0xFF, 9], |e| all.push((e.event_type, e.code, e.value as i32)));
        m.report(&[], |e| all.push((e.event_type, e.code, e.value as i32)));
        assert_eq!(all, [(2, 0, -2), (2, 1, 3), (1, 0x110, 1), (2, 8, -1), (1, 0x110, 0)]);
    }
}
