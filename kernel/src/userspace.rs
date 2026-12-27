//! Minimal EL0 userspace trampoline & `SVC #0` syscall ABI.
//!
//! Demonstrates a real hardware privilege drop (`EL1 -> EL0`) using `eret`,
//! keeping PL011 UART, GICv3, and kernel state isolated from unprivileged code.

use crate::serial::Pl011Serial;
use new_os_hal::SerialPort;

pub const SYS_WRITE: u64 = 1;
pub const SYS_EXIT: u64 = 2;

#[repr(C, align(16))]
struct UserStack {
    bytes: [u8; 16 * 1024],
}

static mut USER_STACK: UserStack = UserStack {
    bytes: [0; 16 * 1024],
};

/// Dispatches an AArch64 `SVC #0` syscall from EL0 userspace.
pub fn handle_syscall(num: u64, arg0: u64, arg1: u64) -> u64 {
    let mut serial = unsafe { Pl011Serial::init() };
    match num {
        SYS_WRITE => {
            let ptr = arg0 as *const u8;
            let len = (arg1 as usize).min(256);
            // Only allow reading from RAM range (`0x4000_0000..0x8000_0000`).
            let addr = ptr as usize;
            if addr >= 0x4000_0000 && addr.saturating_add(len) <= 0x8000_0000 {
                let slice = unsafe { core::slice::from_raw_parts(ptr, len) };
                if let Ok(text) = core::str::from_utf8(slice) {
                    serial.write_str(text);
                    return len as u64;
                }
            }
            u64::MAX
        }
        SYS_EXIT => {
            serial.write_str("[kernel] EL0 task exited cleanly with code=");
            serial.write_dec_u64(arg0);
            serial.write_str("\n[boot] entering low-power WFI halt loop\n");
            loop {
                unsafe {
                    core::arch::asm!("wfi", options(nomem, nostack, preserves_flags));
                }
            }
        }
        _ => {
            serial.write_str("[kernel] unknown syscall num=");
            serial.write_dec_u64(num);
            serial.write_str("\n");
            u64::MAX
        }
    }
}

/// Drops the CPU from EL1 to EL0 (`EL0t`) and begins executing `user_app_entry`.
///
/// # Safety
/// Must be called once from EL1 after `VBAR_EL1`, `MMU`, and `GICv3` are initialized.
pub unsafe fn enter_el0() -> ! {
    let stack_top = core::ptr::addr_of!(USER_STACK) as u64 + core::mem::size_of::<UserStack>() as u64;
    let entry = user_app_entry as *const () as u64;
    core::arch::asm!(
        "msr sp_el0, {sp}",
        "msr elr_el1, {entry}",
        // SPSR_EL1 = 0x0: EL0t mode, DAIF unmasked (IRQs enabled in userspace)
        "msr spsr_el1, {spsr}",
        "eret",
        sp = in(reg) stack_top,
        entry = in(reg) entry,
        spsr = in(reg) 0u64,
        options(noreturn)
    );
}

#[inline(never)]
fn sys_write(msg: &str) {
    unsafe {
        core::arch::asm!(
            "svc #0",
            in("x8") SYS_WRITE,
            in("x0") msg.as_ptr(),
            in("x1") msg.len(),
            lateout("x0") _,
            options(nostack, preserves_flags)
        );
    }
}

#[inline(never)]
fn sys_exit(code: u64) -> ! {
    unsafe {
        core::arch::asm!(
            "svc #0",
            in("x8") SYS_EXIT,
            in("x0") code,
            options(noreturn)
        );
    }
}

/// First unprivileged EL0 userspace program running on NEW_OS!
extern "C" fn user_app_entry() -> ! {
    sys_write("[el0] hello from unprivileged userspace via SVC #0!\n");
    sys_exit(0);
}
