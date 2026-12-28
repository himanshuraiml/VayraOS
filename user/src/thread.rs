//! Threads: more work at the same time in one program, with the same memory.
//!
//! The program ends when `main` returns, whatever the others do, and when one of them panics.

use alloc::boxed::Box;
use alloc::sync::Arc;
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicU32, Ordering};

use crate::heap::{map_mem, reserve_again, PAGE};
use crate::sync::wait_for_change;
use crate::{syscall, SysError};
use new_os_abi::syscall::SyscallNumber;

/// As for `main` of a large app.
const STACK: usize = 512 * 1024;

struct Shared<T> {
    /// 1 once the thread has ended and does not use its stack any more.
    done: AtomicU32,
    result: UnsafeCell<Option<T>>,
}

// The result is written before `done` and read after it.
unsafe impl<T: Send> Sync for Shared<T> {}

/// A running thread. It is waited for when this is dropped.
pub struct JoinHandle<T> {
    shared: Arc<Shared<T>>,
    /// The first page is not there, so that running out of stack is noticed.
    stack: usize,
}

struct Start {
    run: Box<dyn FnOnce()>,
    done: *const AtomicU32,
}

extern "C" fn begin(start: *mut Start) -> ! {
    let Start { run, done } = *unsafe { Box::from_raw(start) };
    run();
    let _ = syscall(SyscallNumber::ThreadExit as u64, [done as u64, 0, 0, 0]);
    unreachable!()
}

/// Runs `f` in a new thread.
pub fn spawn<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Result<JoinHandle<T>, SysError> {
    let shared = Arc::new(Shared { done: AtomicU32::new(0), result: UnsafeCell::new(None) });
    let stack = map_mem(STACK + PAGE)?.as_mut_ptr() as usize;
    let _ = syscall(SyscallNumber::UnmapMem as u64, [stack as u64, PAGE as u64, 0, 0]);
    let theirs = shared.clone();
    let run = Box::new(move || {
        let result = f();
        unsafe { *theirs.result.get() = Some(result) };
    });
    // `shared` outlives the thread, because dropping the handle waits for it.
    let start = Box::into_raw(Box::new(Start { run, done: &shared.done }));
    let entry = begin as *const () as u64;
    let args = [entry, (stack + PAGE + STACK) as u64, start as u64, 0];
    if let Err(e) = syscall(SyscallNumber::ThreadSpawn as u64, args) {
        drop(unsafe { Box::from_raw(start) });
        free_stack(stack);
        return Err(e);
    }
    Ok(JoinHandle { shared, stack })
}

fn free_stack(stack: usize) {
    let args = [(stack + PAGE) as u64, STACK as u64, 0, 0];
    if syscall(SyscallNumber::UnmapMem as u64, args).is_ok() {
        reserve_again(stack, STACK + PAGE);
    }
}

impl<T> JoinHandle<T> {
    pub fn is_finished(&self) -> bool {
        self.shared.done.load(Ordering::Acquire) == 1
    }

    /// Waits for the thread and returns its result.
    pub fn join(self) -> T {
        self.wait();
        unsafe { (*self.shared.result.get()).take() }.expect("the thread has ended")
    }

    fn wait(&self) {
        while !self.is_finished() {
            wait_for_change(&self.shared.done, 0, 0);
        }
    }
}

impl<T> Drop for JoinHandle<T> {
    fn drop(&mut self) {
        self.wait();
        free_stack(self.stack);
    }
}
