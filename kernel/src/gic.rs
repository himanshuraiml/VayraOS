//! Minimal ARM GICv3 driver for QEMU `virt` (`-machine virt,gic-version=3`).
//!
//! Configures the Distributor (`0x0800_0000`), Core 0 Redistributor (`0x080A_0000`),
//! and system-register CPU interface (`ICC_*_EL1`) to deliver PPI 27 (ARM Generic
//! Virtual Timer) so a sleeping CPU wakes cleanly from `WFI`.

use core::ptr::{read_volatile, write_volatile};

pub const TIMER_PPI_IRQ: u32 = 27;

const GICD_BASE: usize = 0x0800_0000;
const GICR_BASE: usize = 0x080A_0000;
const GICR_SGI_BASE: usize = GICR_BASE + 0x1_0000;

const GICD_CTLR: usize = GICD_BASE + 0x0000;
const GICR_WAKER: usize = GICR_BASE + 0x0014;
const GICR_IGROUPR0: usize = GICR_SGI_BASE + 0x0080;
const GICR_ISENABLER0: usize = GICR_SGI_BASE + 0x0100;
const GICR_IPRIORITYR: usize = GICR_SGI_BASE + 0x0400;

/// Initializes GICv3 for Group 1 Non-Secure interrupts on Core 0 and enables PPI 27.
///
/// # Safety
/// Must be called once during single-core early boot at EL1 with Device MMIO mapped.
pub unsafe fn init() {
    // 1. Enable Distributor Affinity Routing (ARE_NS=bit 4) + Group 1 NS (bit 1).
    write_volatile(GICD_CTLR as *mut u32, (1 << 4) | (1 << 1));

    // 2. Wake Core 0 Redistributor (clear ProcessorSleep bit 1, wait for ChildrenAsleep bit 2 == 0).
    let mut waker = read_volatile(GICR_WAKER as *const u32);
    waker &= !(1 << 1);
    write_volatile(GICR_WAKER as *mut u32, waker);
    while (read_volatile(GICR_WAKER as *const u32) & (1 << 2)) != 0 {
        core::hint::spin_loop();
    }

    // 3. Configure PPI 27 (virtual timer) as Group 1 NS, priority 0x80, enabled.
    let igroup = read_volatile(GICR_IGROUPR0 as *const u32) | (1 << TIMER_PPI_IRQ);
    write_volatile(GICR_IGROUPR0 as *mut u32, igroup);
    write_volatile((GICR_IPRIORITYR + TIMER_PPI_IRQ as usize) as *mut u8, 0x80);
    write_volatile(GICR_ISENABLER0 as *mut u32, 1 << TIMER_PPI_IRQ);

    // 4. Enable GICv3 CPU interface system registers (`ICC_*_EL1`).
    let mut sre: u64;
    core::arch::asm!("mrs {}, S3_0_C12_C12_5", out(reg) sre, options(nomem, nostack)); // ICC_SRE_EL1
    sre |= 1;
    core::arch::asm!(
        "msr S3_0_C12_C12_5, {sre}", // ICC_SRE_EL1
        "isb",
        "msr S3_0_C4_C6_0, {pmr}",   // ICC_PMR_EL1 = 0xFF (allow all priorities)
        "msr S3_0_C12_C12_7, {en}",  // ICC_IGRPEN1_EL1 = 1 (enable Group 1 IRQs)
        "isb",
        sre = in(reg) sre,
        pmr = in(reg) 0xFFu64,
        en = in(reg) 1u64,
        options(nostack, preserves_flags)
    );
}

/// Acknowledges the highest-priority pending Group 1 IRQ (`ICC_IAR1_EL1`).
#[inline]
pub fn ack_irq() -> u32 {
    let iar: u64;
    unsafe {
        core::arch::asm!("mrs {}, S3_0_C12_C12_0", out(reg) iar, options(nomem, nostack));
    }
    (iar & 0x00FF_FFFF) as u32
}

/// Signals End-of-Interrupt for `irq` (`ICC_EOIR1_EL1`).
#[inline]
pub fn eoi(irq: u32) {
    unsafe {
        core::arch::asm!(
            "msr S3_0_C12_C12_1, {}",
            in(reg) irq as u64,
            options(nostack, preserves_flags)
        );
    }
}
