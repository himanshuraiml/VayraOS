//! Drives at a SATA connector, through the controller that all PCs have for them (AHCI).
//! One request at a time per drive.

use alloc::string::String;
use alloc::vec::Vec;
use core::ptr::{read_volatile, write_bytes, write_volatile};
use core::sync::atomic::{fence, AtomicU32, AtomicUsize, Ordering};

use new_os_hal::frames::PAGE_SIZE;

use super::blk::{Op, EVENT, SECTOR_SIZE};
use super::pci::Device;
use super::timer;
use crate::kalloc::FRAMES;
use crate::serial::kprintln;

/// Class of the controllers.
pub const CLASS: u32 = 0x01_0601;

const CAPABILITIES: usize = 0x00;
const CONTROL: usize = 0x04;
const INTERRUPTS: usize = 0x08;
const PORTS: usize = 0x0C;
const CAPABILITIES_2: usize = 0x24;
const HANDOFF: usize = 0x28;
const REGISTERS: usize = 0x1100;

const PORT_LIST: usize = 0x00;
const PORT_RECEIVED: usize = 0x08;
const PORT_INTERRUPTS: usize = 0x10;
const PORT_ENABLED: usize = 0x14;
const PORT_COMMAND: usize = 0x18;
const PORT_TASK: usize = 0x20;
const PORT_SIGNATURE: usize = 0x24;
const PORT_LINK: usize = 0x28;
const PORT_ERRORS: usize = 0x30;
const PORT_ISSUED: usize = 0x38;

const START: u32 = 1 << 0;
const SPIN_UP: u32 = 1 << 1;
const RECEIVE: u32 = 1 << 4;
const RECEIVING: u32 = 1 << 14;
const RUNNING: u32 = 1 << 15;
/// The drive is busy, wants data, or failed.
const BUSY: u32 = 1 << 7 | 1 << 3;
const FAILED: u32 = 1 << 0;
/// Interrupts: an answer arrived, or the request ended because something is wrong.
const ANSWER: u32 = 0b111;
const TROUBLE: u32 = 0b1111 << 27;

const IDENTIFY: u8 = 0xEC;
const READ: u8 = 0x25;
const WRITE: u8 = 0x35;
const FLUSH: u8 = 0xEA;
const STAND_BY: u8 = 0xE0;

const TIMEOUT_NS: u64 = 10_000_000_000;

/// Places in the page that each drive shares with the controller.
const LIST: usize = 0;
const RECEIVED: usize = 0x400;
const TABLE: usize = 0x800;

/// Registers of the controller whose interrupts are in use, for the handler.
static CONTROLLER: AtomicUsize = AtomicUsize::new(0);
/// Ports at which the handler has seen [`TROUBLE`].
static TROUBLED: AtomicU32 = AtomicU32::new(0);

unsafe fn get(at: usize) -> u32 {
    read_volatile(at as *const u32)
}

unsafe fn set(at: usize, value: u32) {
    write_volatile(at as *mut u32, value);
}

unsafe fn wait(at: usize, mask: u32, value: u32, ms: u64) -> bool {
    let end = timer::now_ns() + ms * 1_000_000;
    while get(at) & mask != value {
        if timer::now_ns() > end {
            return false;
        }
        core::hint::spin_loop();
    }
    true
}

/// A drive.
pub struct Port {
    registers: usize,
    /// In [`TROUBLED`].
    bit: u32,
    /// The page shared with the controller.
    page: usize,
    pub sectors: u64,
    pub name: String,
    /// A request timed out and may still complete: nothing after it can be trusted.
    failed: bool,
}

impl Port {
    unsafe fn stop(&self) -> bool {
        let at = self.registers + PORT_COMMAND;
        set(at, get(at) & !START);
        let stopped = wait(at, RUNNING, 0, 500);
        set(at, get(at) & !RECEIVE);
        stopped && wait(at, RECEIVING, 0, 500)
    }

    unsafe fn run(&self) {
        let at = self.registers + PORT_COMMAND;
        set(self.registers + PORT_ERRORS, u32::MAX);
        set(self.registers + PORT_INTERRUPTS, u32::MAX);
        set(at, get(at) | RECEIVE | SPIN_UP);
        set(at, get(at) | START);
    }

    /// Brings up the drive at the port with these registers, if there is one.
    unsafe fn init(base: usize, number: usize) -> Option<Self> {
        const CONNECTED: u32 = 3;
        const DISK: u32 = 0x101;
        let registers = base + 0x100 + 0x80 * number;
        if !wait(registers + PORT_LINK, 15, CONNECTED, 50) {
            return None;
        }
        // Not above 4 GiB, which some controllers cannot reach.
        let page = FRAMES.lock().alloc().filter(|p| *p >> 32 == 0)?;
        write_bytes(page as *mut u8, 0, PAGE_SIZE);
        let mut port = Self { registers, bit: 1 << number, page, sectors: 0, name: String::new(), failed: false };
        if !port.stop() {
            return None;
        }
        for (register, place) in [(PORT_LIST, LIST), (PORT_RECEIVED, RECEIVED)] {
            set(registers + register, (page + place) as u32);
            set(registers + register + 4, 0);
        }
        port.run();
        // After power-on a drive needs seconds before it answers.
        if !wait(registers + PORT_TASK, BUSY, 0, 10_000) || get(registers + PORT_SIGNATURE) != DISK {
            port.stop();
            return None;
        }
        let answer = page + 0xC00;
        if !port.ask(IDENTIFY, 0, answer, SECTOR_SIZE) {
            return None;
        }
        let words = core::slice::from_raw_parts(answer as *const u16, 256);
        // 48-bit addresses, which every drive above 128 GB has, and sectors of 512 bytes.
        let wide = words[83] & 1 << 10 != 0;
        let odd_sectors = words[106] & 0xD000 == 0x5000;
        if !wide || odd_sectors {
            kprintln!("[ahci] a drive of a kind that is not supported");
            return None;
        }
        port.sectors = words[100..104].iter().rev().fold(0, |n, w| n << 16 | *w as u64);
        let name: Vec<u8> = words[27..47].iter().flat_map(|w| w.to_be_bytes()).collect();
        port.name = name.iter().map(|b| if b.is_ascii_graphic() { *b as char } else { ' ' }).collect::<String>().trim().into();
        set(registers + PORT_ENABLED, ANSWER | TROUBLE);
        Some(port)
    }

    /// Hands a request to the controller.
    pub fn start(&mut self, op: Op, sector: u64, data: usize, len: usize) {
        let (command, len) = match op {
            Op::Read => (READ, len),
            Op::Write => (WRITE, len),
            Op::Flush => (FLUSH, 0),
        };
        unsafe { self.issue(command, sector, data, len) };
    }

    unsafe fn issue(&mut self, command: u8, sector: u64, data: usize, len: usize) {
        let (list, table) = ((self.page + LIST) as *mut u32, self.page + TABLE);
        let s = sector.to_le_bytes();
        let count = ((len / SECTOR_SIZE) as u16).to_le_bytes();
        // Identifying is the one command without an address.
        let device = if command == IDENTIFY { 0 } else { 1 << 6 };
        let fis = [0x27, 0x80, command, 0, s[0], s[1], s[2], device, s[3], s[4], s[5], 0, count[0], count[1], 0, 0, 0, 0, 0, 0];
        core::ptr::copy_nonoverlapping(fis.as_ptr(), table as *mut u8, fis.len());
        let part = (table + 0x80) as *mut u32;
        write_volatile(part, data as u32);
        write_volatile(part.add(1), (data >> 32) as u32);
        write_volatile(part.add(3), (len as u32).wrapping_sub(1) & 0x3F_FFFF);
        let writes = (command == WRITE) as u32;
        write_volatile(list, 5 | writes << 6 | ((len > 0) as u32) << 16);
        write_volatile(list.add(1), 0);
        write_volatile(list.add(2), table as u32);
        write_volatile(list.add(3), 0);
        fence(Ordering::SeqCst);
        set(self.registers + PORT_ISSUED, 1);
    }

    /// `None` while the request is running, then once whether it succeeded.
    pub fn finished(&mut self) -> Option<bool> {
        if self.failed {
            return Some(false);
        }
        unsafe {
            // First this: the handler clears it, after it has made its note.
            let trouble = get(self.registers + PORT_INTERRUPTS) & TROUBLE != 0;
            if trouble | (TROUBLED.fetch_and(!self.bit, Ordering::AcqRel) & self.bit != 0) {
                // It only goes on after a new start.
                self.failed = !self.stop();
                self.run();
                return Some(false);
            }
            if get(self.registers + PORT_ISSUED) & 1 != 0 {
                return None;
            }
            fence(Ordering::Acquire);
            Some(get(self.registers + PORT_TASK) & FAILED == 0)
        }
    }

    /// Before the power goes: writes what the drive still has in its memory, then parks it.
    pub fn stand_still(&mut self) {
        let wait = |port: &mut Self| {
            let end = timer::now_ns() + TIMEOUT_NS;
            while port.finished().is_none() && timer::now_ns() < end {
                core::hint::spin_loop();
            }
        };
        unsafe {
            if get(self.registers + PORT_ISSUED) & 1 != 0 {
                wait(self);
            }
            for command in [FLUSH, STAND_BY] {
                self.issue(command, 0, 0, 0);
                wait(self);
            }
        }
    }

    /// Runs one request and waits for it.
    fn ask(&mut self, command: u8, sector: u64, data: usize, len: usize) -> bool {
        unsafe { self.issue(command, sector, data, len) };
        self.wait_until_done()
    }

    pub fn wait_until_done(&mut self) -> bool {
        let end = timer::now_ns() + TIMEOUT_NS;
        loop {
            if let Some(ok) = self.finished() {
                return ok;
            }
            if timer::now_ns() > end {
                self.failed = true;
                return false;
            }
            crate::proc::wait_devices(1 << EVENT, 10_000_000);
        }
    }
}

/// Starts a controller and the drives at it.
///
/// # Safety
/// `device` must be of [`CLASS`] and not in use.
pub unsafe fn start(device: &Device) -> Vec<Port> {
    const ON: u32 = 1 << 31;
    const WITH_INTERRUPTS: u32 = 1 << 1;
    const BY_FIRMWARE: u32 = 1 << 0;
    const BY_SYSTEM: u32 = 1 << 1;
    device.enable();
    let Some(base) = device.registers(5, REGISTERS) else { return Vec::new() };
    // The firmware may still be using it.
    if get(base + CAPABILITIES_2) & 1 != 0 && get(base + HANDOFF) & BY_FIRMWARE != 0 {
        set(base + HANDOFF, get(base + HANDOFF) | BY_SYSTEM);
        wait(base + HANDOFF, BY_FIRMWARE, 0, 2000);
    }
    set(base + CONTROL, get(base + CONTROL) | ON);
    let wide = get(base + CAPABILITIES) & 1 << 31 != 0;
    let ports = get(base + PORTS);
    let found: Vec<Port> = (0..32)
        .filter(|n| ports & 1 << n != 0)
        .filter_map(|n| Port::init(base, n))
        .collect();
    if !wide {
        kprintln!("[ahci] this controller only reaches the first 4 GiB of memory");
    }
    if !found.is_empty() && CONTROLLER.load(Ordering::Relaxed) == 0 {
        if device.enable_messages(EVENT - 16) {
            CONTROLLER.store(base, Ordering::Release);
            set(base + INTERRUPTS, u32::MAX);
            set(base + CONTROL, get(base + CONTROL) | WITH_INTERRUPTS);
        } else {
            kprintln!("[ahci] this controller cannot send messages; drives will be slow");
        }
    }
    found
}

/// Interrupt handler.
pub fn acknowledge() {
    let base = CONTROLLER.load(Ordering::Acquire);
    if base == 0 {
        return;
    }
    unsafe {
        let ports = get(base + INTERRUPTS);
        for n in (0..32).filter(|n| ports & 1 << n != 0) {
            let at = base + 0x100 + 0x80 * n + PORT_INTERRUPTS;
            let causes = get(at);
            if causes & TROUBLE != 0 {
                TROUBLED.fetch_or(1 << n, Ordering::AcqRel);
            }
            set(at, causes);
        }
        set(base + INTERRUPTS, ports);
    }
}
