//! The sound server: mixes what programs play and keeps the sound device supplied. The
//! device is off, and this program asleep, while nobody plays.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

use vayra_user::sound::{memory, request, PLAYER};
use vayra_user::*;

entry!(main);

/// Each needs a capability, and this program can hold 64.
const MAX_STREAMS: usize = 16;
/// Of one program.
const MAX_OWN: usize = 4;
/// Pairs of samples in what the device takes at once.
const PART: usize = SOUND_PART / 4;
/// The device stays on for a while in case more follows.
const OFF_AFTER_MS: u64 = 300;

/// What one program plays.
struct Stream {
    owner: u64,
    shared: &'static [AtomicU64],
    /// Closed once the program does not need this any more.
    alive: Cap,
    /// How loud it was at the end of the last part.
    gain: f32,
}

struct Server {
    device: Cap,
    streams: Vec<Stream>,
    /// How loud everything is, from 0 to 1.
    volume: f32,
}

fn main(_: u64) -> u32 {
    let (Some(device), Some(ready)) = (env::sound_device(), env::ready()) else { return 1 };
    match run(device, ready) {
        Ok(never) => never,
        Err(e) => {
            eprintln!("soundd: {e:?}");
            1
        }
    }
}

fn run(device: Cap, ready: Cap) -> Result<u32, SysError> {
    let clients = env::inbox().ok_or(SysError::Denied)?;
    ready.send(&[])?;
    let mut server = Server { device, streams: Vec::new(), volume: 0.25 };
    // What the device had no room for yet.
    let mut part: Option<[u8; SOUND_PART]> = None;
    let mut on = false;
    let mut last = 0;
    let mut buf = [0; 16];
    loop {
        part = part.or_else(|| server.mix());
        if let Some(sound) = &part {
            match server.device.play_sound(sound) {
                Err(SysError::WouldBlock) => {}
                _ => {
                    part = None;
                    (on, last) = (true, time_ms());
                    continue;
                }
            }
        } else if on && time_ms() - last > OFF_AFTER_MS {
            on = server.device.play_sound(&[]).is_err();
        }
        let wait = match (&part, on) {
            (Some(_), _) => 5,
            (None, true) => 20,
            (None, false) => 0, // For as long as it takes.
        };
        match clients.receive_within(&mut buf, wait) {
            Ok(r) => {
                server.request(&buf[..r.len.min(16)], r.cap, r.label, r.sender, clients);
                if let Some(cap) = r.cap {
                    let _ = cap.close();
                }
            }
            Err(SysError::TimedOut) => {}
            Err(e) => return Err(e),
        }
    }
}

impl Server {
    fn request(&mut self, m: &[u8], cap: Option<Cap>, label: u32, sender: u64, clients: Cap) {
        match (m, cap) {
            ([request::OPEN], Some(answer)) => {
                let _ = self.open(answer, sender);
            }
            ([request::VOLUME, percent], _) if label != PLAYER => {
                // Loudness is felt like this, not in equal steps.
                let part = (*percent).min(100) as f32 / 100.0;
                self.volume = part * part;
                services::keep(m, None);
            }
            ([request::PLAYER], Some(answer)) => {
                if let Ok(cap) = clients.label(PLAYER) {
                    let _ = answer.try_send_with(&[0], cap);
                    let _ = cap.close();
                }
            }
            _ => {} // `WAKE`: looking again is all it takes.
        }
    }

    fn open(&mut self, answer: Cap, owner: u64) -> Result<(), SysError> {
        self.remove_ended();
        let own = self.streams.iter().filter(|s| s.owner == owner).count();
        if self.streams.len() >= MAX_STREAMS || own >= MAX_OWN {
            return Err(SysError::NoMemory);
        }
        // Closed at the end, whatever fails.
        let mut used = Vec::new();
        let mut keep = |cap: Cap| {
            used.push(cap);
            cap
        };
        let mut open = || {
            let memory = keep(shared_memory((memory::SOUND + memory::LEN) * 8)?);
            let both = keep(endpoint()?);
            let theirs = keep(both.restrict(Rights::WRITE)?);
            let alive = both.restrict(Rights::READ)?;
            let shared = memory.map(true).inspect_err(|_| {
                let _ = alive.close();
            })?;
            // If the program is gone already, that is noticed later like any other end.
            self.streams.push(Stream { owner, shared, alive, gain: 0.0 });
            answer.try_send_with(&[0], memory)?;
            answer.try_send_with(&[0], theirs)
        };
        let result = open();
        for cap in used {
            let _ = cap.close();
        }
        result
    }

    fn remove_ended(&mut self) {
        self.streams.retain(|s| {
            // Programs send something to see whether this server still runs.
            let look = || receive_any(s.alive, s.alive, &mut [0; 1], Wait::Never);
            let gone = loop {
                match look() {
                    Ok(_) => {}
                    Err(e) => break e == SysError::Closed,
                }
            };
            if gone {
                let _ = s.alive.close();
                let _ = unsafe { unmap(s.shared.as_ptr() as *mut u8) };
            }
            !gone
        });
    }

    /// The next part, unless there is nothing to hear.
    fn mix(&mut self) -> Option<[u8; SOUND_PART]> {
        let mut sum = [[0.0f32; 2]; PART];
        let mut any = false;
        // What a program that was closed left behind is not played.
        if self.streams.iter().any(|s| s.shared[memory::PLAYING].load(Ordering::Relaxed) != 0) {
            self.remove_ended();
        }
        for s in &mut self.streams {
            any |= s.add_to(&mut sum, self.volume);
        }
        let mut out = [0; SOUND_PART];
        for (o, v) in out.chunks_exact_mut(2).zip(sum.iter().flatten()) {
            // Too large values become the largest one.
            o.copy_from_slice(&(*v as i16).to_le_bytes());
        }
        any.then_some(out)
    }
}

impl Stream {
    /// `false` if it has nothing to hear. The program can write anything into the memory at
    /// any time, so every number is checked.
    fn add_to(&mut self, sum: &mut [[f32; 2]; PART], volume: f32) -> bool {
        let get = |what: usize| self.shared[what].load(Ordering::Acquire);
        let (written, before) = (get(memory::WRITTEN), get(memory::TAKEN));
        let mut taken = before;
        let skip = get(memory::SKIP);
        if (taken..=written).contains(&skip) {
            taken = skip;
        }
        let there = written.checked_sub(taken).filter(|n| *n <= memory::LEN as u64).unwrap_or(0);
        let wanted = if get(memory::PLAYING) == 1 { volume } else { 0.0 };
        let count = match get(memory::PLAYING) == 1 || self.gain > 0.0 {
            true => (there as usize).min(PART / 2),
            false => 0,
        };
        // Changes are spread over the whole part, else they click.
        let step = (wanted - self.gain) / PART as f32;
        for i in 0..count {
            let two = self.shared[memory::SOUND + taken.wrapping_add(i as u64) as usize % memory::LEN].load(Ordering::Relaxed);
            for j in 0..2 {
                let gain = self.gain + step * (i * 2 + j) as f32;
                let pair = (two >> (32 * j)) as u32;
                let out = &mut sum[i * 2 + j];
                out[0] += pair as i16 as f32 * gain;
                out[1] += (pair >> 16) as i16 as f32 * gain;
            }
        }
        self.gain = wanted;
        let taken = taken.wrapping_add(count as u64);
        if taken != before {
            self.shared[memory::TAKEN].store(taken, Ordering::Release);
        }
        count > 0
    }
}
