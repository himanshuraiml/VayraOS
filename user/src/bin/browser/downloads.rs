//! Files that are being saved to Documents/Downloads. `webload` only receives them; the
//! Browser writes, and gives them their name once they are complete.

use alloc::format;
use alloc::string::String;
use new_os_hal::saved;
use vayra_user::files::{self, FileError, FsError};
use vayra_user::load::Loaded;
use vayra_user::trees::{self, Outcome};
use vayra_user::windows::DOWNLOADS;
use vayra_user::*;

/// Is left free, so that other programs can go on.
const LEFT_FREE: u64 = 1 << 20;
/// Between two looks at the free space.
const STEP: u64 = 64 << 10;

const FULL: &str = "there is not enough space on the disk";

pub enum State {
    Running,
    /// With its name.
    Done(String),
    Failed(String),
}

pub struct Download {
    pub pid: u64,
    pub name: String,
    pub state: State,
    /// Until it is complete.
    place: String,
    written: u64,
    length: Option<u64>,
    /// May be written before the free space is looked at again.
    room: u64,
}

/// What may still be written.
fn space() -> u64 {
    files::usage().map_or(0, |u| u.free_blocks * 4096).saturating_sub(LEFT_FREE)
}

impl Download {
    /// `others`: what the running ones still have to write. `Err`: why it cannot be saved.
    pub fn new(pid: u64, name: &str, length: Option<u64>, others: u64) -> Result<Self, String> {
        match files::make_folder(DOWNLOADS) {
            Ok(()) | Err(FileError::Fs(FsError::Exists)) => {}
            Err(e) => return trees::say(DOWNLOADS, Err(e)),
        }
        let name = saved::file_name(name);
        if length.is_some_and(|l| l.saturating_add(others) > space()) {
            return Err(format!("{name}: {FULL}"));
        }
        // Two of the same name may arrive at once.
        let place = trees::free_name(&trees::saving_name(&name), DOWNLOADS);
        trees::say(&name, files::create(&place))?;
        Ok(Self { pid, name, state: State::Running, place, written: 0, length, room: 0 })
    }

    pub fn runs(&self) -> bool {
        matches!(self.state, State::Running)
    }

    /// Something from the program that loads it; `None` if that has ended.
    pub fn receive(&mut self, what: Option<Loaded>) {
        if !self.runs() {
            return;
        }
        let result = match what {
            Some(Loaded::Part(data)) => self.add(&data),
            Some(Loaded::End) => self.finish(),
            Some(Loaded::Failed(why)) => Err(why),
            _ => Err("loading it failed".into()),
        };
        if let Err(why) = result {
            self.stop();
            self.state = State::Failed(why);
        }
    }

    /// What is still to be written, as far as it is known.
    pub fn left(&self) -> u64 {
        if self.runs() { self.length.unwrap_or(0).saturating_sub(self.written) } else { 0 }
    }

    fn add(&mut self, data: &[u8]) -> Outcome {
        let len = data.len() as u64;
        if self.room < len {
            self.room = space().min(STEP.max(len));
            if self.room < len {
                return Err(FULL.into());
            }
        }
        trees::say(&self.name, files::write(&self.place, self.written, data))?;
        self.room -= len;
        self.written += len;
        Ok(())
    }

    fn finish(&mut self) -> Outcome {
        let to = trees::free_name(&self.name, DOWNLOADS);
        trees::say(&self.name, files::rename(&self.place, &to).and_then(|_| files::sync()))?;
        self.state = State::Done(files::file_name(&to).into());
        Ok(())
    }

    /// Ends it, and removes what is there of it.
    pub fn stop(&mut self) {
        if self.runs() {
            let _ = kill(self.pid);
            let _ = files::remove(&self.place);
            self.state = State::Failed("stopped".into());
        }
    }

    /// Bytes written and known total length, if the server reported one.
    pub fn progress(&self) -> Option<(u64, u64)> {
        self.length.filter(|&l| l > 0).map(|l| (self.written.min(l), l))
    }

    /// Completion percent from 0 to 100 when total length is known.
    pub fn percent(&self) -> Option<i32> {
        let (done, all) = self.progress()?;
        Some(((done as u128 * 100 / all as u128) as i32).clamp(0, 100))
    }

    /// Short status line for cards, without repeating the file name.
    pub fn subtitle(&self) -> String {
        match (&self.state, self.length) {
            (State::Running, Some(all)) => format!("{} of {}", ui::size(self.written), ui::size(all)),
            (State::Running, None) => ui::size(self.written),
            (State::Done(_), _) => "Saved in Downloads".into(),
            (State::Failed(why), _) => format!("Not saved: {why}"),
        }
    }

    /// For the user.
    pub fn describe(&self) -> String {
        match (&self.state, self.length) {
            (State::Running, Some(all)) => format!("{}: {} of {}", self.name, ui::size(self.written), ui::size(all)),
            (State::Running, None) => format!("{}: {}", self.name, ui::size(self.written)),
            (State::Done(name), _) => format!("{name} is in Downloads"),
            (State::Failed(why), _) => format!("{} was not saved: {why}", self.name),
        }
    }
}
