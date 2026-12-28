//! Locks for programs with several threads.

use core::cell::UnsafeCell;
use core::ops::{Deref, DerefMut};
use core::sync::atomic::{AtomicU32, Ordering};

use crate::syscall;
use new_os_abi::syscall::SyscallNumber;

/// Waits until `word` is not `expected` any more, or somebody calls [`wake`]. May return
/// early. Gives up after `timeout_ms` (0 = never).
pub fn wait_for_change(word: &AtomicU32, expected: u32, timeout_ms: u64) {
    let timeout = timeout_ms.saturating_mul(1_000_000);
    let args = [word.as_ptr() as u64, expected as u64, timeout, 0];
    let _ = syscall(SyscallNumber::FutexWait as u64, args);
}

/// Lets up to `count` threads that wait for `word` look again.
pub fn wake(word: &AtomicU32, count: u32) {
    let _ = syscall(SyscallNumber::FutexWake as u64, [word.as_ptr() as u64, count as u64, 0, 0]);
}

/// A lock without content. 0: free, 1: held, 2: held and somebody waits.
pub(crate) struct RawLock(AtomicU32);

impl RawLock {
    pub const fn new() -> Self {
        Self(AtomicU32::new(0))
    }

    pub fn acquire(&self) {
        if self.0.compare_exchange(0, 1, Ordering::Acquire, Ordering::Relaxed).is_err() {
            while self.0.swap(2, Ordering::Acquire) != 0 {
                wait_for_change(&self.0, 2, 0);
            }
        }
    }

    pub fn release(&self) {
        if self.0.swap(0, Ordering::Release) == 2 {
            wake(&self.0, 1);
        }
    }
}

/// Data that one thread at a time can use.
pub struct Mutex<T> {
    lock: RawLock,
    data: UnsafeCell<T>,
}

unsafe impl<T: Send> Sync for Mutex<T> {}
unsafe impl<T: Send> Send for Mutex<T> {}

impl<T> Mutex<T> {
    pub const fn new(data: T) -> Self {
        Self { lock: RawLock::new(), data: UnsafeCell::new(data) }
    }

    pub fn lock(&self) -> MutexGuard<'_, T> {
        self.lock.acquire();
        MutexGuard(self)
    }

    pub fn into_inner(self) -> T {
        self.data.into_inner()
    }
}

pub struct MutexGuard<'a, T>(&'a Mutex<T>);

impl<T> Deref for MutexGuard<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        unsafe { &*self.0.data.get() }
    }
}

impl<T> DerefMut for MutexGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        unsafe { &mut *self.0.data.get() }
    }
}

impl<T> Drop for MutexGuard<'_, T> {
    fn drop(&mut self) {
        self.0.lock.release();
    }
}

/// Lets threads wait until another one has changed what a [`Mutex`] protects.
#[derive(Default)]
pub struct Condvar(AtomicU32);

impl Condvar {
    pub const fn new() -> Self {
        Self(AtomicU32::new(0))
    }

    /// Unlocks, waits for a notification, and locks again. May return early: check whether
    /// what you wait for is there.
    pub fn wait<'a, T>(&self, guard: MutexGuard<'a, T>) -> MutexGuard<'a, T> {
        let seen = self.0.load(Ordering::Relaxed);
        let mutex = guard.0;
        drop(guard);
        wait_for_change(&self.0, seen, 0);
        mutex.lock()
    }

    pub fn notify_one(&self) {
        self.0.fetch_add(1, Ordering::Relaxed);
        wake(&self.0, 1);
    }

    pub fn notify_all(&self) {
        self.0.fetch_add(1, Ordering::Relaxed);
        wake(&self.0, u32::MAX);
    }
}
