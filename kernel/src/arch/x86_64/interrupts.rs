//! Interrupts, faults and system calls of a PC.
//!
//! As on ARM, each saves the **complete** state of the CPU into a [`TrapFrame`] on the
//! current kernel stack, the handler returns the frame to resume, and the assembly releases
//! the kernel lock only after moving to the resumed task's stack.

use core::cell::UnsafeCell;

use super::{apic, cpu, input, mmu, net, random, timer, uart, xhci};
use super::blk;
use crate::proc::{self, Resume};
use crate::serial;

#[repr(C, align(16))]
pub struct TrapFrame {
    /// As saved by `fxsave`.
    floats: [u8; 512],
    thread_data: u64,
    _pad: u64,
    /// r15 to r8, rbp, rdi, rsi, rdx, rcx, rbx, rax
    regs: [u64; 15],
    vector: u64,
    error: u64,
    rip: u64,
    cs: u64,
    flags: u64,
    rsp: u64,
    ss: u64,
}

// The assembly below hard-codes this size.
const _: () = assert!(size_of::<TrapFrame>() == 704);

const R10: usize = 5;
const R8: usize = 7;
const RDI: usize = 9;
const RSI: usize = 10;
const RDX: usize = 11;
const RAX: usize = 14;

const INTERRUPTS_ON: u64 = 1 << 9;

impl TrapFrame {
    fn empty() -> Self {
        let mut frame: Self = unsafe { core::mem::zeroed() };
        // No floating point operation stops the program.
        frame.floats[..2].copy_from_slice(&0x37Fu16.to_le_bytes());
        frame.floats[24..28].copy_from_slice(&0x1F80u32.to_le_bytes());
        frame.flags = INTERRUPTS_ON | 2;
        frame
    }

    /// A program (or a thread of one) about to start: all other registers are zero, and
    /// interrupts are enabled.
    pub fn program(entry: u64, stack: u64, args: [u64; 3], tls: u64) -> Self {
        // Processors refuse such addresses while still in the kernel. The program is to
        // crash instead, which it does at 0.
        let possible = |a: u64| if a < 1 << 47 { a } else { 0 };
        let mut frame = Self::empty();
        [frame.regs[RDI], frame.regs[RSI], frame.regs[RDX]] = args;
        frame.rip = possible(entry);
        frame.cs = cpu::USER_CODE as u64;
        // As if it had been called.
        frame.rsp = stack.wrapping_sub(8);
        frame.ss = cpu::USER_DATA as u64;
        frame.thread_data = possible(tls);
        frame
    }

    /// A task of the kernel about to start on `stack`, with interrupts enabled.
    pub fn kernel(entry: extern "C" fn() -> !, stack: usize) -> Self {
        let mut frame = Self::empty();
        frame.rip = entry as usize as u64;
        frame.cs = cpu::KERNEL_CODE as u64;
        frame.rsp = stack as u64 - 8;
        frame.ss = cpu::KERNEL_DATA as u64;
        frame
    }

    pub fn number(&self) -> u64 {
        self.regs[RAX]
    }

    pub fn args(&self) -> [u64; 5] {
        [RDI, RSI, RDX, R10, R8].map(|r| self.regs[r])
    }

    pub fn set_status(&mut self, value: u64) {
        self.regs[RAX] = value;
    }

    pub fn set_results(&mut self, values: [u64; 3]) {
        [self.regs[RAX], self.regs[RSI], self.regs[RDX]] = values;
    }

    pub fn pc(&self) -> u64 {
        self.rip
    }

    /// Makes the same system call again, with its arguments untouched.
    pub fn repeat_call(&mut self) {
        self.rip -= 2;
    }

    fn is_program(&self) -> bool {
        self.cs & 3 != 0
    }
}

pub const TIMER: u8 = 0x40;
pub const RESCHEDULE: u8 = 0x41;
pub const HALT: u8 = 0x42;
pub const FORGET: u8 = 0x43;
/// The old interrupts 0 to 15 of a PC, which are also events 0 to 15.
pub const FIRST_OLD: u8 = 0x50;
/// For PCI devices: events 16 to 31.
pub const FIRST_PCI: u8 = 0x60;
const SYSTEM_CALL: u8 = 0x80;
pub const SPURIOUS: u8 = 0xFF;

extern "C" {
    static __trap_stubs: u8;
}

/// In the order of the stubs below, which are 16 bytes apart.
fn stub_of(vector: u8) -> Option<usize> {
    match vector {
        0..=31 => Some(vector as usize),
        0x40..=0x7F => Some(32 + vector as usize - 0x40),
        SYSTEM_CALL => Some(96),
        SPURIOUS => Some(97),
        _ => None,
    }
}

struct Table(UnsafeCell<[[u64; 2]; 256]>);
unsafe impl Sync for Table {}
static TABLE: Table = Table(UnsafeCell::new([[0; 2]; 256]));

/// Fills the table of interrupts. Call it once.
///
/// # Safety
/// Only during single-core early boot.
pub unsafe fn init() {
    let table = &mut *TABLE.0.get();
    for (vector, entry) in table.iter_mut().enumerate() {
        let Some(stub) = stub_of(vector as u8) else { continue };
        let at = core::ptr::addr_of!(__trap_stubs) as u64 + 16 * stub as u64;
        // Faults that may come at any moment, or when the stack is broken.
        let stack = if matches!(vector, 2 | 8 | 18) { cpu::FAULT_STACK } else { 0 };
        let who = if vector == SYSTEM_CALL as usize { 3 } else { 0 };
        // An interrupt gate: masks interrupts.
        let kind = 0x8E | who << 5;
        entry[0] = at & 0xFFFF | (cpu::KERNEL_CODE as u64) << 16 | (stack as u64) << 32 | kind << 40
            | (at >> 16 & 0xFFFF) << 48;
        entry[1] = at >> 32;
    }
    init_cpu();
}

/// # Safety
/// After [`init`], once on each other CPU.
pub unsafe fn init_cpu() {
    cpu::load_interrupt_table(TABLE.0.get().cast(), size_of::<Table>());
}

const DATA_ABORT: u64 = 0x24;
const CODE_ABORT: u64 = 0x20;
const UNDEFINED: u64 = 0x00;
const ARITHMETIC: u64 = 0x2C;
const BREAKPOINT: u64 = 0x3C;

/// The kind of fault, with the numbers of ARM (see `abi::syscall::fault_class`).
fn class_of(vector: u64, error: u64) -> u64 {
    match vector {
        14 if error & 1 << 4 != 0 => CODE_ABORT,
        12 | 14 | 17 => DATA_ABORT,
        0 | 4 | 5 | 16 | 19 => ARITHMETIC,
        1 | 3 => BREAKPOINT,
        _ => UNDEFINED,
    }
}

/// See the module docs for what happens after this.
#[no_mangle]
unsafe extern "C" fn rust_trap(frame: *mut TrapFrame) -> Resume {
    let f = &mut *frame;
    let resume = match f.vector as u8 {
        SYSTEM_CALL => proc::syscall(frame),
        0..=31 => {
            let address: u64;
            core::arch::asm!("mov {}, cr2", out(reg) address, options(nomem, nostack, preserves_flags));
            if !f.is_program() || matches!(f.vector, 2 | 8 | 18) {
                panic!("fault {} error={:#x} at {:#x} (kernel begins at {:#x}), address {:#x}",
                    f.vector, f.error, f.rip, mmu::kernel_start(), address);
            }
            proc::fault(frame, class_of(f.vector, f.error), address)
        }
        vector => {
            if vector == HALT {
                super::halt();
            }
            if vector == FORGET {
                super::answer_forget();
            }
            if vector == TIMER {
                timer::disarm();
            }
            let event = match vector.checked_sub(FIRST_OLD) {
                Some(n @ 0..=31) => device(n),
                _ => None,
            };
            if vector != SPURIOUS {
                apic::finish();
            }
            proc::on_interrupt(frame, event)
        }
    };
    let next = resume.frame;
    if (*next).is_program() {
        cpu::before_program(next as u64 + size_of::<TrapFrame>() as u64, (*next).thread_data);
    }
    resume
}

/// Quiets a device, and returns the event for those who wait for it.
fn device(n: u8) -> Option<u64> {
    match n {
        uart::IRQ => {
            uart::acknowledge();
            serial::receive();
            return Some(proc::EVENT_SERIAL);
        }
        input::KEYBOARD_IRQ | input::MOUSE_IRQ => {
            input::receive();
            random::note_time();
        }
        blk::EVENT => blk::acknowledge(),
        net::EVENT => net::acknowledge(),
        xhci::EVENT => xhci::acknowledge(),
        _ => {}
    }
    Some(1 << n)
}

core::arch::global_asm!(
    r#"
.macro STUB vector, has_error
    .balign 16
    .if \has_error == 0
    push 0
    .endif
    push \vector
    jmp __trap_common
.endm

.section .text.traps, "ax"
.balign 16
.global __trap_stubs
__trap_stubs:
.irp v, 0,1,2,3,4,5,6,7
    STUB \v, 0
.endr
    STUB 8, 1
    STUB 9, 0
.irp v, 10,11,12,13,14
    STUB \v, 1
.endr
    STUB 15, 0
    STUB 16, 0
    STUB 17, 1
.irp v, 18,19,20
    STUB \v, 0
.endr
    STUB 21, 1
.irp v, 22,23,24,25,26,27,28
    STUB \v, 0
.endr
    STUB 29, 1
    STUB 30, 1
    STUB 31, 0
.irp v, 0x40,0x41,0x42,0x43,0x44,0x45,0x46,0x47,0x48,0x49,0x4A,0x4B,0x4C,0x4D,0x4E,0x4F
    STUB \v, 0
.endr
.irp v, 0x50,0x51,0x52,0x53,0x54,0x55,0x56,0x57,0x58,0x59,0x5A,0x5B,0x5C,0x5D,0x5E,0x5F
    STUB \v, 0
.endr
.irp v, 0x60,0x61,0x62,0x63,0x64,0x65,0x66,0x67,0x68,0x69,0x6A,0x6B,0x6C,0x6D,0x6E,0x6F
    STUB \v, 0
.endr
.irp v, 0x70,0x71,0x72,0x73,0x74,0x75,0x76,0x77,0x78,0x79,0x7A,0x7B,0x7C,0x7D,0x7E,0x7F
    STUB \v, 0
.endr
    STUB 0x80, 0
    STUB 0xFF, 0
    .balign 16

__trap_common:
    push rax
    push rbx
    push rcx
    push rdx
    push rsi
    push rdi
    push rbp
    push r8
    push r9
    push r10
    push r11
    push r12
    push r13
    push r14
    push r15
    sub  rsp, 528
    fxsave64 [rsp]
    cld

    mov  rdi, rsp
    call rust_trap
    mov  rsp, rax                   /* resume whichever task the kernel chose */
    test rdx, rdx                   /* now off the old stack: release the lock, if there is one */
    jz   __trap_no_lock
    inc  dword ptr [rdx + 4]
__trap_no_lock:

    fxrstor64 [rsp]
    add  rsp, 528
    pop  r15
    pop  r14
    pop  r13
    pop  r12
    pop  r11
    pop  r10
    pop  r9
    pop  r8
    pop  rbp
    pop  rdi
    pop  rsi
    pop  rdx
    pop  rcx
    pop  rbx
    pop  rax
    add  rsp, 16
    iretq
"#
);
