//! The console on the serial port. (The Terminal app has its own.)

use new_os_abi::syscall::console::{
    EDIT, EDIT_NEW, EDIT_REDRAW, FOREGROUND, INTERRUPT, READ, READ_SECRET, WRITE,
};
use new_os_hal::console::{Backend, Input, Reading, CLEAR_SCREEN};
use new_os_hal::objects::{Cap, Message};
use new_os_hal::SerialPort;

use crate::proc;
use crate::serial::{self, Serial};

pub struct Console {
    input: Input<Cap>,
}

struct Port;

impl Backend for Port {
    type Reader = Cap;

    fn answer(&mut self, reader: Cap, line: &[u8]) -> bool {
        proc::reply(reader, line.to_vec())
    }

    fn dismiss(&mut self, reader: Cap) {
        proc::drop_cap(reader);
    }

    fn interrupt(&mut self, sender: u32, pid: u32) -> bool {
        proc::kill_all(sender, pid).is_ok()
    }

    fn echo(&mut self, text: &[u8]) {
        let _lock = serial::exclusive();
        let mut serial = Serial;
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
}

impl Console {
    pub fn new() -> Self {
        Self {
            input: Input::new(),
        }
    }

    /// Handles waiting messages and typed characters. Returns `true` if there may be more.
    pub fn poll(&mut self) -> bool {
        while let Some(byte) = serial::read_byte() {
            self.input.key(if byte == b'\r' { b'\n' } else { byte }, &mut Port);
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
            Some((&WRITE, text)) => Port.echo(text),
            Some((&(READ | READ_SECRET), prompt)) => {
                if let Some(reader) = cap.take() {
                    // Nothing can be typed between the two, or a password would be shown.
                    Port.echo(prompt);
                    let secret = message.data[0] == READ_SECRET;
                    let what = if secret { Reading::Secret } else { Reading::Line };
                    self.input.read(reader, what, &mut Port);
                }
            }
            Some((&EDIT, [how, insert @ ..])) => match cap.take() {
                Some(reader) if *how == EDIT_NEW => {
                    self.input.read(reader, Reading::Edit, &mut Port)
                }
                Some(reader) => {
                    self.input.read_on(reader, insert, *how == EDIT_REDRAW, &mut Port)
                }
                None => {}
            },
            Some((&INTERRUPT, _)) => {
                if let Some(watcher) = cap.take() {
                    self.input.watch(watcher, &mut Port);
                }
            }
            Some((&FOREGROUND, pids)) => self.input.set_foreground(message.sender, pids),
            _ => {}
        }
        cap.into_iter().for_each(proc::drop_cap);
    }
}
