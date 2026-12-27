//! ARM64 (`aarch64`) EL1 exception vector table with GICv3 IRQ handling & diagnostics.
//!
//! - Synchronous/SError exceptions print `ESR_EL1`, `ELR_EL1`, and `FAR_EL1`.
//! - **Current EL with SPx — IRQ** (`VBAR_EL1 + 0x280`) saves caller-saved registers,
//!   acknowledges the GICv3 IRQ, disarms the one-shot timer on PPI 27, sends EOI,
//!   and returns cleanly via `eret`.

use core::sync::atomic::{AtomicU64, Ordering};

use crate::gic;
use crate::serial::Pl011Serial;
use crate::userspace;
use new_os_hal::SerialPort;

static TIMER_IRQ_COUNT: AtomicU64 = AtomicU64::new(0);

/// Returns how many times hardware timer PPI 27 has woken the CPU.
pub fn timer_irq_count() -> u64 {
    TIMER_IRQ_COUNT.load(Ordering::Acquire)
}

/// Installs the EL1 exception vector base address (`VBAR_EL1`).
///
/// # Safety
/// Must be called only once on the bootstrap processor at EL1 before enabling IRQs.
pub unsafe fn init_vectors() {
    extern "C" {
        static __exception_vectors: u8;
    }
    let vbar = core::ptr::addr_of!(__exception_vectors) as u64;
    core::arch::asm!(
        "msr vbar_el1, {vbar}",
        "isb",
        vbar = in(reg) vbar,
        options(nostack, preserves_flags)
    );
}

#[no_mangle]
extern "C" fn rust_irq_handler() {
    let irq = gic::ack_irq();
    if irq >= 1020 {
        return; // Spurious IRQ
    }
    if irq == gic::TIMER_PPI_IRQ {
        // Disarm the one-shot virtual timer immediately (true tickless behavior).
        unsafe {
            core::arch::asm!(
                "msr cntv_ctl_el0, {ctl}",
                "isb",
                ctl = in(reg) 2u64,
                options(nostack, preserves_flags)
            );
        }
        let count = TIMER_IRQ_COUNT.fetch_add(1, Ordering::AcqRel) + 1;
        let mut serial = unsafe { Pl011Serial::init() };
        serial.write_str("[irq] timer PPI 27 fired — woke CPU from WFI (count=");
        serial.write_dec_u64(count);
        serial.write_str(")\n");
    }
    gic::eoi(irq);
}

#[no_mangle]
extern "C" fn rust_lower_el_sync_handler(num: u64, arg0: u64, arg1: u64) -> u64 {
    let esr: u64;
    unsafe {
        core::arch::asm!("mrs {}, esr_el1", out(reg) esr, options(nomem, nostack));
    }
    let ec = (esr >> 26) & 0x3F;
    if ec == 0x15 {
        // AArch64 SVC #0 syscall from EL0.
        userspace::handle_syscall(num, arg0, arg1)
    } else {
        let elr: u64;
        let far: u64;
        unsafe {
            core::arch::asm!("mrs {}, elr_el1", out(reg) elr, options(nomem, nostack));
            core::arch::asm!("mrs {}, far_el1", out(reg) far, options(nomem, nostack));
        }
        rust_exception_handler(esr, elr, far);
    }
}

#[no_mangle]
extern "C" fn rust_exception_handler(esr: u64, elr: u64, far: u64) -> ! {
    let mut serial = unsafe { Pl011Serial::init() };
    serial.write_str("\n[EXC] Unhandled EL1 exception!\n");
    serial.write_str("  ESR_EL1 = ");
    serial.write_hex_u64(esr);
    serial.write_str("\n  ELR_EL1 = ");
    serial.write_hex_u64(elr);
    serial.write_str("\n  FAR_EL1 = ");
    serial.write_hex_u64(far);
    serial.write_str("\n");
    loop {
        unsafe {
            core::arch::asm!("msr daifset, #0xf; wfe", options(nomem, nostack));
        }
    }
}

// 16 entries * 128 bytes (0x80) = 2048 bytes (0x800), aligned to 2048 bytes.
core::arch::global_asm!(
    r#"
.section .text.exceptions
.balign 2048
.global __exception_vectors
__exception_vectors:
    /* Current EL with SP0 (0x000 - 0x180) */
    .balign 128
    b .Lexc_diag
    .balign 128
    b .Lexc_diag
    .balign 128
    b .Lexc_diag
    .balign 128
    b .Lexc_diag

    /* Current EL with SPx (0x200 - 0x380) */
    .balign 128
    b .Lexc_diag       /* 0x200: Synchronous */
    .balign 128
    b .Lirq_entry      /* 0x280: IRQ */
    .balign 128
    b .Lexc_diag       /* 0x300: FIQ */
    .balign 128
    b .Lexc_diag       /* 0x380: SError */

    /* Lower EL using AArch64 (0x400 - 0x580) */
    .balign 128
    b .Llower_el_sync  /* 0x400: Synchronous (SVC #0 syscalls) */
    .balign 128
    b .Lirq_entry      /* 0x480: IRQ while running in EL0 */
    .balign 128
    b .Lexc_diag
    .balign 128
    b .Lexc_diag

    /* Lower EL using AArch32 (0x600 - 0x780) */
    .balign 128
    b .Lexc_diag
    .balign 128
    b .Lexc_diag
    .balign 128
    b .Lexc_diag
    .balign 128
    b .Lexc_diag

.Llower_el_sync:
    /* Save caller-saved frame; pass x8=syscall_num, x0=arg0, x1=arg1. */
    sub sp, sp, #176
    stp x0,  x1,  [sp, #0]
    stp x2,  x3,  [sp, #16]
    stp x4,  x5,  [sp, #32]
    stp x6,  x7,  [sp, #48]
    stp x8,  x9,  [sp, #64]
    stp x10, x11, [sp, #80]
    stp x12, x13, [sp, #96]
    stp x14, x15, [sp, #112]
    stp x16, x17, [sp, #128]
    str x18,      [sp, #144]
    stp x29, x30, [sp, #160]

    mov x2, x1
    mov x1, x0
    mov x0, x8
    bl  rust_lower_el_sync_handler
    /* Write return value back into saved x0 slot for EL0 caller. */
    str x0, [sp, #0]

    ldp x29, x30, [sp, #160]
    ldr x18,      [sp, #144]
    ldp x16, x17, [sp, #128]
    ldp x14, x15, [sp, #112]
    ldp x12, x13, [sp, #96]
    ldp x10, x11, [sp, #80]
    ldp x8,  x9,  [sp, #64]
    ldp x6,  x7,  [sp, #48]
    ldp x4,  x5,  [sp, #32]
    ldp x2,  x3,  [sp, #16]
    ldp x0,  x1,  [sp, #0]
    add sp, sp, #176
    eret

.Lirq_entry:
    /* Save caller-saved registers x0..x18 + x29, x30 (16-byte aligned frame = 176 bytes). */
    sub sp, sp, #176
    stp x0,  x1,  [sp, #0]
    stp x2,  x3,  [sp, #16]
    stp x4,  x5,  [sp, #32]
    stp x6,  x7,  [sp, #48]
    stp x8,  x9,  [sp, #64]
    stp x10, x11, [sp, #80]
    stp x12, x13, [sp, #96]
    stp x14, x15, [sp, #112]
    stp x16, x17, [sp, #128]
    str x18,      [sp, #144]
    stp x29, x30, [sp, #160]

    bl  rust_irq_handler

    ldp x29, x30, [sp, #160]
    ldr x18,      [sp, #144]
    ldp x16, x17, [sp, #128]
    ldp x14, x15, [sp, #112]
    ldp x12, x13, [sp, #96]
    ldp x10, x11, [sp, #80]
    ldp x8,  x9,  [sp, #64]
    ldp x6,  x7,  [sp, #48]
    ldp x4,  x5,  [sp, #32]
    ldp x2,  x3,  [sp, #16]
    ldp x0,  x1,  [sp, #0]
    add sp, sp, #176
    eret

.Lexc_diag:
    mrs x0, esr_el1
    mrs x1, elr_el1
    mrs x2, far_el1
    bl  rust_exception_handler
.Lexc_hang:
    wfe
    b .Lexc_hang
"#
);
