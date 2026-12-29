//! `unrar`: reads a `rar` archive for another program (see `vayra_user::unrar`). It has no access
//! to files, windows or the network.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;

use vayra_archive::{Entry, Sink, Source};
use vayra_user::scripts::{read_bytes, send_bytes};
use vayra_user::unrar::{answer, report, PART};
use vayra_user::*;

entry!(main);

/// Small parts are collected.
const ENOUGH: usize = 64 << 10;

#[derive(Clone, Copy)]
struct Asker {
    to: Cap,
    from: Cap,
}

impl Asker {
    fn tell(&self, what: u8, content: &[u8]) -> Result<(), String> {
        send_bytes(self.to, what, content, true).map_err(|_| String::new())
    }

    fn ask(&self, what: u8, content: &[u8], answer: u8) -> Result<Vec<u8>, String> {
        self.tell(what, content)?;
        let mut buf = [0; MAX_MESSAGE];
        let received = self.from.receive(&mut buf).map_err(|_| String::new())?;
        let read = read_bytes(&buf[..received.len], received.cap);
        if let Some(cap) = received.cap {
            let _ = cap.close();
        }
        read.filter(|r| r.0 == answer).map(|r| r.1).ok_or_else(|| "there is not enough memory".into())
    }
}

struct Archive(Asker, u64);

impl Source for Archive {
    fn size(&self) -> u64 {
        self.1
    }

    fn read(&mut self, at: u64) -> Result<Vec<u8>, String> {
        self.0.ask(report::READ, &at.to_le_bytes(), answer::BYTES)
    }
}

struct Content(Asker, Vec<u8>);

impl Content {
    fn flush(&mut self) -> Result<(), String> {
        for part in self.1.chunks(PART) {
            self.0.tell(report::DATA, part)?;
        }
        self.1.clear();
        Ok(())
    }
}

impl Sink for Content {
    fn begin(&mut self, entry: &Entry) -> Result<bool, String> {
        let text = [&entry.size.to_le_bytes()[..], &[entry.is_folder as u8], entry.name.as_bytes()].concat();
        Ok(self.0.ask(report::ENTRY, &text, answer::WANTED)? == [1])
    }

    fn data(&mut self, part: &[u8]) -> Result<(), String> {
        self.1.extend_from_slice(part);
        if self.1.len() < ENOUGH { Ok(()) } else { self.flush() }
    }

    fn end(&mut self) -> Result<(), String> {
        self.flush()?;
        self.0.tell(report::END, &[])
    }
}

fn main(_: u64) -> u32 {
    let (Some(to), Some(from)) = (env::console(), env::inbox()) else { return 1 };
    let Some(size) = env::args().get(1).and_then(|s| s.parse().ok()) else { return 1 };
    let asker = Asker { to, from };
    let told = match vayra_rar::read(&mut Archive(asker, size), &mut Content(asker, Vec::new())) {
        Ok(()) => asker.tell(report::DONE, &[]),
        Err(why) => asker.tell(report::FAILED, why.as_bytes()),
    };
    told.is_err() as u32
}
