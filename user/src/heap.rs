//! The program's memory: a heap that grows when needed and gives large free parts back.

use core::alloc::{GlobalAlloc, Layout};
use core::cell::UnsafeCell;
use core::ptr::null_mut;
use core::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use new_os_abi::syscall::SyscallNumber;
use new_os_hal::heap::Pools;

use crate::sync::{Mutex, RawLock};
use crate::{syscall, SysError, MAX_MAP};

pub const PAGE: usize = 4096;
const MIN_GROWTH: usize = 64 * 1024;
/// A large heap grows by a part of its size, so that it does not have to do it all the time.
const MAX_GROWTH: usize = 2 * 1024 * 1024;
/// Small blocks are cut from chunks up to this large.
const MIN_CHUNKS: usize = 16 * 1024;
/// Free memory goes back to the system in pieces of at least this size...
const GIVE_BACK: usize = 256 * 1024;
/// ... unless less than this would be left, which is probably needed again soon.
const KEEP: usize = 1024 * 1024;

/// Addresses whose memory was given back: they are used again before new ones.
struct Holes {
    holes: [(usize, usize); 64],
    count: usize,
}

static HOLES: Mutex<Holes> = Mutex::new(Holes { holes: [(0, 0); 64], count: 0 });

impl Holes {
    /// `false` if there is no room to remember it.
    fn add(&mut self, mut start: usize, mut len: usize) -> bool {
        // At most one ends here and one begins here.
        while let Some(i) = self.holes[..self.count].iter().position(|h| h.0 + h.1 == start || start + len == h.0) {
            let hole = self.holes[i];
            self.count -= 1;
            self.holes[i] = self.holes[self.count];
            (start, len) = (start.min(hole.0), len + hole.1);
        }
        if self.count == self.holes.len() {
            return false;
        }
        self.holes[self.count] = (start, len);
        self.count += 1;
        true
    }

    /// The start of `len` free bytes in the smallest hole that has them.
    fn take(&mut self, len: usize) -> Option<usize> {
        let fitting = (0..self.count).filter(|i| self.holes[*i].1 >= len);
        let i = fitting.min_by_key(|i| self.holes[*i].1)?;
        let (start, all) = self.holes[i];
        self.holes[i] = (start + len, all - len);
        if all == len {
            self.count -= 1;
            self.holes[i] = self.holes[self.count];
        }
        Some(start)
    }
}

fn unmap(start: usize, len: usize) {
    for at in (start..start + len).step_by(MAX_MAP as usize) {
        let part = (start + len - at).min(MAX_MAP as usize);
        let _ = syscall(SyscallNumber::UnmapMem as u64, [at as u64, part as u64, 0, 0]);
    }
}

/// Requests new zeroed memory, rounded up to whole pages.
pub fn map_mem(bytes: usize) -> Result<&'static mut [u8], SysError> {
    let len = bytes.checked_next_multiple_of(PAGE).ok_or(SysError::NoMemory)?;
    // Kept until the end: parts without an address must follow each other.
    let mut holes = HOLES.lock();
    let hole = holes.take(len);
    let mut start = hole.unwrap_or(0);
    let mut done = 0;
    loop {
        let part = (len - done).min(MAX_MAP as usize);
        let at = hole.map_or(0, |h| h + done);
        match syscall(SyscallNumber::MapMem as u64, [part as u64, at as u64, 0, 0]) {
            Ok([address, ..]) if done == 0 => start = address as usize,
            Ok(_) => {}
            Err(e) => {
                unmap(start, done);
                let addresses = if hole.is_some() { len } else { done };
                if addresses > 0 {
                    holes.add(start, addresses);
                }
                return Err(e);
            }
        }
        done += part;
        if done >= len {
            return Ok(unsafe { core::slice::from_raw_parts_mut(start as *mut u8, bytes) });
        }
    }
}

/// Gives memory from [`map_mem`] back to the system. `false` if it stays.
///
/// # Safety
/// These must be whole pages that nothing uses any more.
pub unsafe fn unmap_mem(start: *mut u8, len: usize) -> bool {
    let mut holes = HOLES.lock();
    // Only then: once it can be found there, somebody may map it again.
    let known = holes.add(start as usize, len);
    if known {
        unmap(start as usize, len);
    }
    known
}

/// Lets addresses be used again whose memory is gone already.
pub(crate) fn reserve_again(start: usize, len: usize) {
    HOLES.lock().add(start, len);
}

static MOST: AtomicUsize = AtomicUsize::new(usize::MAX);

/// From now on the heap grows no larger. For programs that read what strangers made: they end
/// before others have no memory left.
pub fn limit_heap(bytes: usize) {
    MOST.store(bytes, Relaxed);
}

struct UserHeap {
    lock: RawLock,
    pools: UnsafeCell<Pools>,
}
// Only used with the lock.
unsafe impl Sync for UserHeap {}

#[global_allocator]
static HEAP: UserHeap = UserHeap { lock: RawLock::new(), pools: UnsafeCell::new(Pools::new()) };

impl UserHeap {
    fn with<R>(&self, f: impl FnOnce(&mut Pools) -> R) -> R {
        self.lock.acquire();
        let result = f(unsafe { &mut *self.pools.get() });
        self.lock.release();
        result
    }
}

unsafe impl GlobalAlloc for UserHeap {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        self.with(|heap| {
            let ptr = heap.alloc(layout);
            if !ptr.is_null() {
                return ptr;
            }
            let Some(wanted) = layout.size().max(MIN_CHUNKS).checked_add(layout.align()) else {
                return null_mut();
            };
            let left = MOST.load(Relaxed).saturating_sub(heap.size());
            if wanted > left {
                return null_mut();
            }
            let growth = (heap.size() / 32).clamp(MIN_GROWTH, MAX_GROWTH);
            // Near the end of the memory there may still be room for only what is needed.
            let mut regions = [growth, MIN_GROWTH, 0].into_iter().map(|least| map_mem(wanted.max(least.min(left)).next_multiple_of(PAGE)));
            let Some(region) = regions.find_map(Result::ok) else {
                return null_mut();
            };
            heap.add_region(region.as_mut_ptr(), region.len());
            heap.alloc(layout)
        })
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        self.with(|heap| {
            let keep = KEEP.max(heap.size() / 16);
            if let Some((start, len)) = heap.dealloc(ptr, layout, PAGE, GIVE_BACK, keep) {
                if !unmap_mem(start, len) {
                    heap.add_region(start, len);
                }
            }
        });
    }
}
