//! AArch64 callee-saved cooperative/preemptive task context switch primitive.
//!
//! Saves and restores `x19..x29`, `x30` (return address / LR), and `sp` so the
//! energy-aware scheduler can switch cleanly between kernel/task stacks.

#[derive(Debug, Clone, Copy)]
#[repr(C)]
pub struct CpuContext {
    pub x19: u64,
    pub x20: u64,
    pub x21: u64,
    pub x22: u64,
    pub x23: u64,
    pub x24: u64,
    pub x25: u64,
    pub x26: u64,
    pub x27: u64,
    pub x28: u64,
    pub x29: u64,
    pub x30: u64,
    pub sp: u64,
}

impl CpuContext {
    #[allow(dead_code)]
    pub const fn empty() -> Self {
        Self {
            x19: 0,
            x20: 0,
            x21: 0,
            x22: 0,
            x23: 0,
            x24: 0,
            x25: 0,
            x26: 0,
            x27: 0,
            x28: 0,
            x29: 0,
            x30: 0,
            sp: 0,
        }
    }
}

extern "C" {
    /// Switches execution from `old` context to `new` context.
    ///
    /// # Safety
    /// Both pointers must be valid, properly aligned, and `new.sp` must point
    /// to a valid 16-byte-aligned stack with a runnable return address in `new.x30`.
    #[allow(dead_code)]
    pub fn switch_context(old: *mut CpuContext, new: *const CpuContext);
}

core::arch::global_asm!(
    r#"
.global switch_context
switch_context:
    /* Save callee-saved registers into *x0 (old) */
    stp x19, x20, [x0, #0]
    stp x21, x22, [x0, #16]
    stp x23, x24, [x0, #32]
    stp x25, x26, [x0, #48]
    stp x27, x28, [x0, #64]
    stp x29, x30, [x0, #80]
    mov x9, sp
    str x9, [x0, #96]

    /* Restore callee-saved registers from *x1 (new) */
    ldp x19, x20, [x1, #0]
    ldp x21, x22, [x1, #16]
    ldp x23, x24, [x1, #32]
    ldp x25, x26, [x1, #48]
    ldp x27, x28, [x1, #64]
    ldp x29, x30, [x1, #80]
    ldr x9, [x1, #96]
    mov sp, x9
    ret
"#
);
