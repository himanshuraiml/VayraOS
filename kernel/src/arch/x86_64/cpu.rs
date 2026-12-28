//! What every processor of a PC needs before it can run the kernel, and its special
//! instructions.

use core::arch::asm;
use core::cell::UnsafeCell;

use super::smp::MAX_CPUS;

pub const KERNEL_CODE: u16 = 0x08;
pub const KERNEL_DATA: u16 = 0x10;
pub const USER_DATA: u16 = 0x18 | 3;
pub const USER_CODE: u16 = 0x20 | 3;
/// Each CPU has a descriptor of 16 bytes from here on, which also tells it its number.
const FIRST_TASK: u16 = 0x28;
/// Stack in the task segment for faults that must not use the current one.
pub const FAULT_STACK: u8 = 1;
const FAULT_STACK_SIZE: usize = 8 * 1024;

pub unsafe fn out8(port: u16, value: u8) {
    asm!("out dx, al", in("dx") port, in("al") value, options(nomem, nostack, preserves_flags));
}

pub unsafe fn in8(port: u16) -> u8 {
    let value;
    asm!("in al, dx", in("dx") port, out("al") value, options(nomem, nostack, preserves_flags));
    value
}

pub unsafe fn out16(port: u16, value: u16) {
    asm!("out dx, ax", in("dx") port, in("ax") value, options(nomem, nostack, preserves_flags));
}

pub unsafe fn in16(port: u16) -> u16 {
    let value;
    asm!("in ax, dx", in("dx") port, out("ax") value, options(nomem, nostack, preserves_flags));
    value
}

pub unsafe fn out32(port: u16, value: u32) {
    asm!("out dx, eax", in("dx") port, in("eax") value, options(nomem, nostack, preserves_flags));
}

pub unsafe fn in32(port: u16) -> u32 {
    let value;
    asm!("in eax, dx", in("dx") port, out("eax") value, options(nomem, nostack, preserves_flags));
    value
}

pub unsafe fn read_msr(msr: u32) -> u64 {
    let (low, high): (u32, u32);
    asm!("rdmsr", in("ecx") msr, out("eax") low, out("edx") high, options(nomem, nostack, preserves_flags));
    (high as u64) << 32 | low as u64
}

pub unsafe fn write_msr(msr: u32, value: u64) {
    asm!("wrmsr", in("ecx") msr, in("eax") value as u32, in("edx") (value >> 32) as u32,
        options(nostack, preserves_flags));
}

/// `[eax, ebx, ecx, edx]`; all zero if the processor does not know this question.
pub fn cpuid(leaf: u32, part: u32) -> [u32; 4] {
    let ask = |leaf, part| {
        let r = core::arch::x86_64::__cpuid_count(leaf, part);
        [r.eax, r.ebx, r.ecx, r.edx]
    };
    if ask(leaf & 0x8000_0000, 0)[0] < leaf { [0; 4] } else { ask(leaf, part) }
}

/// The counter that runs all the time.
pub fn ticks() -> u64 {
    let (low, high): (u32, u32);
    unsafe { asm!("lfence", "rdtsc", out("eax") low, out("edx") high, options(nomem, nostack, preserves_flags)) };
    (high as u64) << 32 | low as u64
}

#[repr(C, packed(4))]
#[derive(Clone, Copy)]
struct Task {
    reserved: u32,
    /// For interrupts of programs.
    stack: u64,
    more: [u64; 3],
    fault_stacks: [u64; 7],
    reserved2: [u32; 2],
    reserved3: u16,
    /// Beyond the end: programs may use no ports.
    ports: u16,
}

const _: () = assert!(size_of::<Task>() == 104);

#[repr(C, align(16))]
struct Tables {
    segments: [u64; 5 + 2 * MAX_CPUS],
    tasks: [Task; MAX_CPUS],
    fault_stacks: [[u8; FAULT_STACK_SIZE]; MAX_CPUS],
    /// What the register for thread data holds.
    thread_data: [u64; MAX_CPUS],
}

struct TablesCell(UnsafeCell<Tables>);
// Each CPU only changes its own part.
unsafe impl Sync for TablesCell {}
static TABLES: TablesCell = TablesCell(UnsafeCell::new(Tables {
    segments: {
        let mut s = [0; 5 + 2 * MAX_CPUS];
        s[1] = 0x00AF_9B00_0000_FFFF;
        s[2] = 0x00CF_9300_0000_FFFF;
        s[3] = 0x00CF_F300_0000_FFFF;
        s[4] = 0x00AF_FB00_0000_FFFF;
        s
    },
    tasks: [Task {
        reserved: 0,
        stack: 0,
        more: [0; 3],
        fault_stacks: [0; 7],
        reserved2: [0; 2],
        reserved3: 0,
        ports: size_of::<Task>() as u16,
    }; MAX_CPUS],
    fault_stacks: [[0; FAULT_STACK_SIZE]; MAX_CPUS],
    thread_data: [0; MAX_CPUS],
}));

#[repr(C, packed)]
struct TablePointer {
    limit: u16,
    address: u64,
}

const EFER: u32 = 0xC000_0080;
const PAT: u32 = 0x277;
const FS_BASE: u32 = 0xC000_0100;

/// Makes this processor CPU number `index`.
///
/// # Safety
/// Call once on each CPU, before anything uses [`id`], locks, or handles interrupts.
pub unsafe fn init(index: usize) {
    let t = TABLES.0.get();
    let task = core::ptr::addr_of_mut!((*t).tasks[index]);
    let fault_stack = core::ptr::addr_of!((*t).fault_stacks[index]) as u64 + FAULT_STACK_SIZE as u64;
    let mut stacks = [0; 7];
    stacks[FAULT_STACK as usize - 1] = fault_stack;
    (*task).fault_stacks = stacks;
    let (at, limit) = (task as u64, size_of::<Task>() as u64 - 1);
    // Available 64-bit task segment.
    let low = limit | (at & 0xFF_FFFF) << 16 | 0x89 << 40 | (at >> 24 & 0xFF) << 56;
    (*t).segments[5 + 2 * index] = low;
    (*t).segments[6 + 2 * index] = at >> 32;

    let pointer = TablePointer {
        limit: size_of_val(&(*t).segments) as u16 - 1,
        address: core::ptr::addr_of!((*t).segments) as u64,
    };
    asm!(
        "lgdt [{pointer}]",
        "push {code}",
        "lea {tmp}, [rip + 2f]",
        "push {tmp}",
        "retfq",
        "2:",
        "mov ds, {data:e}",
        "mov es, {data:e}",
        "mov ss, {data:e}",
        "mov fs, {zero:e}",
        "mov gs, {zero:e}",
        "ltr {task:x}",
        pointer = in(reg) &pointer,
        code = in(reg) KERNEL_CODE as u64,
        data = in(reg) KERNEL_DATA as u32,
        zero = in(reg) 0u32,
        task = in(reg) FIRST_TASK + 16 * index as u16,
        tmp = out(reg) _,
    );
    write_msr(FS_BASE, 0);

    // No execution where the page tables forbid it.
    write_msr(EFER, read_msr(EFER) | 1 << 11);
    // As at the start, but the fifth kind of memory gathers writes, for the screen.
    write_msr(PAT, 0x0007_0401_0007_0406);
    // The kernel obeys write protection too. Floating point works, without surprises.
    let mut cr0: u64;
    asm!("mov {}, cr0", out(reg) cr0, options(nomem, nostack));
    cr0 = cr0 & !(1 << 2 | 1 << 3 | 1 << 18) | 1 << 1 | 1 << 5 | 1 << 16;
    asm!("mov cr0, {}", in(reg) cr0, options(nostack));
    let mut cr4: u64;
    asm!("mov {}, cr4", out(reg) cr4, options(nomem, nostack));
    // Global pages, SSE. No AVX, whose registers the kernel would not save, and no
    // timing or segment instructions for programs.
    cr4 = cr4 & !(1 << 2 | 1 << 16 | 1 << 17 | 1 << 18) | 1 << 7 | 1 << 9 | 1 << 10;
    let features = cpuid(7, 0)[1];
    // The kernel can neither run nor touch memory of programs by accident.
    cr4 |= ((features >> 7 & 1) as u64) << 20 | ((features >> 20 & 1) as u64) << 21;
    // Programs cannot find out where the kernel's tables are.
    cr4 |= ((cpuid(7, 0)[2] >> 2 & 1) as u64) << 11;
    asm!("mov cr4, {}", in(reg) cr4, options(nostack));
}

/// This CPU's index. Stable only while interrupts are masked.
pub fn id() -> usize {
    let task: u64;
    unsafe { asm!("str {}", out(reg) task, options(nomem, nostack, preserves_flags)) };
    (task as u16).wrapping_sub(FIRST_TASK) as usize / 16
}

/// Prepares this CPU for running a program: where its next interrupt puts its state, and
/// the address of the thread's data.
///
/// # Safety
/// `stack` must be the end of the kernel stack of the task that runs next.
pub unsafe fn before_program(stack: u64, thread_data: u64) {
    let t = TABLES.0.get();
    let me = id();
    (*t).tasks[me].stack = stack;
    if (*t).thread_data[me] != thread_data {
        (*t).thread_data[me] = thread_data;
        write_msr(FS_BASE, thread_data);
    }
}

/// # Safety
/// `table` must be a valid interrupt table that stays in place.
pub unsafe fn load_interrupt_table(table: *const u8, len: usize) {
    let pointer = TablePointer { limit: len as u16 - 1, address: table as u64 };
    asm!("lidt [{}]", in(reg) &pointer, options(readonly, nostack, preserves_flags));
}
