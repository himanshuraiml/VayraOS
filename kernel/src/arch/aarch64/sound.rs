//! VirtIO sound card. Only plays; the sound server (`soundd`) mixes what programs send.
//! The format never changes: 48 kHz, two channels, 16 bits, in parts of 20 ms.

use core::ptr::{addr_of, addr_of_mut, read_volatile, write_volatile};

use new_os_abi::syscall::SOUND_PART;

use crate::lock::IrqLock;
use super::virtio::{self, VIRTQ_DESC_F_WRITE};
use super::virtqueue::SplitVirtqueue;

const QUEUE: usize = 32;
const CONTROL: u32 = 0;
const PLAY: u32 = 2;
const DESC_F_NEXT: u16 = 1;
/// The device need not interrupt after using a buffer: `soundd` looks by itself.
const NO_INTERRUPT: u16 = 1;

const PCM_INFO: u32 = 0x100;
const SET_PARAMS: u32 = 0x101;
const PREPARE: u32 = 0x102;
const START: u32 = 0x104;
const STOP: u32 = 0x105;
const OK: u32 = 0x8000;
const FORMAT_S16: u8 = 5;
const RATE_48000: u8 = 7;

/// 120 ms: enough if `soundd` has to wait for a processor, and not yet a delay one hears.
const PARTS: usize = 6;
const STREAMS: usize = 8;
const INFO: usize = 32;

static mut QUEUES: [SplitVirtqueue<QUEUE>; 4] = [const { SplitVirtqueue::new() }; 4];

#[repr(C)]
struct Part {
    stream: u32,
    sound: [u8; SOUND_PART],
    status: [u32; 2],
}

static mut PLAYING: [Part; PARTS] =
    [const { Part { stream: 0, sound: [0; SOUND_PART], status: [0; 2] } }; PARTS];

/// Requests to the device, two so that one can still be on its way.
#[repr(C)]
struct Request {
    words: [u32; 6],
    answer: [u8; 4 + STREAMS * INFO],
}

static mut REQUESTS: [Request; 2] = [const { Request { words: [0; 6], answer: [0; 4 + STREAMS * INFO] } }; 2];

pub struct Sound {
    base: usize,
    stream: u32,
    last_played: u16,
    last_answer: u16,
    /// Bit set: the part is free.
    free: u32,
    free_requests: u32,
    running: bool,
}

static SOUND: IrqLock<Option<Sound>> = IrqLock::new(None);

/// Starts the device. Must be called once. `false` if it cannot play.
///
/// # Safety
/// `base` must be a sound device found by `virtio::scan`.
pub unsafe fn start(base: usize) -> bool {
    let queues: [*const SplitVirtqueue<QUEUE>; 4] = core::array::from_fn(|i| addr_of!(QUEUES[i]));
    if !virtio::start(base, 0, &queues) {
        return false;
    }
    let mut s = Sound {
        base,
        stream: 0,
        last_played: 0,
        last_answer: 0,
        free: (1 << PARTS) - 1,
        free_requests: 0b11,
        running: false,
    };
    // Configuration: number of jacks, then of streams.
    let count = read_volatile((base + virtio::REG_CONFIG + 4) as *const u32).min(STREAMS as u32);
    if !s.ask(&[PCM_INFO, 0, count, INFO as u32], count as usize * INFO) {
        return false;
    }
    let infos = addr_of!(REQUESTS[0].answer).cast::<u8>().add(4);
    let usable = |i: &u32| {
        let info = infos.add(*i as usize * INFO);
        let wide = |at: usize| info.add(at).cast::<u64>().read_unaligned();
        let is_output = info.add(24).read() == 0;
        let channels = info.add(25).read()..=info.add(26).read();
        is_output && channels.contains(&2) && wide(8) >> FORMAT_S16 & 1 != 0 && wide(16) >> RATE_48000 & 1 != 0
    };
    let Some(stream) = (0..count).find(usable) else { return false };
    s.stream = stream;
    let part = SOUND_PART as u32;
    let format = u32::from_le_bytes([2, FORMAT_S16, RATE_48000, 0]);
    if !s.ask(&[SET_PARAMS, stream, part * PARTS as u32, part, 0, format], 0) || !s.ask(&[PREPARE, stream], 0) {
        return false;
    }
    for i in [CONTROL, PLAY] {
        write_volatile(addr_of_mut!(QUEUES[i as usize].avail.flags), NO_INTERRUPT);
    }
    *SOUND.lock() = Some(s);
    true
}

impl Sound {
    /// Sends a request with room for `more` bytes after the status in the answer.
    unsafe fn submit(&mut self, i: usize, words: &[u32], more: usize) {
        let request = addr_of_mut!(REQUESTS[i]);
        (&mut (*request).words)[..words.len()].copy_from_slice(words);
        write_volatile(addr_of_mut!((*request).answer).cast::<u32>(), 0);
        let at = i * 2;
        chain(CONTROL, at, addr_of!((*request).words) as u64, words.len() * 4, false);
        chain(CONTROL, at + 1, addr_of!((*request).answer) as u64, 4 + more, true);
        self.free_requests &= !(1 << i);
        virtio::offer(self.base, CONTROL, addr_of_mut!(QUEUES[CONTROL as usize]), at);
    }

    /// Sends a request and waits for the answer. Only while the system starts.
    unsafe fn ask(&mut self, words: &[u32], more: usize) -> bool {
        self.submit(0, words, more);
        let queue = addr_of!(QUEUES[CONTROL as usize]);
        if !virtio::wait_used(self.base, addr_of!((*queue).used.idx), self.last_answer) {
            return false;
        }
        self.collect();
        read_volatile(addr_of!(REQUESTS[0].answer).cast::<u32>()) == OK
    }

    unsafe fn collect(&mut self) {
        while let Some((id, _)) = virtio::take_used(addr_of!(QUEUES[CONTROL as usize]), &mut self.last_answer) {
            self.free_requests |= 1 << (id / 2 % 2);
        }
        while let Some((id, _)) = virtio::take_used(addr_of!(QUEUES[PLAY as usize]), &mut self.last_played) {
            self.free |= 1 << (id / 4 % PARTS);
        }
    }

    /// Starts or stops the stream. `false` if the device is busy with earlier requests.
    unsafe fn run(&mut self, on: bool) -> bool {
        if self.running != on {
            if self.free_requests == 0 {
                return false;
            }
            let i = self.free_requests.trailing_zeros() as usize;
            self.submit(i, &[if on { START } else { STOP }, self.stream], 0);
            self.running = on;
        }
        true
    }
}

/// Fills in one descriptor. The last of a chain is for the device's answer.
unsafe fn chain(queue: u32, id: usize, addr: u64, len: usize, last: bool) {
    let d = &mut *addr_of_mut!(QUEUES[queue as usize].desc[id]);
    d.addr = addr;
    d.len = len as u32;
    d.next = id as u16 + 1;
    d.flags = if last { VIRTQ_DESC_F_WRITE } else { DESC_F_NEXT };
}

/// Plays one part after those before it. `false` if there is no room yet.
pub fn play(sound: &[u8; SOUND_PART]) -> bool {
    let mut lock = SOUND.lock();
    let Some(s) = lock.as_mut() else { return false };
    unsafe {
        s.collect();
        if s.free == 0 || !s.run(true) {
            return false;
        }
        let i = s.free.trailing_zeros() as usize;
        s.free &= !(1 << i);
        let part = addr_of_mut!(PLAYING[i]);
        (*part).stream = s.stream;
        (*part).sound = *sound;
        let at = i * 4;
        chain(PLAY, at, addr_of!((*part).stream) as u64, 4, false);
        chain(PLAY, at + 1, addr_of!((*part).sound) as u64, SOUND_PART, false);
        chain(PLAY, at + 2, addr_of!((*part).status) as u64, 8, true);
        virtio::offer(s.base, PLAY, addr_of_mut!(QUEUES[PLAY as usize]), at);
    }
    true
}

/// Turns the device off once everything was heard. `false` if it still plays.
pub fn stop() -> bool {
    let mut lock = SOUND.lock();
    let Some(s) = lock.as_mut() else { return true };
    unsafe {
        s.collect();
        s.free == (1 << PARTS) - 1 && s.run(false)
    }
}
