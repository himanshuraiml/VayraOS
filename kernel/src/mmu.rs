//! ARM64 Stage-1 MMU: a protected kernel map plus one private address space per process.
//!
//! 4 KiB granule, 39-bit VA (`T0SZ = 25`), one `TTBR0_EL1` table per process:
//! - `L1[0]`: device MMIO, kernel only, never executable
//! - `L1[1]`: RAM identity map in 2 MiB blocks, **kernel only** (EL0 has no access)
//! - `L1[256]`: the process's own 4 KiB pages (`abi::syscall::layout`)
//!
//! The first two entries are copied into every process table so the kernel can run
//! on any of them. No page is ever both writable and executable.

use new_os_abi::syscall::layout::{USER_BASE, USER_END};
use new_os_hal::frames::{FrameAllocator, PAGE_SIZE};

const VALID: u64 = 1 << 0;
const TABLE_OR_PAGE: u64 = 0b11;
const ATTR_DEVICE: u64 = 0 << 2; // MAIR Attr0 = Device-nGnRnE
const ATTR_NORMAL: u64 = 1 << 2; // MAIR Attr1 = Normal WB WA
const AP_EL0: u64 = 1 << 6; // EL0 may access
const AP_RO: u64 = 1 << 7; // Read-only at every level
const SH_INNER: u64 = 0b11 << 8;
const AF: u64 = 1 << 10;
const NG: u64 = 1 << 11; // Not global: TLB entry is tagged with the ASID
const PXN: u64 = 1 << 53;
const UXN: u64 = 1 << 54;
const ADDR_MASK: u64 = 0x0000_FFFF_FFFF_F000;

const DEVICE: u64 = VALID | ATTR_DEVICE | AF | PXN | UXN;
const KERNEL_NORMAL: u64 = VALID | ATTR_NORMAL | SH_INNER | AF | UXN;
const KERNEL_RX: u64 = KERNEL_NORMAL | AP_RO;
const KERNEL_RO: u64 = KERNEL_NORMAL | AP_RO | PXN;
const KERNEL_RW: u64 = KERNEL_NORMAL | PXN;
const USER_PAGE: u64 = TABLE_OR_PAGE | ATTR_NORMAL | SH_INNER | AF | NG | PXN | AP_EL0;

pub const RAM_BASE: usize = 0x4000_0000;
/// The kernel maps at most 1 GiB of RAM (one L2 table).
pub const RAM_LIMIT: usize = 0x8000_0000;
const BLOCK: usize = 0x20_0000;
const USER_L1: usize = (USER_BASE >> 30) as usize;

/// One bit per frame for the full `RAM_BASE..RAM_LIMIT` window.
pub type Frames = FrameAllocator<{ (RAM_LIMIT - RAM_BASE) / PAGE_SIZE / 64 }>;

#[repr(C, align(4096))]
struct Table([u64; 512]);

static mut KERNEL_L1: Table = Table([0; 512]);
static mut KERNEL_L2_RAM: Table = Table([0; 512]);

extern "C" {
    static __kernel_start: u8;
    static __data_start: u8;
    static __kernel_end: u8;
}

pub fn kernel_start() -> usize {
    core::ptr::addr_of!(__kernel_start) as usize
}

pub fn kernel_end() -> usize {
    core::ptr::addr_of!(__kernel_end) as usize
}

/// Maps the kernel image and enables translation. Other RAM stays unmapped until
/// [`map_firmware_table`] / [`map_ram`].
///
/// # Safety
/// Must be called exactly once during single-core early boot at EL1.
pub unsafe fn init_and_enable() {
    let data_start = core::ptr::addr_of!(__data_start) as usize;
    let l2 = &mut *core::ptr::addr_of_mut!(KERNEL_L2_RAM);
    let mut addr = kernel_start();
    while addr < kernel_end() {
        l2.0[(addr - RAM_BASE) / BLOCK] =
            addr as u64 | if addr < data_start { KERNEL_RX } else { KERNEL_RW };
        addr += BLOCK;
    }
    let l1 = &mut *core::ptr::addr_of_mut!(KERNEL_L1);
    l1.0[0] = DEVICE;
    l1.0[1] = l2 as *const Table as u64 | TABLE_OR_PAGE;

    let mair: u64 = 0xFF << 8;
    // T0SZ=25, WB/WA walks, inner shareable, 4 KiB granule, TTBR1 disabled, 40-bit PA.
    let tcr: u64 =
        25 | (0b01 << 8) | (0b01 << 10) | (0b11 << 12) | (1 << 23) | (0b010 << 32);
    core::arch::asm!(
        "msr mair_el1, {mair}",
        "msr tcr_el1, {tcr}",
        "msr ttbr0_el1, {ttbr0}",
        "dsb ish",
        "isb",
        "tlbi vmalle1",
        "dsb ish",
        "isb",
        "mrs {tmp}, sctlr_el1",
        "orr {tmp}, {tmp}, {bits}",
        "msr sctlr_el1, {tmp}",
        "isb",
        mair = in(reg) mair,
        tcr = in(reg) tcr,
        ttbr0 = in(reg) kernel_ttbr0(),
        tmp = out(reg) _,
        bits = in(reg) (1u64 << 0) | (1 << 2) | (1 << 12), // MMU, D-cache, I-cache
        options(nostack)
    );
}

fn publish() {
    unsafe { core::arch::asm!("dsb ishst", "isb", options(nostack, preserves_flags)) };
}

/// Maps the (up to two) blocks holding a device tree at `addr`, read-only.
/// Returns `false` if `addr` is outside the RAM window.
pub fn map_firmware_table(addr: usize) -> bool {
    if !(RAM_BASE..RAM_LIMIT - 2 * BLOCK).contains(&addr) {
        return false;
    }
    let first = (addr - RAM_BASE) / BLOCK;
    fill_unmapped(first, first + 2, KERNEL_RO);
    true
}

/// Maps `[start, end)` as kernel read/write memory, leaving existing blocks alone.
pub fn map_ram(start: usize, end: usize) {
    let end = end.min(RAM_LIMIT);
    fill_unmapped((start - RAM_BASE) / BLOCK, (end - RAM_BASE).div_ceil(BLOCK), KERNEL_RW);
}

fn fill_unmapped(first: usize, last: usize, attrs: u64) {
    let l2 = unsafe { &mut *core::ptr::addr_of_mut!(KERNEL_L2_RAM) };
    for i in first..last {
        if l2.0[i] & VALID == 0 {
            l2.0[i] = (RAM_BASE + i * BLOCK) as u64 | attrs;
        }
    }
    publish();
}

pub fn is_enabled() -> bool {
    let sctlr: u64;
    unsafe { core::arch::asm!("mrs {}, sctlr_el1", out(reg) sctlr, options(nomem, nostack)) };
    sctlr & 1 != 0
}

pub fn kernel_ttbr0() -> u64 {
    core::ptr::addr_of!(KERNEL_L1) as u64
}

/// Switches the active address space (value from [`AddressSpace::ttbr0`] or [`kernel_ttbr0`]).
///
/// # Safety
/// The tables must stay allocated for as long as they are active.
pub unsafe fn activate(ttbr0: u64) {
    core::arch::asm!("msr ttbr0_el1, {}", "isb", in(reg) ttbr0, options(nostack, preserves_flags));
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    ReadOnly,
    ReadWrite,
    Execute,
}

/// A process's private page tables. Frames are reached through the identity map.
pub struct AddressSpace {
    l1: usize,
    asid: u16,
}

unsafe fn table(phys: usize) -> &'static mut [u64; 512] {
    &mut *(phys as *mut [u64; 512])
}

fn alloc_zeroed(frames: &mut Frames) -> Option<usize> {
    let frame = frames.alloc()?;
    unsafe { core::ptr::write_bytes(frame as *mut u8, 0, PAGE_SIZE) };
    Some(frame)
}

impl AddressSpace {
    pub fn new(frames: &mut Frames, asid: u16) -> Option<Self> {
        let l1 = alloc_zeroed(frames)?;
        unsafe {
            let kernel = &*core::ptr::addr_of!(KERNEL_L1);
            table(l1)[..2].copy_from_slice(&kernel.0[..2]);
        }
        Some(Self { l1, asid })
    }

    pub fn ttbr0(&self) -> u64 {
        (self.asid as u64) << 48 | self.l1 as u64
    }

    /// Maps a new zeroed page at `va` and returns its physical address.
    /// `None` if out of memory, outside user space, or already mapped.
    pub fn map_new(&mut self, frames: &mut Frames, va: u64, access: Access) -> Option<usize> {
        if !(USER_BASE..USER_END).contains(&va) || va % PAGE_SIZE as u64 != 0 {
            return None;
        }
        let mut current = self.l1;
        for index in [USER_L1, (va >> 21) as usize & 511] {
            let entry = unsafe { &mut table(current)[index] };
            if *entry & VALID == 0 {
                *entry = alloc_zeroed(frames)? as u64 | TABLE_OR_PAGE;
            }
            current = (*entry & ADDR_MASK) as usize;
        }
        let entry = unsafe { &mut table(current)[(va >> 12) as usize & 511] };
        if *entry & VALID != 0 {
            return None;
        }
        let page = alloc_zeroed(frames)?;
        *entry = page as u64
            | USER_PAGE
            | match access {
                Access::ReadOnly => AP_RO | UXN,
                Access::ReadWrite => UXN,
                Access::Execute => AP_RO,
            };
        publish();
        Some(page)
    }

    fn translate(&self, va: u64) -> Option<usize> {
        if !(USER_BASE..USER_END).contains(&va) {
            return None;
        }
        let mut current = self.l1;
        for index in [USER_L1, (va >> 21) as usize & 511, (va >> 12) as usize & 511] {
            let entry = unsafe { table(current)[index] };
            if entry & VALID == 0 {
                return None;
            }
            current = (entry & ADDR_MASK) as usize;
        }
        Some(current + (va as usize & (PAGE_SIZE - 1)))
    }

    /// Copies from user memory, checking every page. Never faults the kernel.
    pub fn copy_in(&self, va: u64, out: &mut [u8]) -> bool {
        if va.checked_add(out.len() as u64).is_none() {
            return false;
        }
        let mut done = 0;
        while done < out.len() {
            let at = va + done as u64;
            let n = (PAGE_SIZE - at as usize % PAGE_SIZE).min(out.len() - done);
            let Some(phys) = self.translate(at) else {
                return false;
            };
            unsafe {
                core::ptr::copy_nonoverlapping(phys as *const u8, out[done..].as_mut_ptr(), n)
            };
            done += n;
        }
        true
    }

    /// Frees all user pages and tables. The space must not be active.
    pub fn destroy(self, frames: &mut Frames) {
        unsafe {
            let l2_entry = table(self.l1)[USER_L1];
            if l2_entry & VALID != 0 {
                let l2 = (l2_entry & ADDR_MASK) as usize;
                for l3_entry in table(l2).iter().filter(|e| **e & VALID != 0) {
                    let l3 = (*l3_entry & ADDR_MASK) as usize;
                    for page in table(l3).iter().filter(|e| **e & VALID != 0) {
                        frames.free((*page & ADDR_MASK) as usize);
                    }
                    frames.free(l3);
                }
                frames.free(l2);
            }
            core::arch::asm!(
                "dsb ishst",
                "tlbi aside1is, {}",
                "dsb ish",
                "isb",
                in(reg) (self.asid as u64) << 48,
                options(nostack, preserves_flags)
            );
        }
        frames.free(self.l1);
    }
}

/// Makes freshly written code visible to instruction fetch.
pub fn sync_code(phys: usize) {
    unsafe {
        // 16 bytes is the smallest line size the architecture allows.
        for line in (phys..phys + PAGE_SIZE).step_by(16) {
            core::arch::asm!("dc cvau, {}", in(reg) line, options(nostack, preserves_flags));
        }
        core::arch::asm!("dsb ish", "ic iallu", "dsb ish", "isb", options(nostack, preserves_flags));
    }
}
