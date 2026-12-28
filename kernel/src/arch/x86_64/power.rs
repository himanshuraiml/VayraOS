//! Turning a PC off, and starting it anew.

use new_os_hal::acpi::{Power, Reset};

use super::cpu::{in16, in8, out16, out8};
use super::{mmu, timer};

const SYSTEM_IS_AWAKE: u16 = 1;

unsafe fn pause(ms: u64) {
    let end = timer::now_ns() + ms * 1_000_000;
    while timer::now_ns() < end {
        core::hint::spin_loop();
    }
}

/// Returns if the computer stays on.
///
/// # Safety
/// Everything must have been saved.
pub unsafe fn off(how: &Power) {
    let [Some((first, _)), _] = how.control else { return };
    if let Some((port, value)) = how.enable.filter(|_| in16(first) & SYSTEM_IS_AWAKE == 0) {
        out8(port, value);
        for _ in 0..300 {
            if in16(first) & SYSTEM_IS_AWAKE != 0 {
                break;
            }
            pause(10);
        }
    }
    for (port, kind) in how.control.into_iter().flatten() {
        let rest = in16(port) & !(0b1111 << 10);
        out16(port, rest | (kind as u16) << 10);
        out16(port, rest | (kind as u16) << 10 | 1 << 13);
    }
    pause(3000);
}

/// Tries one way after the other; the last one always works.
///
/// # Safety
/// Everything must have been saved.
pub unsafe fn restart(how: Option<Reset>) -> ! {
    match how {
        Some(Reset::Port(port, value)) => out8(port, value),
        Some(Reset::Memory(at, value)) if mmu::map_device(at as usize, 1) => (at as *mut u8).write_volatile(value),
        _ => {}
    }
    pause(500);
    // The old way: a wire of the keyboard controller.
    for _ in 0..100 {
        if in8(0x64) & 2 == 0 {
            break;
        }
        pause(1);
    }
    out8(0x64, 0xFE);
    pause(500);
    // A fault that cannot be handled.
    let nothing = [0u8; 10];
    core::arch::asm!("lidt [{}]", "int3", in(reg) nothing.as_ptr(), options(noreturn));
}
