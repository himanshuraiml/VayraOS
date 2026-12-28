//! Clocks of a PC: the counter of the processor for the time, the timer of the interrupt
//! controller to be woken, and the battery-backed clock for the date.

use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use new_os_hal::acpi::{Machine, TIMER_HZ};
use new_os_hal::cookies::days_from_date;

use super::apic;
use super::cpu::{cpuid, in32, in8, out8, ticks, write_msr};

const DEADLINE_MSR: u32 = 0x6E0;
/// How long the clocks are compared.
const MEASURE_MS: u64 = 50;

/// Nanoseconds for one step of the counter, times 2^32.
static NS_PER_TICK: AtomicU64 = AtomicU64::new(1 << 32);
static TICKS_PER_SECOND: AtomicU64 = AtomicU64::new(1_000_000_000);
/// Steps of the timer in a millisecond.
static TIMER_PER_MS: AtomicU32 = AtomicU32::new(0);
static HAS_DEADLINES: AtomicBool = AtomicBool::new(false);
/// Seconds since 1970 when the counter was 0.
static STARTED: AtomicU64 = AtomicU64::new(0);

/// Waits with a clock whose speed is known.
fn wait_ms(machine: Option<&Machine>, ms: u64) {
    unsafe {
        if let Some((port, wide)) = machine.and_then(|m| m.timer) {
            let mask = if wide { u32::MAX } else { 0xFF_FFFF };
            let start = in32(port);
            // A clock that does not move would stop everything here.
            let runs = (0..10_000).any(|_| in32(port) != start);
            if runs {
                let steps = (TIMER_HZ * ms / 1000) as u32;
                while in32(port).wrapping_sub(start) & mask < steps {
                    core::hint::spin_loop();
                }
                return;
            }
        }
        // The timer of the first PC: channel 2, which is there for the speaker.
        let count = (1_193_182 * ms / 1000).min(0xFFFF) as u16;
        out8(0x61, in8(0x61) & !2 | 1);
        out8(0x43, 0b1011_0000);
        out8(0x42, count as u8);
        out8(0x42, (count >> 8) as u8);
        while in8(0x61) & 1 << 5 == 0 {
            core::hint::spin_loop();
        }
    }
}

/// Measures the clocks, and reads the date. Returns steps of the counter per second.
///
/// # Safety
/// Once, during single-core early boot, after `apic::init`.
pub unsafe fn init(machine: Option<&Machine>) -> u64 {
    apic::count_from(u32::MAX);
    let start = ticks();
    wait_ms(machine, MEASURE_MS);
    let (counter, timer) = (ticks() - start, u32::MAX - apic::counted());
    apic::count_from(0);
    let hz = (counter * 1000 / MEASURE_MS).max(1_000_000);
    TICKS_PER_SECOND.store(hz, Ordering::Relaxed);
    NS_PER_TICK.store(((1_000_000_000u128 << 32) / hz as u128) as u64, Ordering::Relaxed);
    TIMER_PER_MS.store((timer / MEASURE_MS as u32).max(1), Ordering::Relaxed);
    HAS_DEADLINES.store(cpuid(1, 0)[2] & 1 << 24 != 0, Ordering::Relaxed);
    STARTED.store(read_date().saturating_sub(now_ns() / 1_000_000_000), Ordering::Relaxed);
    init_cpu();
    hz
}

/// After [`init`], once on each other CPU.
pub fn init_cpu() {
    if HAS_DEADLINES.load(Ordering::Relaxed) {
        apic::use_deadlines();
    }
}

pub fn disarm() {
    set_deadline(None);
}

pub fn set_deadline(deadline_ns: Option<u64>) {
    if HAS_DEADLINES.load(Ordering::Relaxed) {
        let at = deadline_ns.map_or(0, |ns| {
            let hz = TICKS_PER_SECOND.load(Ordering::Relaxed) as u128;
            u64::try_from(ns as u128 * hz / 1_000_000_000).unwrap_or(u64::MAX).max(1)
        });
        return unsafe { write_msr(DEADLINE_MSR, at) };
    }
    let count = deadline_ns.map_or(0, |ns| {
        let left = ns.saturating_sub(now_ns()) as u128;
        // If that is too long for it, it wakes too early, and is set again.
        let steps = left * TIMER_PER_MS.load(Ordering::Relaxed) as u128 / 1_000_000 + 1;
        steps.min(u32::MAX as u128) as u32
    });
    apic::interrupt_after(count);
}

/// Nanoseconds since the counter started.
pub fn now_ns() -> u64 {
    (ticks() as u128 * NS_PER_TICK.load(Ordering::Relaxed) as u128 >> 32) as u64
}

/// Seconds since 1970, in the time zone the machine was set to.
pub fn unix_seconds() -> u64 {
    STARTED.load(Ordering::Relaxed) + now_ns() / 1_000_000_000
}

/// Waits without sleeping, for hardware that needs a moment.
pub fn pause_us(us: u64) {
    let end = now_ns() + us * 1000;
    while now_ns() < end {
        core::hint::spin_loop();
    }
}

/// The clock that runs on a battery.
unsafe fn read_date() -> u64 {
    let register = |n: u8| {
        out8(0x70, 0x80 | n);
        in8(0x71)
    };
    let all = || {
        // It must not be changing right now.
        while register(0x0A) & 0x80 != 0 {
            core::hint::spin_loop();
        }
        [0u8, 2, 4, 7, 8, 9].map(register)
    };
    let mut date = all();
    for _ in 0..10 {
        let again = all();
        if again == date {
            break;
        }
        date = again;
    }
    let how = register(0x0B);
    let binary = how & 4 != 0;
    let number = |v: u8| if binary { v as u64 } else { (v >> 4) as u64 * 10 + (v & 15) as u64 };
    let [second, minute, hour, day, month, year] = date;
    let (second, minute) = (number(second), number(minute));
    let mut h = number(hour & 0x7F);
    if how & 2 == 0 {
        h = h % 12 + if hour & 0x80 != 0 { 12 } else { 0 };
    }
    let days = days_from_date(2000 + number(year), number(month), number(day));
    days * 86_400 + h * 3600 + minute * 60 + second
}
