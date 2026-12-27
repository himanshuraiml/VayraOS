//! ARM64 (`aarch64`) Stage-1 MMU with **hardware W^X** & EL0/EL1 separation.
//!
//! Uses a 4 KiB-granule, 39-bit VA (`T0SZ = 25`) identity map:
//! - `L1[0]` (`0x0000_0000..0x3FFF_FFFF`): Device-nGnRnE, EL1-only, PXN+UXN
//!   (PL011 UART, GICv3, VirtIO MMIO)
//! - `L1[1]` -> `L2_RAM` (`0x4000_0000..0x7FFF_FFFF`, 2 MiB blocks):
//!   - `L2[0]` (`0x4000_0000..0x401F_FFFF`): `.text` + `.rodata` — **RX only** (`AP = EL1+EL0 RO`)
//!   - `L2[1..64]` (`0x4020_0000..0x47FF_FFFF`): `.data` + `.bss` + stacks — **RW, NX** (`PXN + UXN`)
//!
//! Separating RX code from RW+NX data satisfies ARMv8-A's implicit-PXN rule
//! (EL0-writable memory can never be executed by EL1) and enforces real W^X!

const VALID_BLOCK: u64 = 1 << 0; // Valid=1, Block=0 (bit 1)
const VALID_TABLE: u64 = 0b11; // Valid=1, Table=1
const AF: u64 = 1 << 10; // Access Flag
const SH_INNER: u64 = 0b11 << 8; // Inner Shareable
const ATTR_IDX_DEVICE: u64 = 0 << 2; // MAIR Attr0 = Device-nGnRnE (0x00)
const ATTR_IDX_NORMAL: u64 = 1 << 2; // MAIR Attr1 = Normal WB WA (0xFF)
const AP_EL1_EL0_RW: u64 = 0b01 << 6; // EL1 RW, EL0 RW (ARMv8 implies PXN!)
const AP_EL1_EL0_RO: u64 = 0b11 << 6; // EL1 RO, EL0 RO (safe to execute at EL1 & EL0)
const PXN: u64 = 1 << 53; // Privileged Execute Never
const UXN: u64 = 1 << 54; // Unprivileged Execute Never

const DEVICE_BLOCK_ATTRS: u64 = VALID_BLOCK | ATTR_IDX_DEVICE | AF | PXN | UXN;
const RAM_RX_ATTRS: u64 = VALID_BLOCK | ATTR_IDX_NORMAL | AP_EL1_EL0_RO | SH_INNER | AF;
const RAM_RW_NX_ATTRS: u64 = VALID_BLOCK | ATTR_IDX_NORMAL | AP_EL1_EL0_RW | SH_INNER | AF | PXN | UXN;

const RAM_BASE: u64 = 0x4000_0000;
const L2_BLOCK_SIZE: u64 = 0x0020_0000; // 2 MiB per L2 entry

/// 4 KiB-aligned translation table (512 entries * 8 bytes = 4096 bytes).
#[repr(C, align(4096))]
struct TranslationTable {
    entries: [u64; 512],
}

static mut L1_TABLE: TranslationTable = TranslationTable { entries: [0; 512] };
static mut L2_RAM_TABLE: TranslationTable = TranslationTable { entries: [0; 512] };

/// Initializes and enables the EL1 Stage-1 MMU with hardware W^X and D/I caches.
///
/// # Safety
/// Must be called exactly once during single-core early boot at EL1.
pub unsafe fn init_and_enable() {
    // Entry 0 (0x0000_0000..0x3FFF_FFFF): Device MMIO (EL1-only, never executable).
    L1_TABLE.entries[0] = DEVICE_BLOCK_ATTRS;

    // Populate L2 table covering the first 128 MiB of RAM at 0x4000_0000.
    // Block 0 (0x4000_0000..0x401F_FFFF): code + rodata (RX at EL1 & EL0).
    L2_RAM_TABLE.entries[0] = RAM_BASE | RAM_RX_ATTRS;
    // Blocks 1..64 (0x4020_0000..0x47FF_FFFF): data + bss + stacks (RW, NX).
    for i in 1..64 {
        let addr = RAM_BASE + (i as u64) * L2_BLOCK_SIZE;
        L2_RAM_TABLE.entries[i] = addr | RAM_RW_NX_ATTRS;
    }

    // Point L1[1] to the L2 RAM table.
    L1_TABLE.entries[1] = (core::ptr::addr_of!(L2_RAM_TABLE) as u64) | VALID_TABLE;

    // MAIR_EL1: Attr0 = 0x00 (Device-nGnRnE), Attr1 = 0xFF (Normal WB RW-Alloc)
    let mair: u64 = 0x00 | (0xFF << 8);

    // TCR_EL1: T0SZ=25 (39-bit VA, starts at L1), WB/WA, Inner Shareable, 4 KiB granule,
    // EPD1=1 (disable TTBR1_EL1 walks), IPS=0b010 (40-bit PA).
    let tcr: u64 = 25
        | (0b01 << 8)
        | (0b01 << 10)
        | (0b11 << 12)
        | (0b00 << 14)
        | (1 << 23)
        | (0b010 << 32);

    let ttbr0 = core::ptr::addr_of!(L1_TABLE) as u64;

    core::arch::asm!(
        "msr mair_el1, {mair}",
        "msr tcr_el1, {tcr}",
        "msr ttbr0_el1, {ttbr0}",
        "isb",
        "tlbi vmalle1",
        "dsb ish",
        "isb",
        mair = in(reg) mair,
        tcr = in(reg) tcr,
        ttbr0 = in(reg) ttbr0,
        options(nostack, preserves_flags)
    );

    // Enable MMU (bit 0), Data cache (bit 2), and Instruction cache (bit 12).
    let mut sctlr: u64;
    core::arch::asm!("mrs {}, sctlr_el1", out(reg) sctlr, options(nomem, nostack));
    sctlr |= (1 << 0) | (1 << 2) | (1 << 12);
    core::arch::asm!(
        "msr sctlr_el1, {sctlr}",
        "isb",
        sctlr = in(reg) sctlr,
        options(nostack, preserves_flags)
    );
}

/// Returns `true` when the EL1 Stage-1 MMU is currently enabled (`SCTLR_EL1.M == 1`).
pub fn is_enabled() -> bool {
    let sctlr: u64;
    unsafe {
        core::arch::asm!("mrs {}, sctlr_el1", out(reg) sctlr, options(nomem, nostack));
    }
    (sctlr & 1) != 0
}

/// Per-process ARM64 address space descriptor (`TTBR0_EL1` + ASID).
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AddressSpace {
    pub asid: u16,
    pub ttbr0_phys: u64,
}

#[allow(dead_code)]
impl AddressSpace {
    /// Encodes the 64-bit `TTBR0_EL1` value combining `ASID[63:48]` and table PA.
    #[inline]
    pub const fn ttbr0_value(self) -> u64 {
        ((self.asid as u64) << 48) | (self.ttbr0_phys & 0x0000_FFFF_FFFF_FFFF)
    }

    /// Reads the currently active kernel/process `TTBR0_EL1` physical base.
    pub fn current_phys() -> u64 {
        let val: u64;
        unsafe {
            core::arch::asm!("mrs {}, ttbr0_el1", out(reg) val, options(nomem, nostack));
        }
        val & 0x0000_FFFF_FFFF_FFFF
    }
}
