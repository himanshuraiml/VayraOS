//! Starts the other processors of a PC.

use core::cell::UnsafeCell;
use core::sync::atomic::AtomicU32;

use new_os_hal::acpi::Machine;

use super::{apic, cpu, interrupts, mmu, timer};
use crate::proc;
use crate::serial::kprintln;

pub const MAX_CPUS: usize = 8;
const STACK_SIZE: usize = 16 * 1024;

/// One stack per CPU for its idle loop (and for bringing up the other CPUs).
#[repr(C, align(16))]
struct CpuStacks(UnsafeCell<[[u8; STACK_SIZE]; MAX_CPUS]>);
unsafe impl Sync for CpuStacks {}
static CPU_STACKS: CpuStacks = CpuStacks(UnsafeCell::new([[0; STACK_SIZE]; MAX_CPUS]));

pub fn idle_stack_top(cpu: usize) -> usize {
    CPU_STACKS.0.get() as usize + (cpu + 1) * STACK_SIZE
}

pub use super::cpu::id as cpu_id;

/// The number that the hardware knows this CPU by.
pub fn hardware_id() -> u64 {
    apic::id() as u64
}

/// Every processor starts like the first PC: with 16 bits, at the start of a page below
/// 1 MiB. This is all that happens there. The numbers it needs follow at [`WORDS`].
const FIRST_STEPS: [u8; 67] = [
    0xFA, // cli
    0xFC, // cld
    0x8C, 0xC8, // mov ax, cs
    0x8E, 0xD8, // mov ds, ax
    0x66, 0x31, 0xDB, // xor ebx, ebx
    0x89, 0xC3, // mov bx, ax
    0x66, 0xC1, 0xE3, 0x04, // shl ebx, 4            the address of this page
    0x66, 0x0F, 0x01, 0x16, 0xD8, 0x0F, // lgdt [0xFD8]
    0x66, 0xB8, 0xA0, 0x00, 0x00, 0x00, // mov eax, 0xA0         wide entries, global pages
    0x0F, 0x22, 0xE0, // mov cr4, eax
    0x66, 0xA1, 0xE0, 0x0F, // mov eax, [0xFE0]
    0x0F, 0x22, 0xD8, // mov cr3, eax
    0x66, 0xB9, 0x80, 0x00, 0x00, 0xC0, // mov ecx, 0xC0000080
    0x0F, 0x32, // rdmsr
    0x66, 0x0D, 0x00, 0x09, 0x00, 0x00, // or eax, 0x900         64 bits, no execution where forbidden
    0x0F, 0x30, // wrmsr
    0x66, 0xB8, 0x11, 0x00, 0x01, 0x80, // mov eax, 0x80010011   protection and pages
    0x0F, 0x22, 0xC0, // mov cr0, eax
    0x66, 0xFF, 0x2E, 0xF0, 0x0F, // jmp far [0xFF0]
];
/// Goes on there, with 64 bits.
const NEXT_STEPS: [u8; 11] = [
    0x89, 0xDB, // mov ebx, ebx
    0x48, 0x8B, 0x83, 0xE8, 0x0F, 0x00, 0x00, // mov rax, [rbx + 0xFE8]
    0xFF, 0xE0, // jmp rax
];
const WORDS: usize = 0xFC0;

/// Fills in the page at `page`.
unsafe fn write_first_steps(page: usize) {
    extern "C" {
        static __other_start: u8;
    }
    let steps = [&FIRST_STEPS[..], &NEXT_STEPS].concat();
    core::ptr::copy_nonoverlapping(steps.as_ptr(), page as *mut u8, steps.len());
    let segments = (page + WORDS) as u64;
    let words = [
        // Segments for code and data, and where this list is.
        0,
        0x00AF_9B00_0000_FFFF,
        0x00CF_9300_0000_FFFF,
        segments << 16 | 23,
        mmu::kernel_root(),
        core::ptr::addr_of!(__other_start) as u64,
        (page + FIRST_STEPS.len()) as u64 | (cpu::KERNEL_CODE as u64) << 32,
    ];
    ((page + WORDS) as *mut [u64; 7]).write(words);
}

/// Starts every CPU except the calling one, with code in the free page at `low_page`. A
/// CPU that fails to start is reported and left out.
pub fn start_others(machine: &Machine, low_page: usize) {
    let me = apic::id();
    unsafe { write_first_steps(low_page) };
    mmu::make_code(low_page);
    let mut index = 1;
    for &target in machine.cpus.iter().filter(|c| **c != me) {
        if index == MAX_CPUS {
            kprintln!("[smp] only the first {} CPUs are used", MAX_CPUS);
            break;
        }
        apic::reset(target);
        timer::pause_us(10_000);
        // Real ones may miss the first call; the second does nothing to one that runs.
        for _ in 0..2 {
            apic::start(target, low_page);
            timer::pause_us(200);
        }
        let deadline = timer::now_ns() + 1_000_000_000;
        while !proc::is_online(index) {
            if timer::now_ns() > deadline {
                // It may still wake up later and use this index, so stop here.
                kprintln!("[smp] CPU {} is not responding", target);
                return;
            }
            core::hint::spin_loop();
        }
        index += 1;
    }
}

/// Numbers of the CPUs, in the order in which they start.
static NEXT: AtomicU32 = AtomicU32::new(1);

unsafe extern "sysv64" fn other_main(index: usize) -> ! {
    cpu::init(index);
    interrupts::init_cpu();
    mmu::activate(mmu::kernel_root());
    apic::init_cpu();
    timer::init_cpu();
    proc::run_idle_cpu()
}

core::arch::global_asm!(
    r#"
.section .text.other_start, "ax"
.global __other_start
__other_start:
    mov  edi, 1
    lock xadd dword ptr [rip + {next}], edi
    lea  eax, [edi + 1]
    imul rax, rax, {stack_size}
    lea  rsp, [rip + {stacks}]
    add  rsp, rax
    call {main}
    ud2
"#,
    next = sym NEXT,
    stacks = sym CPU_STACKS,
    stack_size = const STACK_SIZE,
    main = sym other_main,
);
