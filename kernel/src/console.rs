//! The text console: programs write to it and read lines from it. It is shown in the
//! Terminal window and on the serial port at the same time.

use alloc::collections::VecDeque;
use alloc::vec::Vec;

use new_os_abi::syscall::console::{FOREGROUND, READ, WRITE};
use new_os_hal::objects::{Cap, Message};
use new_os_hal::SerialPort;

use crate::proc;
use crate::serial::{self, Pl011Serial};

pub const CTRL_C: u8 = 3;
pub const CTRL_D: u8 = 4;
const BACKSPACE: u8 = 8;
const DELETE: u8 = 127;
const CLEAR_SCREEN: u8 = 12;

/// Lines kept for scrolling back.
const MAX_LINES: usize = 400;
const MAX_LINE: usize = 512;
const MAX_READERS: usize = 8;
/// Lines typed ahead of the program that will read them.
const MAX_TYPED: usize = 16;

pub struct Console {
    /// The last one is still being written.
    lines: VecDeque<Vec<u8>>,
    /// The part of the last line the user is typing.
    edit: Vec<u8>,
    typed: VecDeque<Vec<u8>>,
    readers: VecDeque<Cap>,
    /// `(parent, pid)` ended by Ctrl-C.
    foreground: Option<(u32, u32)>,
    pub changed: bool,
}

impl Console {
    pub fn new() -> Self {
        Self {
            lines: VecDeque::from([Vec::new()]),
            edit: Vec::new(),
            typed: VecDeque::new(),
            readers: VecDeque::new(),
            foreground: None,
            changed: false,
        }
    }

    /// Handles waiting messages and serial input. Returns `true` if there may be more.
    pub fn poll(&mut self) -> bool {
        while let Some(byte) = serial::read_byte() {
            self.key(if byte == b'\r' { b'\n' } else { byte });
        }
        for _ in 0..32 {
            match proc::console_receive() {
                Some(message) => self.handle(message),
                None => return false,
            }
        }
        true
    }

    fn handle(&mut self, message: Message) {
        let mut cap = message.cap;
        match message.data.split_first() {
            Some((&WRITE, text)) => self.print(text),
            Some((&READ, _)) if self.readers.len() < MAX_READERS => {
                self.readers.extend(cap.take());
                self.deliver();
            }
            Some((&FOREGROUND, pid)) => {
                let pid = pid.try_into().map(u32::from_le_bytes);
                self.foreground = pid.ok().map(|pid| (message.sender, pid));
            }
            _ => {}
        }
        // Unused capabilities are dropped, which tells a waiting reader to give up.
        cap.into_iter().for_each(proc::drop_cap);
    }

    /// A key press from the keyboard or the serial port.
    pub fn key(&mut self, key: u8) {
        match key {
            CTRL_C => {
                self.edit.clear();
                self.typed.clear();
                self.print(b"^C\n");
                match self.foreground.take() {
                    Some((parent, pid)) if proc::kill(parent, pid).is_ok() => {}
                    // Nothing to end: let the shell show a fresh prompt.
                    _ => self.enter(b"\n".to_vec()),
                }
            }
            CTRL_D if self.edit.is_empty() => self.enter(Vec::new()),
            BACKSPACE | DELETE => {
                if self.edit.pop().is_some() {
                    self.lines.back_mut().map(Vec::pop);
                    self.log(b"\x08 \x08");
                    self.changed = true;
                }
            }
            b'\n' => {
                self.print(b"\n");
                let mut line = core::mem::take(&mut self.edit);
                line.push(b'\n');
                self.enter(line);
            }
            b' '..=b'~' if self.edit.len() < MAX_LINE / 2 => {
                self.edit.push(key);
                self.print(&[key]);
            }
            _ => {}
        }
    }

    fn enter(&mut self, line: Vec<u8>) {
        if self.typed.len() < MAX_TYPED {
            self.typed.push_back(line);
        }
        self.deliver();
    }

    fn deliver(&mut self) {
        while !self.typed.is_empty() {
            let Some(reader) = self.readers.pop_front() else { return };
            let line = self.typed.pop_front().expect("checked");
            // The reader may have ended meanwhile; then the next one gets the line.
            if !proc::reply(reader, line.clone()) {
                self.typed.push_front(line);
            }
        }
    }

    fn log(&self, text: &[u8]) {
        let _lock = serial::exclusive();
        let mut serial = Pl011Serial::attach();
        for &b in text {
            match b {
                b'\n' => serial.write_byte(b'\r'),
                CLEAR_SCREEN => {
                    b"\x1b[2J\x1b[H".iter().for_each(|b| serial.write_byte(*b));
                    continue;
                }
                _ => {}
            }
            serial.write_byte(b);
        }
    }

    fn print(&mut self, text: &[u8]) {
        self.log(text);
        self.changed = true;
        for &b in text {
            match b {
                b'\n' => self.new_line(),
                b'\t' => {
                    let column = self.lines.back().map_or(0, Vec::len);
                    (column..(column / 8 + 1) * 8).for_each(|_| self.put(b' '));
                }
                CLEAR_SCREEN => {
                    self.lines.clear();
                    self.lines.push_back(Vec::new());
                }
                b'\r' => {}
                _ => self.put(b),
            }
        }
    }

    fn put(&mut self, b: u8) {
        if self.lines.back().map_or(0, Vec::len) >= MAX_LINE {
            self.new_line();
        }
        if let Some(line) = self.lines.back_mut() {
            line.push(b);
        }
    }

    fn new_line(&mut self) {
        if self.lines.len() == MAX_LINES {
            self.lines.pop_front();
        }
        self.lines.push_back(Vec::new());
    }

    /// Calls `f(row, text, is_last)` for the rows of a window of the given size, wrapping
    /// long lines. `scroll` counts rows hidden below; the amount really used is returned.
    pub fn rows(
        &self,
        columns: usize,
        height: usize,
        scroll: usize,
        mut f: impl FnMut(usize, &[u8], bool),
    ) -> usize {
        let count = |line: &Vec<u8>| line.len() / columns + 1;
        let total: usize = self.lines.iter().map(count).sum();
        let scroll = scroll.min(total.saturating_sub(height));
        let first = total.saturating_sub(height + scroll);
        let mut row = 0;
        for line in &self.lines {
            for part in 0..count(line) {
                if (first..first + height).contains(&row) {
                    let end = line.len().min((part + 1) * columns);
                    f(row - first, &line[part * columns..end], row + 1 == total);
                }
                row += 1;
            }
        }
        scroll
    }
}
