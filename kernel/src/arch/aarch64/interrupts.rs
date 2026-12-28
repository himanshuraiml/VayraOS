//! AArch64 exception vectors.
//!
//! Every exception saves the **complete** CPU state (general registers, FP/SIMD,
//! return state) into a [`TrapFrame`] on the current kernel stack. The handler
//! returns the frame to resume, which is how the kernel switches tasks.
//!
//! The handler takes the kernel lock and the assembly releases it only after moving
//! to the resumed task's stack. Otherwise another CPU could start running the old
//! task while this CPU is still using its stack.

use core::sync::atomic::{AtomicU64, Ordering};

use super::{gic, timer, uart, virtio};
use crate::{proc, serial};

#[repr(C, align(16))]
pub struct TrapFrame {
    pub x: [u64; 31],
    pub sp_el0: u64,
    pub elr: u64,
    pub spsr: u64,
    pub fpsr: u64,
    pub fpcr: u64,
    pub tpidr_el0: u64,
    _pad: u64,
    pub q: [u128; 32],
}

impl TrapFrame {
    /// A program (or a thread of one) about to start: all other registers are zero, and
    /// interrupts are enabled.
    pub fn program(entry: u64, stack: u64, args: [u64; 3], tls: u64) -> Self {
        let mut frame: Self = unsafe { core::mem::zeroed() };
        frame.x[..3].copy_from_slice(&args);
        (frame.elr, frame.sp_el0, frame.tpidr_el0) = (entry, stack, tls);
        frame
    }

    /// A task of the kernel about to start, with interrupts enabled. Its stack begins above
    /// the frame.
    pub fn kernel(entry: extern "C" fn() -> !, _stack: usize) -> Self {
        let mut frame: Self = unsafe { core::mem::zeroed() };
        frame.elr = entry as usize as u64;
        frame.spsr = 0x345; // EL1h
        frame
    }

    pub fn number(&self) -> u64 {
        self.x[8]
    }

    pub fn args(&self) -> [u64; 5] {
        [self.x[0], self.x[1], self.x[2], self.x[3], self.x[4]]
    }

    pub fn set_status(&mut self, value: u64) {
        self.x[0] = value;
    }

    pub fn set_results(&mut self, values: [u64; 3]) {
        self.x[..3].copy_from_slice(&values);
    }

    pub fn pc(&self) -> u64 {
        self.elr
    }

    /// Makes the same system call again, with its arguments untouched.
    pub fn repeat_call(&mut self) {
        self.elr -= 4;
    }
}

// The assembly below hard-codes this size.
const _: () = assert!(core::mem::size_of::<TrapFrame>() == 816);

const KERNEL_SYNC: u64 = 4;
const KERNEL_IRQ: u64 = 5;
const USER_SYNC: u64 = 8;
const USER_IRQ: u64 = 9;
const EC_SVC: u64 = 0x15;

static TIMER_IRQ_COUNT: AtomicU64 = AtomicU64::new(0);

pub fn timer_irq_count() -> u64 {
    TIMER_IRQ_COUNT.load(Ordering::Acquire)
}

/// Installs the EL1 exception vector base address (`VBAR_EL1`).
///
/// # Safety
/// Must be called on the boot processor at EL1 before enabling IRQs.
pub unsafe fn init_vectors() {
    extern "C" {
        static __exception_vectors: u8;
    }
    core::arch::asm!(
        "msr vbar_el1, {}",
        "isb",
        in(reg) core::ptr::addr_of!(__exception_vectors) as u64,
        options(nostack, preserves_flags)
    );
}

/// Returns with the kernel lock held on every path; see the module docs.
#[no_mangle]
unsafe extern "C" fn rust_trap(frame: *mut TrapFrame, kind: u64) -> *mut TrapFrame {
    let (esr, far): (u64, u64);
    core::arch::asm!("mrs {}, esr_el1", "mrs {}, far_el1", out(reg) esr, out(reg) far, options(nomem, nostack));
    let class = (esr >> 26) & 0x3F;
    match kind {
        KERNEL_IRQ | USER_IRQ => {
            let irq = gic::ack_irq();
            let mut device = None;
            match irq {
                gic::TIMER_PPI_IRQ => {
                    timer::disarm();
                    TIMER_IRQ_COUNT.fetch_add(1, Ordering::AcqRel);
                }
                gic::SGI_HALT => loop {
                    core::arch::asm!("wfe", options(nomem, nostack));
                },
                uart::IRQ => {
                    uart::acknowledge();
                    serial::receive();
                    device = Some(proc::EVENT_SERIAL);
                }
                _ => device = virtio::acknowledge_irq(irq),
            }
            if irq < 1020 {
                gic::eoi(irq); // 1020 and up are spurious
            }
            proc::on_interrupt(frame, device)
        }
        KERNEL_SYNC | USER_SYNC if class == EC_SVC => proc::syscall(frame),
        USER_SYNC => proc::fault(frame, class, far),
        _ => panic!(
            "unhandled exception kind={} ESR={:#x} ELR={:#x} FAR={:#x}",
            kind,
            esr,
            (*frame).elr,
            far
        ),
    }
}

core::arch::global_asm!(
    r#"
.macro VECTOR kind
    .balign 128
    sub sp, sp, #816
    stp x0, x1, [sp]
    mov x1, #\kind
    b   __trap_common
.endm

.section .text.exceptions, "ax"
.balign 2048
.global __exception_vectors
__exception_vectors:
    VECTOR 0
    VECTOR 1
    VECTOR 2
    VECTOR 3
    VECTOR 4    /* EL1 synchronous */
    VECTOR 5    /* EL1 IRQ */
    VECTOR 6
    VECTOR 7
    VECTOR 8    /* EL0 synchronous */
    VECTOR 9    /* EL0 IRQ */
    VECTOR 10
    VECTOR 11
    VECTOR 12
    VECTOR 13
    VECTOR 14
    VECTOR 15
    .balign 128

__trap_common:
    stp x2,  x3,  [sp, #16]
    stp x4,  x5,  [sp, #32]
    stp x6,  x7,  [sp, #48]
    stp x8,  x9,  [sp, #64]
    stp x10, x11, [sp, #80]
    stp x12, x13, [sp, #96]
    stp x14, x15, [sp, #112]
    stp x16, x17, [sp, #128]
    stp x18, x19, [sp, #144]
    stp x20, x21, [sp, #160]
    stp x22, x23, [sp, #176]
    stp x24, x25, [sp, #192]
    stp x26, x27, [sp, #208]
    stp x28, x29, [sp, #224]
    mrs x2, sp_el0
    stp x30, x2,  [sp, #240]
    mrs x2, elr_el1
    mrs x3, spsr_el1
    stp x2,  x3,  [sp, #256]
    mrs x2, fpsr
    mrs x3, fpcr
    stp x2,  x3,  [sp, #272]
    mrs x2, tpidr_el0
    str x2,       [sp, #288]
    stp q0,  q1,  [sp, #304]
    stp q2,  q3,  [sp, #336]
    stp q4,  q5,  [sp, #368]
    stp q6,  q7,  [sp, #400]
    stp q8,  q9,  [sp, #432]
    stp q10, q11, [sp, #464]
    stp q12, q13, [sp, #496]
    stp q14, q15, [sp, #528]
    stp q16, q17, [sp, #560]
    stp q18, q19, [sp, #592]
    stp q20, q21, [sp, #624]
    stp q22, q23, [sp, #656]
    stp q24, q25, [sp, #688]
    stp q26, q27, [sp, #720]
    stp q28, q29, [sp, #752]
    stp q30, q31, [sp, #784]

    mov x0, sp
    bl  rust_trap
    mov sp, x0          /* resume whichever task the kernel chose */
    adrp x9, {lock}     /* now off the old stack: release the kernel lock */
    add  x9, x9, :lo12:{lock}
    ldr  w10, [x9, #4]!
    add  w10, w10, #1
    stlr w10, [x9]

    ldp q0,  q1,  [sp, #304]
    ldp q2,  q3,  [sp, #336]
    ldp q4,  q5,  [sp, #368]
    ldp q6,  q7,  [sp, #400]
    ldp q8,  q9,  [sp, #432]
    ldp q10, q11, [sp, #464]
    ldp q12, q13, [sp, #496]
    ldp q14, q15, [sp, #528]
    ldp q16, q17, [sp, #560]
    ldp q18, q19, [sp, #592]
    ldp q20, q21, [sp, #624]
    ldp q22, q23, [sp, #656]
    ldp q24, q25, [sp, #688]
    ldp q26, q27, [sp, #720]
    ldp q28, q29, [sp, #752]
    ldp q30, q31, [sp, #784]
    ldr x2,       [sp, #288]
    msr tpidr_el0, x2
    ldp x2,  x3,  [sp, #272]
    msr fpsr, x2
    msr fpcr, x3
    ldp x2,  x3,  [sp, #256]
    msr elr_el1, x2
    msr spsr_el1, x3
    ldp x30, x2,  [sp, #240]
    msr sp_el0, x2
    ldp x28, x29, [sp, #224]
    ldp x26, x27, [sp, #208]
    ldp x24, x25, [sp, #192]
    ldp x22, x23, [sp, #176]
    ldp x20, x21, [sp, #160]
    ldp x18, x19, [sp, #144]
    ldp x16, x17, [sp, #128]
    ldp x14, x15, [sp, #112]
    ldp x12, x13, [sp, #96]
    ldp x10, x11, [sp, #80]
    ldp x8,  x9,  [sp, #64]
    ldp x6,  x7,  [sp, #48]
    ldp x4,  x5,  [sp, #32]
    ldp x2,  x3,  [sp, #16]
    ldp x0,  x1,  [sp]
    add sp, sp, #816
    eret
"#,
    lock = sym proc::KERNEL_LOCK,
);
