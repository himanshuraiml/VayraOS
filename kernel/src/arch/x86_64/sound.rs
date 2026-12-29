//! Sound on a PC: the controller that Intel, AMD and others have ("HD Audio"). Only plays; the
//! sound server (`soundd`) mixes what programs send. The format never changes: 48 kHz, two
//! channels, 16 bits, in parts of 20 ms. What the chip behind it is made of, see `hal/src/hda.rs`.

use core::ptr::{copy_nonoverlapping, read_volatile, write_bytes, write_volatile};
use core::sync::atomic::{fence, Ordering};

use new_os_abi::syscall::SOUND_PART;
use new_os_hal::frames::PAGE_SIZE;
use new_os_hal::hda::{self, Codec, Outputs, Ring};

use super::pci::Device;
use super::timer;
use crate::kalloc::FRAMES;
use crate::lock::IrqLock;
use crate::serial::kprintln;

const INTEL: u16 = 0x8086;
const AMD: [u16; 2] = [0x1002, 0x1022];

const ABILITIES: usize = 0x00;
const CONTROL: usize = 0x08;
const FOUND: usize = 0x0E;
const INTERRUPTS: usize = 0x20;
/// Commands to chips, and their answers.
const COMMANDS: usize = 0x40;
const COMMANDS_WRITTEN: usize = 0x48;
const COMMANDS_READ: usize = 0x4A;
const COMMANDS_CONTROL: usize = 0x4C;
const COMMANDS_SIZE: usize = 0x4E;
const ANSWERS: usize = 0x50;
const ANSWERS_WRITTEN: usize = 0x58;
const ANSWERS_COUNT: usize = 0x5A;
const ANSWERS_CONTROL: usize = 0x5C;
const ANSWERS_STATUS: usize = 0x5D;
const ANSWERS_SIZE: usize = 0x5E;
const STREAMS: usize = 0x80;
const REGISTERS: usize = 0x2000;

const STREAM_POSITION: usize = 0x04;
const STREAM_LENGTH: usize = 0x08;
const STREAM_LAST: usize = 0x0C;
const STREAM_FORMAT: usize = 0x12;
const STREAM_LIST: usize = 0x18;

const RESET: u32 = 1 << 0;
const RUN: u32 = 1 << 1;
const OUTPUT: u32 = 1 << 19;
/// The number of our sound; 0 means none.
const STREAM: u8 = 1;
const TAG: u32 = (STREAM as u32) << 20;

/// Places in the page shared with the controller.
const LIST_AT: usize = 0x400;
const ANSWERS_AT: usize = 0x800;

/// 120 ms wait at most: enough if `soundd` has to wait for a processor, and not yet a delay
/// one hears.
const WAITING: u64 = 6;
/// Parts of the ring, each in a page. Those already heard are silent, so that a server that
/// is late for long does not repeat them.
const PARTS: usize = 32;
const PART: u64 = SOUND_PART as u64;
const RATE: u64 = 48_000 * 4;
const LOOK_NS: u64 = 500_000_000;

const MS: u64 = 1_000_000;

unsafe fn get<T>(at: usize) -> T {
    read_volatile(at as *const T)
}

unsafe fn set<T>(at: usize, value: T) {
    write_volatile(at as *mut T, value);
}

fn until(ns: u64, done: impl Fn() -> bool) -> bool {
    let end = timer::now_ns() + ns;
    while !done() {
        if timer::now_ns() > end {
            return done();
        }
        core::hint::spin_loop();
    }
    true
}

fn pause(ns: u64) {
    until(ns, || false);
}

/// The controller, and the chip that is used.
struct Link {
    base: usize,
    page: usize,
    commands: u16,
    answers: u16,
    /// The last answer that was read.
    last: u16,
    chip: u32,
    patience_ns: u64,
}

pub struct Sound {
    link: Link,
    stream: usize,
    parts: [usize; PARTS],
    outputs: Outputs,
    /// When it was last looked whether headphones are plugged in; `None` if that is no use.
    looked: Option<u64>,
    ring: Ring,
    running: bool,
}

static SOUND: IrqLock<Option<Sound>> = IrqLock::new(None);

pub fn is_known(d: &Device) -> bool {
    // Newer ones of Intel also say that they are some other sound device.
    d.class >> 8 == 0x0403 || d.vendor == INTEL && d.class >> 8 == 0x0401
}

/// Starts the device. `false` if it cannot play, such as one for the sound of a screen.
///
/// # Safety
/// It must be a device that [`is_known`], and no other may play.
pub unsafe fn start(d: &Device) -> bool {
    let Some(base) = d.registers(0, REGISTERS) else { return false };
    d.enable();
    // Its reads must see what the processors have not yet written to memory.
    if d.vendor == INTEL {
        d.write(0x44, d.read(0x44) & !0b111);
        d.write(0x78, d.read(0x78) & !(1 << 11));
    } else if AMD.contains(&d.vendor) {
        d.write(0x40, d.read(0x40) & !(0b111 << 16) | 0b010 << 16);
    }
    let sound = init(base);
    if sound.is_none() {
        set(base + CONTROL, get::<u32>(base + CONTROL) & !RESET);
        return false;
    }
    *SOUND.lock() = sound;
    true
}

/// Memory that the controller can reach.
fn page(is_wide: bool) -> Option<usize> {
    let mut frames = FRAMES.lock();
    let page = frames.alloc()?;
    if !is_wide && page >> 32 != 0 {
        frames.free(page);
        return None;
    }
    unsafe { write_bytes(page as *mut u8, 0, PAGE_SIZE) };
    Some(page)
}

unsafe fn init(base: usize) -> Option<Sound> {
    let control = base + CONTROL;
    // Everything begins anew, whatever the firmware did.
    set(control, get::<u32>(control) & !RESET);
    if !until(100 * MS, || get::<u32>(control) & RESET == 0) {
        return None;
    }
    pause(MS);
    set(control, RESET);
    if !until(100 * MS, || get::<u32>(control) & RESET != 0) {
        return None;
    }
    // Chips say that they are there.
    pause(MS);
    until(50 * MS, || get::<u16>(base + FOUND) != 0);
    pause(MS);
    let found = get::<u16>(base + FOUND) & 0x7FFF;
    let abilities = get::<u16>(base + ABILITIES) as usize;
    let (outputs, inputs, both) = (abilities >> 12, abilities >> 8 & 15, abilities >> 3 & 31);
    if found == 0 || outputs + both == 0 {
        return None;
    }
    set(base + INTERRUPTS, 0u32);

    let is_wide = abilities & 1 != 0;
    let mut link = Link::start(base, page(is_wide)?)?;
    for chip in (0..15).filter(|c| found >> c & 1 != 0) {
        link.chip = chip;
        let name = link.ask(0, 0xF_0000);
        let started = hda::start(&mut link, STREAM);
        kprintln!("[sound] chip {:08x}: {}", name.unwrap_or(0), if started.is_some() { "plays" } else { "of no use" });
        let Some(started) = started else { continue };
        // Those that can be both come last, so without outputs this is the first of them.
        let stream = base + STREAMS + 0x20 * inputs;
        let mut parts = [0; PARTS];
        for p in &mut parts {
            *p = page(is_wide)?;
        }
        let list = (link.page + LIST_AT) as *mut [u32; 4];
        for (i, p) in parts.iter().enumerate() {
            list.add(i).write_volatile([*p as u32, (*p >> 32) as u32, SOUND_PART as u32, 0]);
        }
        // Later nobody waits long for a chip.
        link.patience_ns = 2 * MS;
        let looked = started.can_change().then_some(0);
        return Some(Sound { link, stream, parts, outputs: started, looked, ring: Ring::default(), running: false });
    }
    None
}

/// The largest number of entries that a list can have, and what to write for it.
fn entries(size: u8) -> (u16, u8) {
    match size >> 4 {
        s if s & 0b100 != 0 => (256, 2),
        s if s & 0b010 != 0 => (16, 1),
        _ => (2, 0),
    }
}

impl Link {
    unsafe fn start(base: usize, page: usize) -> Option<Self> {
        set(base + COMMANDS_CONTROL, 0u8);
        set(base + ANSWERS_CONTROL, 0u8);
        if !until(10 * MS, || (get::<u8>(base + COMMANDS_CONTROL) | get::<u8>(base + ANSWERS_CONTROL)) & 2 == 0) {
            return None;
        }
        let (commands, c) = entries(get(base + COMMANDS_SIZE));
        let (answers, a) = entries(get(base + ANSWERS_SIZE));
        set(base + COMMANDS_SIZE, c);
        set(base + ANSWERS_SIZE, a);
        for (register, at) in [(COMMANDS, page), (ANSWERS, page + ANSWERS_AT)] {
            set(base + register, at as u32);
            set(base + register + 4, (at >> 32) as u32);
        }
        // Some controllers do not show that they have reset it.
        set(base + COMMANDS_READ, 0x8000u16);
        until(MS, || get::<u16>(base + COMMANDS_READ) & 0x8000 != 0);
        set(base + COMMANDS_READ, 0u16);
        until(MS, || get::<u16>(base + COMMANDS_READ) & 0x8000 == 0);
        set(base + COMMANDS_WRITTEN, 0u16);
        set(base + ANSWERS_WRITTEN, 0x8000u16);
        // Every answer is noted, but no processor is interrupted: `INTERRUPTS` is 0.
        set(base + ANSWERS_COUNT, 1u16);
        set(base + COMMANDS_CONTROL, 0b10u8);
        set(base + ANSWERS_CONTROL, 0b11u8);
        Some(Self { base, page, commands, answers, last: 0, chip: 0, patience_ns: 50 * MS })
    }

    /// The next answer of a chip, if it is there.
    unsafe fn answer(&mut self) -> Option<(u32, u32)> {
        let written = get::<u16>(self.base + ANSWERS_WRITTEN) % self.answers;
        if written == self.last {
            return None;
        }
        self.last = (self.last + 1) % self.answers;
        fence(Ordering::SeqCst);
        let [answer, from] = get::<[u32; 2]>(self.page + ANSWERS_AT + 8 * self.last as usize);
        // Some wait until this is taken back.
        set(self.base + ANSWERS_STATUS, 0b101u8);
        Some((answer, from))
    }
}

impl Codec for Link {
    fn ask(&mut self, node: u8, command: u32) -> Option<u32> {
        unsafe {
            // Late answers to what nobody waits for any more.
            while self.answer().is_some() {}
            let next = (get::<u16>(self.base + COMMANDS_WRITTEN) + 1) % self.commands;
            set(self.page + 4 * next as usize, self.chip << 28 | (node as u32) << 20 | command & 0xF_FFFF);
            fence(Ordering::SeqCst);
            set(self.base + COMMANDS_WRITTEN, next);
            let end = timer::now_ns() + self.patience_ns;
            loop {
                const UNASKED: u32 = 1 << 4;
                match self.answer() {
                    Some((answer, from)) if from & UNASKED == 0 && from & 15 == self.chip => return Some(answer),
                    Some(_) => {}
                    None if timer::now_ns() > end => return None,
                    None => core::hint::spin_loop(),
                }
            }
        }
    }
}

impl Sound {
    /// Sees how far it has come, and leaves silence behind.
    unsafe fn collect(&mut self) {
        if !self.running {
            return;
        }
        let position = get::<u32>(self.stream + STREAM_POSITION);
        for i in self.ring.moved(position, timer::now_ns(), PART * PARTS as u64, PART, RATE) {
            write_bytes(self.parts[i as usize % PARTS] as *mut u8, 0, SOUND_PART);
        }
    }

    unsafe fn run(&mut self) {
        let at = self.stream;
        // The upper byte has other registers, in which writing 1 clears something.
        let control = |bits: u32| set(at, bits | 0b11100 << 24);
        control(RESET);
        until(MS, || get::<u32>(at) & RESET != 0);
        control(0);
        until(MS, || get::<u32>(at) & RESET == 0);
        let list = self.link.page + LIST_AT;
        set(at + STREAM_LIST, list as u32);
        set(at + STREAM_LIST + 4, (list >> 32) as u32);
        set(at + STREAM_LENGTH, (SOUND_PART * PARTS) as u32);
        set(at + STREAM_LAST, PARTS as u16 - 1);
        set(at + STREAM_FORMAT, hda::FORMAT);
        fence(Ordering::SeqCst);
        control(TAG | OUTPUT | RUN);
        self.ring.start_clock(timer::now_ns());
        self.running = true;
    }

    /// Speakers are off while headphones are plugged in.
    fn look(&mut self) {
        let now = timer::now_ns();
        if self.looked.is_some_and(|l| l == 0 || now - l > LOOK_NS) {
            // A chip that does not answer is not asked again.
            self.looked = self.outputs.look(&mut self.link).map(|_| now);
        }
    }
}

/// Plays one part after those before it. `false` if there is no room yet.
pub fn play(sound: &[u8; SOUND_PART]) -> bool {
    let mut lock = SOUND.lock();
    let Some(s) = lock.as_mut() else { return false };
    unsafe {
        s.collect();
        let Some(i) = s.ring.room(PART, WAITING) else { return false };
        copy_nonoverlapping(sound.as_ptr(), s.parts[i as usize % PARTS] as *mut u8, SOUND_PART);
        s.ring.filled();
        s.look();
        if !s.running {
            s.run();
        }
    }
    true
}

/// Turns the device off once everything was heard. `false` if it still plays.
pub fn stop() -> bool {
    let mut lock = SOUND.lock();
    let Some(s) = lock.as_mut() else { return true };
    unsafe {
        s.collect();
        if s.running {
            if !s.ring.is_over(PART) {
                return false;
            }
            set(s.stream, TAG | OUTPUT);
            until(MS, || get::<u32>(s.stream) & RUN == 0);
            s.running = false;
            s.ring = Ring::default();
            for p in s.parts {
                write_bytes(p as *mut u8, 0, SOUND_PART);
            }
        }
    }
    true
}
