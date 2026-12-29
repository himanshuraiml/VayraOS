//! Memory protection of a PC: the kernel's own map plus one private address space per process.
//!
//! Four levels of tables, 4 KiB pages for programs and 2 MiB ones for the kernel. All of
//! the memory is mapped at its own address, **for the kernel only**; the 16 GiB
//! from `abi::syscall::layout::USER_BASE` on are left out of that, because programs have their
//! pages there. The kernel entries are copied into every address space and
//! never change once processes exist. No page is ever both writable and executable.

use core::arch::asm;
use core::ptr::{addr_of, addr_of_mut};
use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use new_os_abi::syscall::layout::{USER_BASE, USER_END};
use new_os_hal::boot::BootInfo;
use new_os_hal::frames::{FrameAllocator, PAGE_SIZE};

use super::cpu;
use super::smp::MAX_CPUS;
use crate::kalloc::{EmptyPages, FRAMES};

type Frames = FrameAllocator<'static>;

const VALID: u64 = 1 << 0;
const WRITE: u64 = 1 << 1;
const USER: u64 = 1 << 2;
const WRITE_THROUGH: u64 = 1 << 3;
const NO_CACHE: u64 = 1 << 4;
const LARGE: u64 = 1 << 7;
/// Stays known when the address space changes.
const GLOBAL: u64 = 1 << 8;
/// Ignored by hardware: this page belongs to a shared-memory object.
const SHARED: u64 = 1 << 9;
/// In entries for 2 MiB: with the two bits above, the fifth kind of memory (see `cpu`).
const GATHER: u64 = 1 << 12;
const NO_EXEC: u64 = 1 << 63;
const ADDR_MASK: u64 = 0x000F_FFFF_FFFF_F000;

const TABLE: u64 = VALID | WRITE;
const KERNEL_RX: u64 = VALID | GLOBAL;
const KERNEL_RO: u64 = VALID | GLOBAL | NO_EXEC;
const KERNEL_RW: u64 = KERNEL_RO | WRITE;
const DEVICE: u64 = KERNEL_RW | NO_CACHE | WRITE_THROUGH;

/// Map granularity for the kernel.
pub const BLOCK: usize = 0x20_0000;
const GIB: usize = 1 << 30;
/// The first entry for programs, and the one after the last.
const USER_L3: usize = (USER_BASE >> 30) as usize;
const USER_L3_END: usize = (USER_END >> 30) as usize;
/// More memory than this is not used.
const MAX_RAM_GIB: usize = 64;
pub const RAM_LIMIT: usize = MAX_RAM_GIB * GIB;

#[repr(C, align(4096))]
#[derive(Clone, Copy)]
struct Table([u64; 512]);

const EMPTY: Table = Table([0; 512]);
static mut ROOT: Table = EMPTY;
/// Tables for the kernel that are needed before there is an allocator.
const POOL: usize = MAX_RAM_GIB + 8;
static mut TABLES: [Table; POOL] = [EMPTY; POOL];
static TABLES_USED: AtomicUsize = AtomicUsize::new(0);

/// The address space that each CPU uses now.
static ACTIVE: [AtomicU64; MAX_CPUS] = [const { AtomicU64::new(0) }; MAX_CPUS];

extern "C" {
    static __kernel_start: u8;
    static __rodata_start: u8;
    static __data_start: u8;
}

pub fn kernel_start() -> usize {
    addr_of!(__kernel_start) as usize
}

unsafe fn table(phys: usize) -> &'static mut [u64; 512] {
    &mut *(phys as *mut [u64; 512])
}

fn new_kernel_table() -> Option<usize> {
    let n = TABLES_USED.load(Ordering::Relaxed);
    if n < POOL {
        TABLES_USED.store(n + 1, Ordering::Relaxed);
        return Some(unsafe { addr_of_mut!(TABLES[n]) } as usize);
    }
    alloc_zeroed(&mut FRAMES.lock())
}

/// The entry of the kernel's map for the 2 MiB at `addr`.
fn kernel_entry(addr: usize) -> Option<&'static mut u64> {
    let mut current = addr_of!(ROOT) as usize;
    for shift in [39, 30] {
        let entry = unsafe { &mut table(current)[addr >> shift & 511] };
        if *entry & VALID == 0 {
            *entry = new_kernel_table()? as u64 | TABLE;
        }
        current = (*entry & ADDR_MASK) as usize;
    }
    Some(unsafe { &mut table(current)[addr >> 21 & 511] })
}

/// Maps the blocks that `[start, end)` touches, unless something is there already. `false`
/// if that is impossible. Must run before any process or other CPU starts.
fn map(start: usize, end: usize, attrs: u64) -> bool {
    let user = USER_BASE as usize..USER_END as usize;
    if end <= start || end > 1 << 47 || start < user.end && end > user.start {
        return false;
    }
    for addr in (start & !(BLOCK - 1)..end).step_by(BLOCK) {
        let Some(entry) = kernel_entry(addr) else { return false };
        if *entry & VALID == 0 {
            *entry = addr as u64 | attrs | LARGE;
        }
    }
    true
}

/// Switches from the map of the firmware to the kernel's own.
///
/// # Safety
/// Call exactly once during single-core early boot.
pub unsafe fn init(info: &BootInfo) {
    let start = kernel_start();
    let (rodata, data) = (addr_of!(__rodata_start) as usize, addr_of!(__data_start) as usize);
    // Address 0 stays empty, so that mistakes with it are noticed.
    let first = new_kernel_table().expect("kernel tables");
    for page in 1..512 {
        table(first)[page] = (page * PAGE_SIZE) as u64 | KERNEL_RW;
    }
    *kernel_entry(0).expect("kernel tables") = first as u64 | TABLE;
    map(start, rodata, KERNEL_RX);
    map(rodata, data, KERNEL_RO);
    map(data, info.kernel.1 as usize, KERNEL_RW);
    for r in info.regions() {
        map(r.start as usize, (r.end as usize).min(RAM_LIMIT), KERNEL_RW);
    }
    // Programs have the last table in their own map, but the way there is open to them.
    table(addr_of!(ROOT) as usize)[0] |= USER;
    activate(kernel_root());
    // Entries of the firmware that were marked global.
    let cr4: u64;
    asm!("mov {}, cr4", out(reg) cr4, options(nomem, nostack));
    asm!("mov cr4, {}", "mov cr4, {}", in(reg) cr4 & !(1 << 7), in(reg) cr4, options(nostack));
}

/// Makes the registers of a device reachable. Only before processes exist.
pub fn map_device(start: usize, len: usize) -> bool {
    map(start, start + len, DEVICE)
}

/// Memory of the screen: writes are gathered, which makes them much faster.
pub fn map_screen(start: usize, len: usize) -> bool {
    map(start, start + len, KERNEL_RW | GATHER)
}

/// Tables of the firmware that its memory map does not mention.
pub fn map_firmware(start: usize, len: usize) -> bool {
    map(start, start + len, KERNEL_RO)
}

/// Lets the kernel run code in one page below 2 MiB, and no longer write to it.
pub fn make_code(page: usize) {
    unsafe {
        let first = (*kernel_entry(0).expect("mapped at the start") & ADDR_MASK) as usize;
        table(first)[page / PAGE_SIZE] = page as u64 | KERNEL_RX;
        asm!("invlpg [{}]", in(reg) page, options(nostack, preserves_flags));
    }
}

pub fn kernel_root() -> u64 {
    addr_of!(ROOT) as u64
}

/// Switches the active address space (value from [`AddressSpace::root`] or [`kernel_root`]).
///
/// # Safety
/// The tables must stay allocated for as long as they are active.
pub unsafe fn activate(root: u64) {
    let active = &ACTIVE[cpu::id()];
    if active.load(Ordering::Relaxed) != root {
        // First the note, so that others who change the tables tell this CPU too.
        active.store(root, Ordering::SeqCst);
        asm!("mov cr3, {}", in(reg) root, options(nostack, preserves_flags));
    }
}

/// Drops everything that this CPU remembers about the pages of programs.
pub fn forget_here() {
    unsafe {
        let root: u64;
        asm!("mov {}, cr3", out(reg) root, options(nomem, nostack, preserves_flags));
        asm!("mov cr3, {}", in(reg) root, options(nostack, preserves_flags));
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    ReadOnly,
    ReadWrite,
    Execute,
}

/// A process's private page tables. Frames are reached through the identity map.
pub struct AddressSpace {
    root: usize,
    /// The table with the kernel's low memory and the entries for programs.
    l3: usize,
    /// Only for ARM: here CPUs forget the addresses of one program before the next.
    pub asid: u16,
    /// Private pages mapped.
    pub pages: usize,
}

fn user_page(access: Access) -> u64 {
    VALID
        | USER
        | match access {
            Access::ReadOnly => NO_EXEC,
            Access::ReadWrite => NO_EXEC | WRITE,
            Access::Execute => 0,
        }
}

pub fn alloc_zeroed(frames: &mut Frames) -> Option<usize> {
    let frame = frames.alloc()?;
    unsafe { core::ptr::write_bytes(frame as *mut u8, 0, PAGE_SIZE) };
    Some(frame)
}

impl AddressSpace {
    pub fn new(pages: &mut EmptyPages) -> Option<Self> {
        let root = pages.next()?;
        let Some(l3) = pages.next() else {
            FRAMES.lock().free(root);
            return None;
        };
        unsafe {
            let kernel = table(kernel_root() as usize);
            table(root).copy_from_slice(kernel);
            table(l3).copy_from_slice(table((kernel[0] & ADDR_MASK) as usize));
            table(root)[0] = l3 as u64 | TABLE | USER;
        }
        Some(Self { root, l3, asid: 0, pages: 0 })
    }

    pub fn root(&self) -> u64 {
        self.root as u64
    }

    /// Maps a new zeroed page at `va` and returns its physical address.
    /// `None` if there are too few `pages`, outside user space, or already mapped.
    pub fn map_new(&mut self, pages: &mut EmptyPages, va: u64, access: Access) -> Option<usize> {
        let entry = self.empty_entry(pages, va)?;
        let page = pages.next()?;
        *entry = page as u64 | user_page(access);
        self.pages += 1;
        Some(page)
    }

    /// Maps a page owned by a shared-memory object; [`Self::destroy`] leaves it alone.
    pub fn map_shared(&mut self, pages: &mut EmptyPages, va: u64, page: usize, access: Access) -> bool {
        let Some(entry) = self.empty_entry(pages, va) else {
            return false;
        };
        *entry = page as u64 | user_page(access) | SHARED;
        true
    }

    /// Removes `pages` pages mapped with [`Self::map_shared`].
    pub fn unmap_shared(&mut self, va: u64, pages: usize) {
        for i in 0..pages {
            if let Some(entry) = self.entry(va + (i * PAGE_SIZE) as u64) {
                debug_assert!(*entry & (VALID | SHARED) == VALID | SHARED);
                *entry = 0;
            }
        }
        self.forget_translations();
    }

    /// The last-level entry for `va`, if there is a table for it.
    fn entry(&self, va: u64) -> Option<&'static mut u64> {
        let mut current = self.l3;
        for index in [(va >> 30) as usize & 511, (va >> 21) as usize & 511] {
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
        (0..pages).all(|i| self.entry(va + (i * PAGE_SIZE) as u64).is_none_or(|e| *e & VALID == 0))
    }

    /// Removes and frees private pages. `false`, and nothing changes, if one is not there.
    pub fn unmap_private(&mut self, va: u64, pages: usize) -> bool {
        let entry = |i: usize| self.entry(va + (i * PAGE_SIZE) as u64);
        if !(0..pages).all(|i| entry(i).is_some_and(|e| *e & (VALID | SHARED) == VALID)) {
            return false;
        }
        // The address stays in the entry until no CPU can use the page any more.
        (0..pages).filter_map(entry).for_each(|e| *e &= !VALID);
        self.forget_translations();
        let mut frames = FRAMES.lock();
        for e in (0..pages).filter_map(entry) {
            frames.free((*e & ADDR_MASK) as usize);
            *e = 0;
        }
        self.pages -= pages;
        true
    }

    /// Makes every CPU drop what it remembers about this address space. The others only
    /// remember anything while they use it: changing to another one makes them forget.
    fn forget_translations(&self) {
        core::sync::atomic::fence(Ordering::SeqCst);
        let me = cpu::id();
        if ACTIVE[me].load(Ordering::Relaxed) == self.root() {
            forget_here();
        }
        let uses = |c: &usize| *c != me && ACTIVE[*c].load(Ordering::SeqCst) == self.root();
        super::ask_to_forget((0..MAX_CPUS).filter(uses).fold(0, |all, c| all | 1 << c));
    }

    /// The unused last-level entry for `va`, creating tables on the way.
    fn empty_entry(&mut self, pages: &mut EmptyPages, va: u64) -> Option<&'static mut u64> {
        if !(USER_BASE..USER_END).contains(&va) || va % PAGE_SIZE as u64 != 0 {
            return None;
        }
        let mut current = self.l3;
        for index in [(va >> 30) as usize & 511, (va >> 21) as usize & 511] {
            let entry = unsafe { &mut table(current)[index] };
            if *entry & VALID == 0 {
                *entry = pages.next()? as u64 | TABLE | USER;
            }
            current = (*entry & ADDR_MASK) as usize;
        }
        let entry = unsafe { &mut table(current)[(va >> 12) as usize & 511] };
        (*entry & VALID == 0).then_some(entry)
    }

    /// The physical address of `va`, if the program may read or write there.
    pub fn translate(&self, va: u64, write: bool) -> Option<usize> {
        if !(USER_BASE..USER_END).contains(&va) {
            return None;
        }
        let entry = *self.entry(va)?;
        if entry & VALID == 0 || (write && entry & WRITE == 0) {
            return None;
        }
        Some((entry & ADDR_MASK) as usize + (va as usize & (PAGE_SIZE - 1)))
    }

    /// Frees all user pages and tables. The space must not be active. Takes long if there
    /// are many, but needs no kernel lock.
    pub fn destroy(self) {
        debug_assert!(ACTIVE.iter().all(|a| a.load(Ordering::SeqCst) != self.root()));
        unsafe {
            for l2_entry in table(self.l3)[USER_L3..USER_L3_END].iter().filter(|e| **e & VALID != 0) {
                let l2 = (l2_entry & ADDR_MASK) as usize;
                for l1_entry in table(l2).iter().filter(|e| **e & VALID != 0) {
                    let l1 = (*l1_entry & ADDR_MASK) as usize;
                    // Others may wait for an answer from this CPU.
                    super::while_waiting();
                    let mut frames = FRAMES.lock();
                    for page in table(l1).iter().filter(|e| **e & (VALID | SHARED) == VALID) {
                        frames.free((*page & ADDR_MASK) as usize);
                    }
                    frames.free(l1);
                }
                FRAMES.lock().free(l2);
            }
        }
        let mut frames = FRAMES.lock();
        frames.free(self.l3);
        frames.free(self.root);
    }
}

/// Makes freshly written code visible to instruction fetch, which PCs do by themselves.
pub fn sync_code(_phys: usize) {}
