//! The serial port COM1 (16550), if the PC has one: 115200 baud, 8N1, output by polling.

use core::sync::atomic::{AtomicBool, Ordering};

use super::cpu::{in8, out8};

const PORT: u16 = 0x3F8;
const DATA: u16 = PORT;
const INTERRUPTS: u16 = PORT + 1;
const FIFO: u16 = PORT + 2;
const LINE: u16 = PORT + 3;
const MODEM: u16 = PORT + 4;
const STATUS: u16 = PORT + 5;
const SCRATCH: u16 = PORT + 7;

pub const IRQ: u8 = 4;

static EXISTS: AtomicBool = AtomicBool::new(false);

/// # Safety
/// Call once during single-core early boot.
pub unsafe fn init() {
    // Where there is no port, nothing remembers these.
    let remembers = [0x5A, 0xA5].iter().all(|v| {
        out8(SCRATCH, *v);
        in8(SCRATCH) == *v
    });
    if !remembers {
        return;
    }
    out8(INTERRUPTS, 0);
    out8(LINE, 0x80); // The next two set the speed.
    out8(DATA, 1);
    out8(INTERRUPTS, 0);
    out8(LINE, 0x03);
    out8(FIFO, 0x07);
    out8(MODEM, 0x0B);
    EXISTS.store(true, Ordering::Relaxed);
}

pub fn exists() -> bool {
    EXISTS.load(Ordering::Relaxed)
}

pub fn write_byte(byte: u8) {
    if !exists() {
        return;
    }
    unsafe {
        // Not for ever: a broken port must not stop the computer.
        for _ in 0..100_000 {
            if in8(STATUS) & 1 << 5 != 0 {
                break;
            }
            core::hint::spin_loop();
        }
        out8(DATA, byte);
    }
}

/// The next received character, if there is one.
pub fn read_byte() -> Option<u8> {
    unsafe { (exists() && in8(STATUS) & 1 != 0).then(|| in8(DATA)) }
}

/// Reading the characters is all that it needs.
pub fn acknowledge() {
    unsafe { in8(FIFO) };
}

/// Starts delivering typed characters.
///
/// # Safety
/// The interrupt controller must be running.
pub unsafe fn enable_input() {
    if exists() {
        super::enable_old(IRQ);
        out8(INTERRUPTS, 1);
    }
}
