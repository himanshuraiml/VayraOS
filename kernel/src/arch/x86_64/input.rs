//! Keyboard and mouse at the old connector for them (PS/2), which laptops still use inside.
//! Events are the same as those of VirtIO devices.

use core::sync::atomic::{AtomicU64, Ordering};

use new_os_hal::ps2::{Decoder, Event};

use super::cpu::{in8, out8};
use super::timer;
use crate::lock::IrqLock;

pub const KEYBOARD_IRQ: u8 = 1;
pub const MOUSE_IRQ: u8 = 12;

const DATA: u16 = 0x60;
const STATUS: u16 = 0x64;
const OUTPUT_FULL: u8 = 1;
const INPUT_FULL: u8 = 2;
const FROM_MOUSE: u8 = 1 << 5;
const ANSWER_OK: u8 = 0xFA;

static DECODER: IrqLock<Decoder> = IrqLock::new(Decoder::new());
/// Those that exist, as events for `proc::wait_devices`.
static FOUND: AtomicU64 = AtomicU64::new(0);

unsafe fn wait(mask: u8, value: u8, ms: u64) -> bool {
    let end = timer::now_ns() + ms * 1_000_000;
    while in8(STATUS) & mask != value {
        if timer::now_ns() > end {
            return false;
        }
        core::hint::spin_loop();
    }
    true
}

unsafe fn command(value: u8) {
    wait(INPUT_FULL, 0, 50);
    out8(STATUS, value);
}

unsafe fn send(value: u8) {
    wait(INPUT_FULL, 0, 50);
    out8(DATA, value);
}

unsafe fn answer(ms: u64) -> Option<u8> {
    wait(OUTPUT_FULL, OUTPUT_FULL, ms).then(|| in8(DATA))
}

unsafe fn ask_mouse(value: u8) -> bool {
    command(0xD4);
    send(value);
    answer(200) == Some(ANSWER_OK)
}

/// Starts what is there. Returns its events for `proc::wait_devices`.
///
/// # Safety
/// Once, before interrupts of these devices are enabled.
pub unsafe fn start() -> u64 {
    if in8(STATUS) == 0xFF {
        return 0; // There is no such controller.
    }
    command(0xAD);
    command(0xA7);
    while in8(STATUS) & OUTPUT_FULL != 0 {
        in8(DATA);
    }
    command(0x20);
    let Some(mut config) = answer(50) else { return 0 };
    // Without interrupts for now; keys as numbers of the first PC.
    config = config & !0b11_0011 | 1 << 6;
    command(0x60);
    send(config);
    command(0xA8);
    command(0xAE);

    let mut found = 0;
    send(0xF4);
    if answer(200) == Some(ANSWER_OK) {
        found |= 1 << KEYBOARD_IRQ;
    }
    if ask_mouse(0xF6) {
        found |= 1 << MOUSE_IRQ;
        // This sequence of speeds turns on the wheel, if there is one.
        for value in [0xF3, 200, 0xF3, 100, 0xF3, 80] {
            ask_mouse(value);
        }
        let has_wheel = ask_mouse(0xF2) && matches!(answer(50), Some(3 | 4));
        DECODER.lock().set_wheel(has_wheel);
        for value in [0xF3, 100, 0xF4] {
            ask_mouse(value);
        }
    }
    config |= (found & 1 << KEYBOARD_IRQ != 0) as u8 | ((found & 1 << MOUSE_IRQ != 0) as u8) << 1;
    command(0x60);
    send(config);
    FOUND.store(found, Ordering::Relaxed);
    for irq in [KEYBOARD_IRQ, MOUSE_IRQ] {
        if found & 1 << irq != 0 {
            super::enable_old(irq);
        }
    }
    found
}

/// Interrupt handler: takes everything that has arrived.
pub fn receive() {
    if FOUND.load(Ordering::Relaxed) == 0 {
        return;
    }
    let mut decoder = DECODER.lock();
    for _ in 0..64 {
        let status = unsafe { in8(STATUS) };
        if status & OUTPUT_FULL == 0 {
            break;
        }
        let byte = unsafe { in8(DATA) };
        match status & FROM_MOUSE {
            0 => decoder.keyboard(byte),
            _ => decoder.mouse(byte, timer::now_ns()),
        }
    }
}

/// The next event, if there is one.
///
/// # Safety
/// Only for the task for devices.
pub unsafe fn poll_any_event() -> Option<Event> {
    let old = DECODER.lock().next();
    old.or_else(super::xhci::poll)
}

/// How long there will be no event without an interrupt.
pub fn quiet_ns() -> u64 {
    super::xhci::quiet_ns()
}
