//! Fair spinlocks that mask interrupts while held.
//!
//! Lock order: kernel lock (`proc.rs`) → heap → frames → serial.

use core::cell::UnsafeCell;
use core::ops::{Deref, DerefMut};
use core::sync::atomic::{AtomicU32, Ordering};

/// CPUs are served in arrival order. `interrupts.rs` releases one of these from
/// assembly, so the layout is fixed.
#[repr(C)]
pub struct TicketLock {
    next: AtomicU32,
    owner: AtomicU32,
}

impl TicketLock {
    pub const fn new() -> Self {
        Self {
            next: AtomicU32::new(0),
            owner: AtomicU32::new(0),
        }
    }

    /// Interrupts must already be masked on this CPU.
    pub fn acquire(&self) {
        let ticket = self.next.fetch_add(1, Ordering::Relaxed);
        while self.owner.load(Ordering::Acquire) != ticket {
            core::hint::spin_loop();
        }
    }

    /// # Safety
    /// The caller must hold the lock.
    pub unsafe fn release(&self) {
        let owner = self.owner.load(Ordering::Relaxed);
        self.owner.store(owner.wrapping_add(1), Ordering::Release);
    }
}

/// Masks interrupts and returns the previous mask for [`irq_restore`].
pub fn irq_save() -> u64 {
    let daif: u64;
    unsafe {
        core::arch::asm!("mrs {}, daif", "msr daifset, #2", out(reg) daif, options(nostack));
    }
    daif
}

/// # Safety
/// `daif` must come from the matching [`irq_save`] on this CPU.
pub unsafe fn irq_restore(daif: u64) {
    core::arch::asm!("msr daif, {}", in(reg) daif, options(nostack));
}

pub struct IrqLock<T> {
    lock: TicketLock,
    data: UnsafeCell<T>,
}

unsafe impl<T: Send> Sync for IrqLock<T> {}

impl<T> IrqLock<T> {
    pub const fn new(data: T) -> Self {
        Self {
            lock: TicketLock::new(),
            data: UnsafeCell::new(data),
        }
    }

    pub fn lock(&self) -> IrqGuard<'_, T> {
        let daif = irq_save();
        self.lock.acquire();
        IrqGuard { lock: self, daif }
    }
}

pub struct IrqGuard<'a, T> {
    lock: &'a IrqLock<T>,
    daif: u64,
}

impl<T> Deref for IrqGuard<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        unsafe { &*self.lock.data.get() }
    }
}

impl<T> DerefMut for IrqGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        unsafe { &mut *self.lock.data.get() }
    }
}

impl<T> Drop for IrqGuard<'_, T> {
    fn drop(&mut self) {
        unsafe {
            self.lock.lock.release();
            irq_restore(self.daif);
        }
    }
}
