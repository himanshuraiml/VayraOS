//! Interrupt controllers of a PC: one in each processor ("local APIC"), which also has the
//! timer, and those where the interrupts of devices arrive ("I/O APIC").

use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{AtomicUsize, Ordering};

use new_os_hal::acpi::{Machine, Override};

use super::cpu::{out8, read_msr, write_msr};
use super::interrupts::{FIRST_OLD, FIRST_PCI, SPURIOUS, TIMER};
use super::mmu;

const BASE_MSR: u32 = 0x1B;
const FIRST_X2_MSR: u32 = 0x800;

const ID: u32 = 0x2;
const END: u32 = 0xB;
const SPURIOUS_VECTOR: u32 = 0xF;
const COMMAND: u32 = 0x30;
const COMMAND_HIGH: u32 = 0x31;
const TIMER_ENTRY: u32 = 0x32;
const TIMER_START: u32 = 0x38;
const TIMER_NOW: u32 = 0x39;
const TIMER_DIVIDE: u32 = 0x3E;

const MASKED: u32 = 1 << 16;
const DEADLINE: u32 = 1 << 18;

/// Address of the registers, or 0 if they are reached as model specific registers, which
/// the firmware decides ("x2APIC").
static REGISTERS: AtomicUsize = AtomicUsize::new(0);

fn read(register: u32) -> u32 {
    match REGISTERS.load(Ordering::Relaxed) {
        0 => unsafe { read_msr(FIRST_X2_MSR + register) as u32 },
        base => unsafe { read_volatile((base + register as usize * 16) as *const u32) },
    }
}

fn write(register: u32, value: u32) {
    match REGISTERS.load(Ordering::Relaxed) {
        0 => unsafe { write_msr(FIRST_X2_MSR + register, value as u64) },
        base => unsafe { write_volatile((base + register as usize * 16) as *mut u32, value) },
    }
}

/// Finds the controller of this processor, and silences the one from before there were
/// several.
///
/// # Safety
/// Once, during single-core early boot.
pub unsafe fn init() {
    let base = read_msr(BASE_MSR);
    if base & 1 << 10 == 0 {
        let at = (base & 0x000F_FFFF_FFFF_F000) as usize;
        assert!(mmu::map_device(at, 4096), "no interrupt controller");
        REGISTERS.store(at, Ordering::Relaxed);
    }
    // Its interrupts would look like faults, so they go elsewhere, and then nowhere.
    for (port, value) in [(0x20, 0x11), (0xA0, 0x11), (0x21, 0xF0), (0xA1, 0xF8), (0x21, 4), (0xA1, 2),
        (0x21, 1), (0xA1, 1), (0x21, 0xFF), (0xA1, 0xFF)] {
        out8(port, value);
        out8(0x80, 0); // Takes about as long as the chip needs.
    }
    init_cpu();
}

/// # Safety
/// After [`init`], once on each other CPU.
pub unsafe fn init_cpu() {
    if REGISTERS.load(Ordering::Relaxed) == 0 {
        // Other processors start in the old mode.
        write_msr(BASE_MSR, read_msr(BASE_MSR) | 1 << 11 | 1 << 10);
    }
    write(SPURIOUS_VECTOR, 1 << 8 | SPURIOUS as u32);
    write(TIMER_ENTRY, MASKED);
    write(TIMER_DIVIDE, 0b0011); // By 16.
}

pub fn id() -> u32 {
    match REGISTERS.load(Ordering::Relaxed) {
        0 => read(ID),
        _ => read(ID) >> 24,
    }
}

/// The interrupt has been dealt with; the next one may come.
pub fn finish() {
    write(END, 0);
}

fn command(to: u32, what: u32) {
    // An interrupt between the two halves could send something of its own.
    let before = super::irq_save();
    if REGISTERS.load(Ordering::Relaxed) == 0 {
        core::sync::atomic::fence(Ordering::SeqCst);
        unsafe { write_msr(FIRST_X2_MSR + COMMAND, (to as u64) << 32 | what as u64) };
    } else {
        write(COMMAND_HIGH, to << 24);
        write(COMMAND, what);
        while read(COMMAND) & 1 << 12 != 0 {
            core::hint::spin_loop();
        }
    }
    unsafe { super::irq_restore(before) };
}

/// Interrupts the processor with the given number.
pub fn send(to: u32, vector: u8) {
    command(to, 1 << 14 | vector as u32);
}

/// First step to start a processor: puts it back into the state after power-on.
pub fn reset(to: u32) {
    command(to, 0b101 << 8 | 1 << 14 | 1 << 15);
    command(to, 0b101 << 8 | 1 << 15);
}

/// Second step: lets it run the code in the page at `at`, below 1 MiB.
pub fn start(to: u32, at: usize) {
    command(to, 0b110 << 8 | 1 << 14 | (at >> 12) as u32);
}

/// Runs the timer without an interrupt, to measure it.
pub fn count_from(value: u32) {
    write(TIMER_ENTRY, MASKED);
    write(TIMER_START, value);
}

pub fn counted() -> u32 {
    read(TIMER_NOW)
}

/// Interrupts after `count` steps of the timer; never if that is 0.
pub fn interrupt_after(count: u32) {
    write(TIMER_ENTRY, TIMER as u32);
    write(TIMER_START, count);
}

/// Prepares interrupts at a given time of the processor's counter.
pub fn use_deadlines() {
    write(TIMER_ENTRY, TIMER as u32 | DEADLINE);
    unsafe { core::arch::asm!("mfence", options(nostack, preserves_flags)) };
}

/// Lets the old interrupt `irq` (keyboard, serial port, ...) reach the calling CPU.
///
/// # Safety
/// Its handler must be ready.
pub unsafe fn enable_old(machine: &Machine, irq: u8) {
    let o = machine.overrides.iter().find(|o| o.irq == irq).copied().unwrap_or(Override {
        irq,
        to: irq as u32,
        active_low: false,
        level: false,
    });
    for c in machine.controllers.iter() {
        let at = c.address as usize;
        if !mmu::map_device(at, 4096) {
            continue;
        }
        let set = |register: u32, value: u32| {
            write_volatile(at as *mut u32, register);
            write_volatile((at + 0x10) as *mut u32, value);
        };
        write_volatile(at as *mut u32, 1);
        let count = (read_volatile((at + 0x10) as *const u32) >> 16 & 0xFF) + 1;
        let Some(n) = o.to.checked_sub(c.first).filter(|n| *n < count) else { continue };
        let how = (o.active_low as u32) << 13 | (o.level as u32) << 15;
        set(0x10 + 2 * n + 1, id() << 24);
        set(0x10 + 2 * n, (FIRST_OLD + irq) as u32 | how);
        return;
    }
}

/// Address and value with which a PCI device interrupts the calling CPU as event 16 + `n`.
pub fn message(n: u8) -> (u32, u32) {
    (0xFEE0_0000 | id() << 12, (FIRST_PCI + n) as u32)
}
