//! Playing sound. The server (`soundd`) mixes what all programs play. A program shares one
//! second of memory with it, puts sound in there, and the server takes it out in time.

use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

pub use vayra_media::{Pair, Tags, RATE};
use vayra_media::Source;

use crate::*;

/// To the server; the first byte is the operation.
pub mod request {
    /// Attached: where to answer. The answer is two messages: one with the shared memory,
    /// one with a capability to keep while it is used.
    pub const OPEN: u8 = 1;
    /// There is something new in the memory.
    pub const WAKE: u8 = 2;
    /// How loud everything is, 0 to 100. Only for who may do everything.
    pub const VOLUME: u8 = 3;
    /// Attached: where to answer with a capability that can only play.
    pub const PLAYER: u8 = 4;
}

/// Label of what programs get. Without one, everything is allowed.
pub const PLAYER: u32 = 1;

/// The shared memory: numbers of 64 bits, each of the sound holding two pairs of samples.
pub mod memory {
    /// How many numbers the program has put in since the start, and the server taken out.
    pub const WRITTEN: usize = 0;
    pub const TAKEN: usize = 1;
    /// 1 while it is to be heard.
    pub const PLAYING: usize = 2;
    /// What was put in before this is not wanted any more.
    pub const SKIP: usize = 3;
    pub const SOUND: usize = 8;
    /// One second.
    pub const LEN: usize = 24_000;
}

pub fn set_volume(percent: i32) {
    if let Some(server) = env::sound() {
        let _ = server.send(&[request::VOLUME, percent.clamp(0, 100) as u8]);
    }
}

/// A capability that can only play.
pub fn player() -> Option<Cap> {
    env::request_cap(env::sound()?, &[request::PLAYER], &mut [0; 1]).ok()?.cap
}

const NONE: &str = "sound is not available";

/// What one program plays.
pub struct Output {
    shared: &'static [AtomicU64],
    /// The server notices when this is gone.
    kept: Cap,
    odd: Option<Pair>,
}

impl Output {
    pub fn open() -> Result<Self, String> {
        Self::ask().map_err(|_| NONE.into())
    }

    fn ask() -> Result<Self, SysError> {
        let server = env::sound().ok_or(SysError::Closed)?;
        let both = endpoint()?;
        let (receive, send) = (both.restrict(Rights::READ)?, both.restrict(Rights::WRITE)?);
        both.close()?;
        let sent = server.send_with(&[request::OPEN], send);
        send.close()?;
        let answer = || receive.receive(&mut [0; 1])?.cap.ok_or(SysError::NoMemory);
        let caps = sent.and_then(|_| Ok((answer()?, answer()?)));
        receive.close()?;
        let (memory, kept) = caps?;
        let shared = memory.map(true)?;
        memory.close()?;
        if shared.len() < memory::SOUND + memory::LEN {
            return Err(SysError::Invalid);
        }
        Ok(Self { shared, kept, odd: None })
    }

    /// If the server had to start anew, gives it what was not heard yet. Must be called now
    /// and then.
    pub fn look_after(&mut self) {
        if self.kept.try_send(&[]) != Err(SysError::Closed) {
            return;
        }
        let Ok(new) = Self::ask() else { return };
        let skip = self.get(memory::SKIP);
        let at = |i: u64| memory::SOUND + i as usize % memory::LEN;
        let first = self.get(memory::TAKEN).max(skip);
        let count = self.get(memory::WRITTEN).saturating_sub(first).min(memory::LEN as u64);
        for i in 0..count {
            new.shared[at(i)].store(self.shared[at(first + i)].load(Ordering::Relaxed), Ordering::Relaxed);
        }
        new.set(memory::WRITTEN, count);
        new.set(memory::PLAYING, self.get(memory::PLAYING));
        self.close();
        *self = Self { odd: self.odd.take(), ..new };
        self.wake();
    }

    fn get(&self, what: usize) -> u64 {
        self.shared[what].load(Ordering::Acquire)
    }

    fn set(&self, what: usize, to: u64) {
        self.shared[what].store(to, Ordering::Release);
    }

    /// Tells the server to look again.
    fn wake(&self) {
        if let Some(server) = env::sound() {
            let _ = server.try_send(&[request::WAKE]);
        }
    }

    pub fn play(&mut self, on: bool) {
        self.set(memory::PLAYING, on as u64);
        self.wake();
    }

    /// Pairs that were put in but not taken out yet.
    pub fn waiting(&self) -> usize {
        let taken = self.get(memory::TAKEN).max(self.get(memory::SKIP));
        (self.get(memory::WRITTEN).saturating_sub(taken) as usize).min(memory::LEN) * 2
    }

    /// Pairs that fit in now.
    pub fn room(&self) -> usize {
        // What is skipped has room only once the server has seen that.
        let used = self.get(memory::WRITTEN).saturating_sub(self.get(memory::TAKEN)) as usize;
        memory::LEN.saturating_sub(used) * 2
    }

    /// Forgets what was not heard yet.
    pub fn clear(&mut self) {
        self.odd = None;
        self.set(memory::SKIP, self.get(memory::WRITTEN));
        self.wake();
    }

    /// Adds sound, no more than there is [`Self::room`] for.
    pub fn write(&mut self, sound: &[Pair]) {
        let mut at = self.get(memory::WRITTEN);
        let mut pairs = self.odd.take().into_iter().chain(sound.iter().copied());
        while let Some(a) = pairs.next() {
            let Some(b) = pairs.next() else {
                self.odd = Some(a);
                break;
            };
            let [a, b] = [a, b].map(|p| (p[0] as u16 as u64) | (p[1] as u16 as u64) << 16);
            self.shared[memory::SOUND + at as usize % memory::LEN].store(a | b << 32, Ordering::Relaxed);
            at += 1;
        }
        self.set(memory::WRITTEN, at);
        self.wake();
    }
}

pub struct File {
    path: String,
    size: u64,
}

impl File {
    pub fn open(path: &str) -> Result<Self, String> {
        let stat = trees::say(path, files::stat(path))?;
        if stat.kind != files::Kind::File {
            return Err(alloc::format!("{path}: is a folder"));
        }
        Ok(Self { path: path.into(), size: stat.size })
    }
}

impl Source for File {
    fn size(&self) -> u64 {
        self.size
    }

    fn read(&mut self, at: u64) -> Result<Vec<u8>, String> {
        trees::say(&self.path, files::read(&self.path, at))
    }
}

/// What a file says about its music.
pub fn tags(path: &str) -> Tags {
    let Ok(stat) = files::stat(path) else { return Tags::default() };
    vayra_media::tags(&mut File { path: path.into(), size: stat.size })
}

/// Plays a file. [`Self::fill`] must be called several times a second.
pub struct Player<S = File> {
    output: Output,
    sound: vayra_media::Sound<S>,
    /// Read, but there was no room for it.
    ready: Vec<Pair>,
    /// What the server got last, as it was before it was made quieter.
    sent: VecDeque<Pair>,
    /// Of 256.
    volume: i32,
    ended: bool,
    playing: bool,
}

/// Longest time [`Player::fill`] takes, so that a window still reacts.
const FILL_MS: u64 = 50;

impl Player {
    pub fn open(path: &str) -> Result<Self, String> {
        let sound = vayra_media::Sound::open_with(File::open(path)?, &opus::start).map_err(|e| alloc::format!("{path}: {e}"))?;
        Self::of(sound)
    }
}

impl<S: Source> Player<S> {
    pub fn of(sound: vayra_media::Sound<S>) -> Result<Self, String> {
        Ok(Self { output: Output::open()?, sound, ready: Vec::new(), sent: VecDeque::new(), volume: 256, ended: false, playing: false })
    }

    /// 0 to 100.
    pub fn set_volume(&mut self, percent: u8) -> Result<(), String> {
        let volume = percent.min(100) as i32 * 256 / 100;
        if volume == self.volume {
            return Ok(());
        }
        self.volume = volume;
        // What is not heard yet is given to the server again.
        let waiting = self.output.waiting().min(self.sent.len());
        self.output.clear();
        let mut again: Vec<Pair> = self.sent.drain(self.sent.len() - waiting..).collect();
        again.append(&mut self.ready);
        self.ready = again;
        self.sent.clear();
        self.fill().map(drop)
    }

    pub fn playing(&self) -> bool {
        self.playing
    }

    pub fn play(&mut self, on: bool) -> Result<(), String> {
        if on {
            self.fill()?;
        }
        self.playing = on;
        self.output.play(on);
        Ok(())
    }

    /// Reads on in the file. `false` once everything was heard.
    pub fn fill(&mut self) -> Result<bool, String> {
        self.output.look_after();
        let until = time_ms() + FILL_MS;
        while time_ms() < until {
            let count = self.output.room().saturating_sub(1).min(self.ready.len());
            if count > 0 {
                let volume = self.volume;
                if volume == 256 {
                    self.output.write(&self.ready[..count]);
                } else {
                    let quiet: Vec<Pair> = self.ready[..count].iter().map(|p| p.map(|s| (s as i32 * volume / 256) as i16)).collect();
                    self.output.write(&quiet);
                }
                self.sent.extend(&self.ready[..count]);
                let old = self.sent.len().saturating_sub(memory::LEN * 2);
                self.sent.drain(..old);
                self.ready.drain(..count);
            }
            if !self.ready.is_empty() || self.ended {
                break;
            }
            self.ended = !self.sound.read(&mut self.ready)?;
            if self.ready.is_empty() && self.sound.waits() {
                break;
            }
        }
        Ok(!self.ended || !self.ready.is_empty() || self.output.waiting() > 0)
    }

    /// What is heard now, in seconds.
    pub fn position(&self) -> u64 {
        self.position_ms() / 1000
    }

    pub fn position_ms(&self) -> u64 {
        let ahead = self.ready.len() + self.output.waiting();
        self.sound.position().saturating_sub(ahead as u64) * 1000 / RATE as u64
    }

    pub fn length(&self) -> Option<u64> {
        self.length_ms().map(|l| l / 1000)
    }

    pub fn length_ms(&self) -> Option<u64> {
        self.sound.length().map(|l| l.saturating_mul(1000) / RATE as u64)
    }

    pub fn seek(&mut self, seconds: u64) -> Result<(), String> {
        self.seek_ms(seconds.saturating_mul(1000))
    }

    pub fn seek_ms(&mut self, ms: u64) -> Result<(), String> {
        self.output.clear();
        self.ready.clear();
        self.sent.clear();
        self.ended = false;
        self.sound.seek(ms.saturating_mul(RATE as u64) / 1000);
        self.fill().map(drop)
    }
}

impl<S> Drop for Player<S> {
    fn drop(&mut self) {
        self.output.play(false);
        self.output.close();
    }
}

impl Output {
    fn close(&mut self) {
        let _ = self.kept.close();
        let _ = unsafe { unmap(self.shared.as_ptr() as *mut u8) };
        self.shared = &[];
    }
}

/// Whether a file can probably be played, by its name.
pub fn is_sound(name: &str) -> bool {
    let end = name.rsplit('.').next().unwrap_or("");
    ["mp3", "m4a", "m4b", "aac", "flac", "ogg", "opus", "wav"].iter().any(|e| end.eq_ignore_ascii_case(e))
}
