//! Fair spinlocks that mask interrupts while held.
//!
//! Lock order: kernel lock (`proc.rs`) → heap → frames → serial. Long work that needs nothing
//! of the kernel's lists is done without the kernel lock (see `Kernel::unlocked`).

use core::cell::UnsafeCell;
use core::ops::{Deref, DerefMut};
use core::sync::atomic::{AtomicU32, Ordering};

use crate::arch::{self, irq_restore, irq_save};

/// CPUs are served in arrival order. The end of every trap releases one of these from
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
            arch::while_waiting();
        }
    }

    /// # Safety
    /// The caller must hold the lock.
    pub unsafe fn release(&self) {
        let owner = self.owner.load(Ordering::Relaxed);
        self.owner.store(owner.wrapping_add(1), Ordering::Release);
    }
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
        let before = irq_save();
        self.lock.acquire();
        IrqGuard { lock: self, before }
    }
}

pub struct IrqGuard<'a, T> {
    lock: &'a IrqLock<T>,
    before: u64,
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
            irq_restore(self.before);
        }
    }
}
