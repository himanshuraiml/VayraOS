//! Turns what old keyboards and mice of PCs send (PS/2) into the events that VirtIO
//! devices send, which are those of Linux.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Event {
    pub event_type: u16,
    pub code: u16,
    pub value: u32,
}

const KEY: u16 = 1;
const RELATIVE: u16 = 2;
const X: u16 = 0;
const Y: u16 = 1;
const WHEEL: u16 = 8;
const LEFT_BUTTON: u16 = 0x110;

const MAX_WAITING: usize = 256;
/// After such a pause a new message of the mouse begins, whatever was lost before.
const PAUSE_NS: u64 = 100_000_000;

/// Keys that a second byte tells apart from older ones.
const EXTENDED: [(u8, u16); 26] = [
    (0x10, 165), (0x19, 163), (0x1C, 96), (0x1D, 97), (0x20, 113), (0x22, 164), (0x2E, 114), (0x30, 115),
    (0x35, 98), (0x37, 99), (0x38, 100), (0x47, 102), (0x48, 103), (0x49, 104), (0x4B, 105), (0x4D, 106),
    (0x4F, 107), (0x50, 108), (0x51, 109), (0x52, 110), (0x53, 111), (0x5B, 125), (0x5C, 126), (0x5D, 127),
    (0x5E, 116), (0x5F, 142),
];

pub struct Decoder {
    extended: bool,
    /// Bytes of the Pause key that are still to come.
    skip: u8,
    packet: [u8; 4],
    len: usize,
    last_byte: u64,
    has_wheel: bool,
    buttons: u8,
    waiting: [Event; MAX_WAITING],
    first: usize,
    count: usize,
}

impl Decoder {
    pub const fn new() -> Self {
        Self {
            extended: false,
            skip: 0,
            packet: [0; 4],
            len: 0,
            last_byte: 0,
            has_wheel: false,
            buttons: 0,
            waiting: [Event { event_type: 0, code: 0, value: 0 }; MAX_WAITING],
            first: 0,
            count: 0,
        }
    }

    pub fn set_wheel(&mut self, has: bool) {
        self.has_wheel = has;
    }

    fn add(&mut self, event_type: u16, code: u16, value: i32) {
        if self.count < MAX_WAITING {
            self.waiting[(self.first + self.count) % MAX_WAITING] = Event { event_type, code, value: value as u32 };
            self.count += 1;
        }
    }

    pub fn next(&mut self) -> Option<Event> {
        let event = self.waiting[self.first];
        self.count = self.count.checked_sub(1)?;
        self.first = (self.first + 1) % MAX_WAITING;
        Some(event)
    }

    pub fn keyboard(&mut self, byte: u8) {
        if self.skip > 0 {
            self.skip -= 1;
            return;
        }
        match byte {
            0xE0 => return self.extended = true,
            0xE1 => return self.skip = 5,
            _ => {}
        }
        let (key, down) = (byte & 0x7F, byte & 0x80 == 0);
        let code = match core::mem::take(&mut self.extended) {
            true => EXTENDED.iter().find(|e| e.0 == key).map_or(0, |e| e.1),
            // The others have had their numbers ever since.
            false if key <= 0x58 => key as u16,
            false => 0,
        };
        if code != 0 {
            self.add(KEY, code, down as i32);
        }
    }

    /// `now`: in nanoseconds.
    pub fn mouse(&mut self, byte: u8, now: u64) {
        if now.saturating_sub(self.last_byte) > PAUSE_NS {
            self.len = 0;
        }
        self.last_byte = now;
        // This bit is always set in the first byte: otherwise this is not the first.
        if self.len == 0 && byte & 1 << 3 == 0 {
            return;
        }
        self.packet[self.len] = byte;
        self.len += 1;
        if self.len < if self.has_wheel { 4 } else { 3 } {
            return;
        }
        self.len = 0;
        let [state, x, y, wheel] = self.packet;
        // Too fast to be counted: the numbers mean nothing.
        if state & 0b1100_0000 == 0 {
            let x = x as i32 - ((state as i32) << 4 & 0x100);
            let y = y as i32 - ((state as i32) << 3 & 0x100);
            if x != 0 {
                self.add(RELATIVE, X, x);
            }
            if y != 0 {
                self.add(RELATIVE, Y, -y);
            }
        }
        let changed = (state ^ self.buttons) & 0b111;
        self.buttons = state & 0b111;
        for n in 0..3 {
            if changed & 1 << n != 0 {
                self.add(KEY, LEFT_BUTTON + n, (state >> n & 1) as i32);
            }
        }
        if self.has_wheel && wheel & 15 != 0 {
            let turned = ((wheel << 4) as i8 >> 4) as i32;
            self.add(RELATIVE, WHEEL, -turned);
        }
    }
}

impl Default for Decoder {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn events(d: &mut Decoder) -> Vec<(u16, u16, i32)> {
        core::iter::from_fn(|| d.next()).map(|e| (e.event_type, e.code, e.value as i32)).collect()
    }

    #[test]
    fn keys() {
        let mut d = Decoder::new();
        // A; arrow up with the shift that old keyboards add; Pause; right Ctrl.
        for b in [0x1E, 0x9E, 0xE0, 0x2A, 0xE0, 0x48, 0xE0, 0xC8, 0xE1, 0x1D, 0x45, 0xE1, 0x9D, 0xC5, 0xE0, 0x1D] {
            d.keyboard(b);
        }
        assert_eq!(events(&mut d), [(1, 30, 1), (1, 30, 0), (1, 103, 1), (1, 103, 0), (1, 97, 1)]);
        (0..1000).for_each(|_| d.keyboard(0x1E));
        assert_eq!(events(&mut d).len(), MAX_WAITING);
    }

    #[test]
    fn mouse() {
        let mut d = Decoder::new();
        for b in [0x00, 0x09, 5, 0, 0x38, 0xFF, 0xFE] {
            d.mouse(b, 0);
        }
        assert_eq!(events(&mut d), [(2, 0, 5), (1, 0x110, 1), (2, 0, -1), (2, 1, 2), (1, 0x110, 0)]);
        d.set_wheel(true);
        // Half a message, then a pause: the next one counts from its start.
        for (b, at) in [(0x08, 0), (1, 0), (0x08, PAUSE_NS * 2), (0, PAUSE_NS * 2), (0, PAUSE_NS * 2), (0x0F, PAUSE_NS * 2)] {
            d.mouse(b, at);
        }
        assert_eq!(events(&mut d), [(2, 8, 1)]);
    }
}
