//! Starts the other CPUs through PSCI firmware calls.

use core::cell::UnsafeCell;

use new_os_hal::psci::{PSCI_CPU_ON_64, PSCI_SYSTEM_OFF, PSCI_SYSTEM_RESET};
use new_os_hal::TicklessTimer;

use super::timer::ArmGenericTimer;
use super::{gic, interrupts, mmu};
use crate::proc;
use crate::serial::kprintln;

pub const MAX_CPUS: usize = 8;
const STACK_SIZE: usize = 16 * 1024;

/// One stack per CPU for its idle loop (and for bringing up secondary CPUs).
#[repr(C, align(16))]
struct CpuStacks(UnsafeCell<[[u8; STACK_SIZE]; MAX_CPUS]>);
unsafe impl Sync for CpuStacks {}
static CPU_STACKS: CpuStacks = CpuStacks(UnsafeCell::new([[0; STACK_SIZE]; MAX_CPUS]));

pub fn idle_stack_top(cpu: usize) -> usize {
    CPU_STACKS.0.get() as usize + (cpu + 1) * STACK_SIZE
}

/// This CPU's index. Stable only while interrupts are masked.
pub fn cpu_id() -> usize {
    let id: usize;
    unsafe {
        core::arch::asm!("mrs {}, tpidr_el1", out(reg) id, options(nomem, nostack, preserves_flags))
    };
    id
}

/// # Safety
/// Must run once on the boot CPU before anything uses [`cpu_id`].
pub unsafe fn init_boot_cpu() {
    core::arch::asm!("msr tpidr_el1, xzr", options(nomem, nostack));
}

/// The number that the hardware knows this CPU by.
pub fn hardware_id() -> u64 {
    let mpidr: u64;
    unsafe { core::arch::asm!("mrs {}, mpidr_el1", out(reg) mpidr, options(nomem, nostack)) };
    mpidr & 0xFF_00FF_FFFF
}

/// Asks the firmware to turn the machine off or to start it anew. Returns if it refuses.
pub fn power(restart: bool, use_smc: bool) {
    let function = if restart { PSCI_SYSTEM_RESET } else { PSCI_SYSTEM_OFF };
    unsafe {
        if use_smc {
            core::arch::asm!("smc #0", inout("x0") function => _, clobber_abi("C"));
        } else {
            core::arch::asm!("hvc #0", inout("x0") function => _, clobber_abi("C"));
        }
    }
}

fn cpu_on(target: u64, entry: u64, context: u64, use_smc: bool) -> i64 {
    let mut result = PSCI_CPU_ON_64;
    macro_rules! firmware_call {
        ($insn:literal) => {
            core::arch::asm!(
                $insn,
                inout("x0") result,
                inout("x1") target => _,
                inout("x2") entry => _,
                inout("x3") context => _,
                clobber_abi("C"),
            )
        };
    }
    unsafe {
        if use_smc {
            firmware_call!("smc #0")
        } else {
            firmware_call!("hvc #0")
        }
    }
    result as i64
}

/// Starts every CPU in `cpus` except the calling one. A CPU that fails to start is
/// reported and left out.
pub fn start_secondaries(cpus: &[u64], use_smc: bool) {
    extern "C" {
        static __secondary_entry: u8;
    }
    let entry = core::ptr::addr_of!(__secondary_entry) as u64;
    let me = hardware_id();
    let mut index = 1;
    for &target in cpus.iter().filter(|c| **c != me) {
        if index == MAX_CPUS {
            kprintln!("[smp] only the first {} CPUs are used", MAX_CPUS);
            break;
        }
        let status = cpu_on(target, entry, index as u64, use_smc);
        if status != 0 {
            kprintln!("[smp] CPU {:#x} did not start (PSCI error {})", target, status);
            continue;
        }
        let timer = ArmGenericTimer::init();
        let deadline = timer.now_ns() + 1_000_000_000;
        while !proc::is_online(index) {
            if timer.now_ns() > deadline {
                // It may still wake up later and use this index, so stop here.
                kprintln!("[smp] CPU {:#x} is not responding", target);
                return;
            }
            core::hint::spin_loop();
        }
        index += 1;
    }
}

#[no_mangle]
unsafe extern "C" fn secondary_main() -> ! {
    interrupts::init_vectors();
    gic::init_cpu();
    proc::run_idle_cpu()
}

// Runs with the MMU off, so it touches no memory until translation is enabled.
core::arch::global_asm!(
    r#"
.section .text.secondary, "ax"
.balign 4
.global __secondary_entry
__secondary_entry:
    mov  x19, x0
    mrs  x1, CurrentEL
    cmp  x1, #0b1000
    b.ne 1f
    mov  x1, #(1 << 31)
    msr  hcr_el2, x1
    /* Give EL1 the interrupt controller registers and the timers. */
    mov     x1, #0xf
    msr     S3_4_C12_C9_5, x1       /* ICC_SRE_EL2 */
    isb
    mov     x1, #3
    msr     cnthctl_el2, x1
    msr     cntvoff_el2, xzr
    mov  x1, #0x3c5
    msr  spsr_el2, x1
    adr  x1, 1f
    msr  elr_el2, x1
    eret
1:  mov  x1, #(3 << 20)
    msr  cpacr_el1, x1
    movz x1, #{mair}
    msr  mair_el1, x1
    movz x1, #{tcr0}
    movk x1, #{tcr1}, lsl #16
    movk x1, #{tcr2}, lsl #32
    msr  tcr_el1, x1
    adrp x1, {l1}
    add  x1, x1, :lo12:{l1}
    msr  ttbr0_el1, x1
    isb
    tlbi vmalle1
    ic   iallu
    dsb  nsh
    isb
    mrs  x1, sctlr_el1
    mov  x2, #{sctlr}
    orr  x1, x1, x2
    msr  sctlr_el1, x1
    isb
    msr  tpidr_el1, x19
    adrp x1, {stacks}
    add  x1, x1, :lo12:{stacks}
    add  x2, x19, #1
    mov  x3, #{stack_size}
    madd x1, x2, x3, x1
    mov  sp, x1
    bl   secondary_main
"#,
    mair = const mmu::MAIR,
    tcr0 = const mmu::TCR & 0xFFFF,
    tcr1 = const (mmu::TCR >> 16) & 0xFFFF,
    tcr2 = const (mmu::TCR >> 32) & 0xFFFF,
    sctlr = const mmu::SCTLR_ENABLE,
    l1 = sym mmu::KERNEL_L1,
    stacks = sym CPU_STACKS,
    stack_size = const STACK_SIZE,
);
