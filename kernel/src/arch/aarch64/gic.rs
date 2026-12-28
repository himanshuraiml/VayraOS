//! Minimal ARM GICv3 driver for QEMU `virt` (`-machine virt,gic-version=3`).
//!
//! Delivers each CPU's timer (PPI 27), device interrupts (SPIs, all to the boot CPU)
//! and CPU-to-CPU signals (SGIs).

use core::ptr::{read_volatile, write_volatile};

pub const TIMER_PPI_IRQ: u32 = 27;
/// Asks another CPU to look for work.
pub const SGI_RESCHEDULE: u32 = 0;
/// Stops another CPU for good (kernel panic).
pub const SGI_HALT: u32 = 1;

const GICD_BASE: usize = 0x0800_0000;
const GICR_BASE: usize = 0x080A_0000;
const GICR_STRIDE: usize = 0x2_0000;

const GICD_CTLR: usize = GICD_BASE;
const GICD_IGROUPR: usize = GICD_BASE + 0x0080;
const GICD_ISENABLER: usize = GICD_BASE + 0x0100;
const GICD_IPRIORITYR: usize = GICD_BASE + 0x0400;
const GICD_ICFGR: usize = GICD_BASE + 0x0C00;
const GICD_IROUTER: usize = GICD_BASE + 0x6000;
const GICR_TYPER: usize = 0x0008;
const GICR_WAKER: usize = 0x0014;
const GICR_IGROUPR0: usize = 0x1_0080;
const GICR_ISENABLER0: usize = 0x1_0100;
const GICR_IPRIORITYR: usize = 0x1_0400;

/// Finds this CPU's Redistributor by hardware id.
unsafe fn redistributor() -> usize {
    let mpidr = super::smp::hardware_id();
    let wanted = (mpidr >> 32 << 24 | mpidr & 0xFF_FFFF) as u32;
    let mut base = GICR_BASE;
    loop {
        let typer = read_volatile((base + GICR_TYPER) as *const u64);
        if (typer >> 32) as u32 == wanted {
            return base;
        }
        assert!(typer & (1 << 4) == 0, "no interrupt redistributor for this CPU");
        base += GICR_STRIDE;
    }
}

/// Enables a device interrupt and routes it to the calling CPU.
///
/// # Safety
/// `irq` must be a shared interrupt (32..1020) whose handler is ready.
pub unsafe fn enable_device_irq(irq: u32, edge_triggered: bool) {
    let n = irq as usize;
    let (word, bit) = (n / 32 * 4, 1u32 << (n % 32));
    let group = (GICD_IGROUPR + word) as *mut u32;
    write_volatile(group, read_volatile(group) | bit);
    write_volatile((GICD_IPRIORITYR + n) as *mut u8, 0x80);
    let config = (GICD_ICFGR + n / 16 * 4) as *mut u32;
    let edge = 0b10 << (n % 16 * 2);
    let others = read_volatile(config) & !edge;
    write_volatile(config, others | if edge_triggered { edge } else { 0 });
    write_volatile((GICD_IROUTER + n * 8) as *mut u64, super::smp::hardware_id());
    write_volatile((GICD_ISENABLER + word) as *mut u32, bit);
}

/// Sends signal `sgi` to the CPU with the given hardware id.
pub fn send_sgi(sgi: u32, affinity: u64) {
    let aff = |level: u64| affinity >> level & 0xFF;
    let value = aff(32) << 48 | aff(16) << 32 | (sgi as u64) << 24 | aff(8) << 16 | 1 << aff(0);
    unsafe {
        core::arch::asm!(
            "dsb ishst",
            "msr S3_0_C12_C11_5, {}", // ICC_SGI1R_EL1
            "isb",
            in(reg) value,
            options(nostack, preserves_flags)
        );
    }
}

/// Initializes the Distributor and the boot CPU's interrupt interface.
///
/// # Safety
/// Must be called once during single-core early boot at EL1 with Device MMIO mapped.
pub unsafe fn init() {
    // 1. Enable Distributor Affinity Routing (ARE_NS=bit 4) + Group 1 NS (bit 1).
    write_volatile(GICD_CTLR as *mut u32, (1 << 4) | (1 << 1));

    init_cpu();
}

/// Enables timer interrupts and signals on the calling CPU.
///
/// # Safety
/// Must be called once per CPU at EL1, after [`init`] ran on the boot CPU.
pub unsafe fn init_cpu() {
    let gicr = redistributor();
    // 2. Wake this CPU's Redistributor (clear ProcessorSleep bit 1, wait for ChildrenAsleep bit 2 == 0).
    let mut waker = read_volatile((gicr + GICR_WAKER) as *const u32);
    waker &= !(1 << 1);
    write_volatile((gicr + GICR_WAKER) as *mut u32, waker);
    while (read_volatile((gicr + GICR_WAKER) as *const u32) & (1 << 2)) != 0 {
        core::hint::spin_loop();
    }

    // 3. Timer and signals: Group 1 NS, priority 0x80, enabled.
    let mut enable = 0;
    for irq in [SGI_RESCHEDULE, SGI_HALT, TIMER_PPI_IRQ] {
        write_volatile((gicr + GICR_IPRIORITYR + irq as usize) as *mut u8, 0x80);
        enable |= 1 << irq;
    }
    let group = (gicr + GICR_IGROUPR0) as *mut u32;
    write_volatile(group, read_volatile(group) | enable);
    write_volatile((gicr + GICR_ISENABLER0) as *mut u32, enable);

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
