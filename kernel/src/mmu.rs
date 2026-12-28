//! ARM64 Stage-1 MMU: a protected kernel map plus one private address space per process.
//!
//! 4 KiB granule, 39-bit VA (`T0SZ = 25`), one `TTBR0_EL1` table per process:
//! - `L1[0]`: device MMIO, kernel only, never executable
//! - `L1[1..256]`: RAM identity map (2 MiB / 1 GiB blocks), **kernel only** (EL0 has no access)
//! - `L1[256]`: the process's own 4 KiB pages (`abi::syscall::layout`)
//!
//! The kernel entries are copied into every process table so the kernel can run on
//! any of them; they never change once processes exist. No page is ever both writable and executable.

use new_os_abi::syscall::layout::{USER_BASE, USER_END};
use new_os_hal::frames::{FrameAllocator, PAGE_SIZE};

type Frames = FrameAllocator<'static>;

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
/// Ignored by hardware: this page belongs to a shared-memory object.
const SHARED: u64 = 1 << 55;
const ADDR_MASK: u64 = 0x0000_FFFF_FFFF_F000;

const DEVICE: u64 = VALID | ATTR_DEVICE | AF | PXN | UXN;
const KERNEL_NORMAL: u64 = VALID | ATTR_NORMAL | SH_INNER | AF | UXN;
const KERNEL_RX: u64 = KERNEL_NORMAL | AP_RO;
const KERNEL_RO: u64 = KERNEL_NORMAL | AP_RO | PXN;
const KERNEL_RW: u64 = KERNEL_NORMAL | PXN;
const USER_PAGE: u64 = TABLE_OR_PAGE | ATTR_NORMAL | SH_INNER | AF | NG | PXN | AP_EL0;

pub const RAM_BASE: usize = 0x4000_0000;
/// RAM may extend up to where user space begins (255 GiB).
pub const RAM_LIMIT: usize = USER_BASE as usize;
/// Map granularity for RAM; its end is rounded down to this.
pub const BLOCK: usize = 0x20_0000;
const GIB: usize = 1 << 30;
const USER_L1: usize = (USER_BASE >> 30) as usize;

pub const MAIR: u64 = 0xFF << 8;
/// T0SZ=25, WB/WA walks, inner shareable, 4 KiB granule, TTBR1 disabled, 40-bit PA.
pub const TCR: u64 =
    25 | (0b01 << 8) | (0b01 << 10) | (0b11 << 12) | (1 << 23) | (0b010 << 32);
/// MMU, data cache, instruction cache.
pub const SCTLR_ENABLE: u64 = (1 << 0) | (1 << 2) | (1 << 12);

#[repr(C, align(4096))]
pub struct Table([u64; 512]);

pub static mut KERNEL_L1: Table = Table([0; 512]);
/// First GiB of RAM, which holds the kernel image.
static mut KERNEL_L2_RAM: Table = Table([0; 512]);
/// The last, partly filled GiB of RAM.
static mut KERNEL_L2_TAIL: Table = Table([0; 512]);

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
        mair = in(reg) MAIR,
        tcr = in(reg) TCR,
        ttbr0 = in(reg) kernel_ttbr0(),
        tmp = out(reg) _,
        bits = in(reg) SCTLR_ENABLE,
        options(nostack)
    );
}

fn publish() {
    unsafe { core::arch::asm!("dsb ishst", "isb", options(nostack, preserves_flags)) };
}

/// Maps the (up to two) blocks holding a device tree at `addr`, read-only.
/// Returns `false` if `addr` is outside the first GiB of RAM.
pub fn map_firmware_table(addr: usize) -> bool {
    if !(RAM_BASE..RAM_BASE + GIB - 2 * BLOCK).contains(&addr) {
        return false;
    }
    let first = (addr - RAM_BASE) / BLOCK;
    fill_unmapped(first, first + 2, KERNEL_RO);
    true
}

/// Maps `[start, end)` as kernel read/write memory, leaving existing blocks alone.
/// `start` must be in the first GiB. Must run before any process or other CPU starts.
pub fn map_ram(start: usize, end: usize) {
    let end = end.min(RAM_LIMIT);
    let first_end = end.min(RAM_BASE + GIB);
    fill_unmapped((start - RAM_BASE) / BLOCK, (first_end - RAM_BASE).div_ceil(BLOCK), KERNEL_RW);

    let (l1, tail) = unsafe {
        (
            &mut *core::ptr::addr_of_mut!(KERNEL_L1),
            &mut *core::ptr::addr_of_mut!(KERNEL_L2_TAIL),
        )
    };
    let mut gib = RAM_BASE + GIB;
    while gib < end {
        l1.0[gib / GIB] = if end - gib >= GIB {
            gib as u64 | KERNEL_RW
        } else {
            for i in 0..(end - gib) / BLOCK {
                tail.0[i] = (gib + i * BLOCK) as u64 | KERNEL_RW;
            }
            tail as *const Table as u64 | TABLE_OR_PAGE
        };
        gib += GIB;
    }
    publish();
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
    /// Private pages mapped.
    pub pages: usize,
}

unsafe fn table(phys: usize) -> &'static mut [u64; 512] {
    &mut *(phys as *mut [u64; 512])
}

fn user_page(access: Access) -> u64 {
    USER_PAGE
        | match access {
            Access::ReadOnly => AP_RO | UXN,
            Access::ReadWrite => UXN,
            Access::Execute => AP_RO,
        }
}

pub fn alloc_zeroed(frames: &mut Frames) -> Option<usize> {
    let frame = frames.alloc()?;
    unsafe { core::ptr::write_bytes(frame as *mut u8, 0, PAGE_SIZE) };
    Some(frame)
}

impl AddressSpace {
    pub fn new(frames: &mut Frames, asid: u16) -> Option<Self> {
        let l1 = alloc_zeroed(frames)?;
        unsafe {
            let kernel = &*core::ptr::addr_of!(KERNEL_L1);
            table(l1)[..USER_L1].copy_from_slice(&kernel.0[..USER_L1]);
        }
        Some(Self { l1, asid, pages: 0 })
    }

    pub fn ttbr0(&self) -> u64 {
        (self.asid as u64) << 48 | self.l1 as u64
    }

    /// Maps a new zeroed page at `va` and returns its physical address.
    /// `None` if out of memory, outside user space, or already mapped.
    pub fn map_new(&mut self, frames: &mut Frames, va: u64, access: Access) -> Option<usize> {
        let entry = self.empty_entry(frames, va)?;
        let page = alloc_zeroed(frames)?;
        *entry = page as u64 | user_page(access);
        publish();
        self.pages += 1;
        Some(page)
    }

    /// Maps a page owned by a shared-memory object; [`Self::destroy`] leaves it alone.
    pub fn map_shared(&mut self, frames: &mut Frames, va: u64, page: usize, access: Access) -> bool {
        let Some(entry) = self.empty_entry(frames, va) else {
            return false;
        };
        *entry = page as u64 | user_page(access) | SHARED;
        publish();
        true
    }

    /// Removes `pages` pages mapped with [`Self::map_shared`].
    pub fn unmap_shared(&mut self, va: u64, pages: usize) {
        for i in 0..pages {
            let va = va + (i * PAGE_SIZE) as u64;
            let mut current = self.l1;
            for index in [USER_L1, (va >> 21) as usize & 511] {
                current = (unsafe { table(current)[index] } & ADDR_MASK) as usize;
            }
            let entry = unsafe { &mut table(current)[(va >> 12) as usize & 511] };
            debug_assert!(*entry & (VALID | SHARED) == VALID | SHARED);
            *entry = 0;
        }
        self.forget_translations();
    }

    /// The last-level entry for `va`, if there is a table for it.
    fn entry(&self, va: u64) -> Option<&'static mut u64> {
        let mut current = self.l1;
        for index in [USER_L1, (va >> 21) as usize & 511] {
            let entry = unsafe { table(current)[index] };
            if entry & VALID == 0 {
                return None;
            }
            current = (entry & ADDR_MASK) as usize;
        }
        Some(unsafe { &mut table(current)[(va >> 12) as usize & 511] })
    }

    /// Whether nothing is mapped in these pages. They must be in user space.
    pub fn is_unmapped(&self, va: u64, pages: usize) -> bool {
        (0..pages).all(|i| self.entry(va + (i * PAGE_SIZE) as u64).map_or(true, |e| *e & VALID == 0))
    }

    /// Removes and frees private pages. `false`, and nothing changes, if one is not there.
    pub fn unmap_private(&mut self, frames: &mut Frames, va: u64, pages: usize) -> bool {
        let entry = |i: usize| self.entry(va + (i * PAGE_SIZE) as u64);
        if !(0..pages).all(|i| entry(i).is_some_and(|e| *e & (VALID | SHARED) == VALID)) {
            return false;
        }
        // The address stays in the entry until no CPU can use the page any more.
        (0..pages).filter_map(entry).for_each(|e| *e &= !VALID);
        self.forget_translations();
        for e in (0..pages).filter_map(entry) {
            frames.free((*e & ADDR_MASK) as usize);
            *e = 0;
        }
        self.pages -= pages;
        true
    }

    /// Makes every CPU drop what it remembers about this address space.
    fn forget_translations(&self) {
        unsafe {
            core::arch::asm!(
                "dsb ishst",
                "tlbi aside1is, {}",
                "dsb ish",
                "isb",
                in(reg) (self.asid as u64) << 48,
                options(nostack, preserves_flags)
            );
        }
    }

    /// The unused last-level entry for `va`, creating tables on the way.
    fn empty_entry(&mut self, frames: &mut Frames, va: u64) -> Option<&'static mut u64> {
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
        (*entry & VALID == 0).then_some(entry)
    }

    fn translate(&self, va: u64, write: bool) -> Option<usize> {
        if !(USER_BASE..USER_END).contains(&va) {
            return None;
        }
        let mut current = self.l1;
        for index in [USER_L1, (va >> 21) as usize & 511, (va >> 12) as usize & 511] {
            let entry = unsafe { table(current)[index] };
            // Table entries never carry `AP_RO`, so this only rejects read-only pages.
            if entry & VALID == 0 || (write && entry & AP_RO != 0) {
                return None;
            }
            current = (entry & ADDR_MASK) as usize;
        }
        Some(current + (va as usize & (PAGE_SIZE - 1)))
    }

    /// Copies from user memory, checking every page. Never faults the kernel.
    pub fn copy_in(&self, va: u64, out: &mut [u8]) -> bool {
        self.for_each_piece(va, out.len(), false, |phys, done, n| unsafe {
            core::ptr::copy_nonoverlapping(phys as *const u8, out[done..].as_mut_ptr(), n)
        })
    }

    /// Copies to user memory. Check with [`Self::is_writable`] first: on failure
    /// some bytes may already have been written.
    pub fn copy_out(&self, va: u64, data: &[u8]) -> bool {
        self.for_each_piece(va, data.len(), true, |phys, done, n| unsafe {
            core::ptr::copy_nonoverlapping(data[done..].as_ptr(), phys as *mut u8, n)
        })
    }

    pub fn is_writable(&self, va: u64, len: usize) -> bool {
        self.for_each_piece(va, len, true, |_, _, _| ())
    }

    /// Calls `f(physical, offset, length)` per page piece; `false` if any is not allowed.
    fn for_each_piece(
        &self,
        va: u64,
        len: usize,
        write: bool,
        mut f: impl FnMut(usize, usize, usize),
    ) -> bool {
        if va.checked_add(len as u64).is_none() {
            return false;
        }
        let mut done = 0;
        while done < len {
            let at = va + done as u64;
            let n = (PAGE_SIZE - at as usize % PAGE_SIZE).min(len - done);
            let Some(phys) = self.translate(at, write) else {
                return false;
            };
            f(phys, done, n);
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
                    for page in table(l3).iter().filter(|e| **e & (VALID | SHARED) == VALID) {
                        frames.free((*page & ADDR_MASK) as usize);
                    }
                    frames.free(l3);
                }
                frames.free(l2);
            }
        }
        self.forget_translations();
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
        core::arch::asm!("dsb ish", "ic ialluis", "dsb ish", "isb", options(nostack, preserves_flags));
    }
}
