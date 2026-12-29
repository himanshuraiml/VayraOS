//! Physical frames and the kernel heap.
//!
//! The heap grows from the frame allocator on demand and never shrinks. Anything a
//! program can trigger must use fallible allocation (`try_reserve`), because a failed
//! ordinary allocation panics the kernel.

use core::alloc::{GlobalAlloc, Layout};

use new_os_hal::frames::{FrameAllocator, PAGE_SIZE};
use new_os_hal::heap::Heap;

use crate::arch;
use crate::lock::IrqLock;

pub static FRAMES: IrqLock<FrameAllocator<'static>> = IrqLock::new(FrameAllocator::empty());

const MIN_GROWTH: usize = 64 * 1024;

struct KernelHeap(IrqLock<Heap>);

#[global_allocator]
static HEAP: KernelHeap = KernelHeap(IrqLock::new(Heap::new()));

unsafe impl GlobalAlloc for KernelHeap {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let mut heap = self.0.lock();
        let ptr = heap.alloc(layout);
        if !ptr.is_null() {
            return ptr;
        }
        let Some(wanted) = layout.size().checked_add(layout.align()) else {
            return ptr;
        };
        let pages = wanted.max(MIN_GROWTH).div_ceil(PAGE_SIZE);
        let Some(region) = FRAMES.lock().alloc_contiguous(pages) else {
            return ptr;
        };
        heap.add_region(region as *mut u8, pages * PAGE_SIZE);
        heap.alloc(layout)
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        self.0.lock().dealloc(ptr, layout);
    }
}

/// Empty (zeroed) pages, taken before they are needed: that takes long and needs no kernel lock.
/// Those that are left go back at the end.
pub struct EmptyPages {
    /// Each page begins with the address of the next one.
    first: usize,
}

impl EmptyPages {
    /// Pages that are taken or given back while others wait for the allocator.
    const AT_ONCE: usize = 64;

    /// Takes `count` pages if at least `keep` stay free after that.
    pub fn take(count: usize, keep: usize) -> Option<Self> {
        let mut all = Self { first: 0 };
        let mut left = count;
        while left > 0 {
            let mut some = [0; Self::AT_ONCE];
            let some = &mut some[..left.min(Self::AT_ONCE)];
            {
                let mut frames = FRAMES.lock();
                if frames.free_frames() < left.saturating_add(keep) {
                    return None;
                }
                some.iter_mut().for_each(|page| *page = frames.alloc().expect("counted"));
            }
            left -= some.len();
            for page in some {
                unsafe {
                    core::ptr::write_bytes(*page as *mut u8, 0, PAGE_SIZE);
                    *(*page as *mut usize) = all.first;
                }
                all.first = *page;
                arch::while_waiting();
            }
        }
        Some(all)
    }

    /// `None` when there are no more.
    pub fn next(&mut self) -> Option<usize> {
        let page = self.first;
        (page != 0).then(|| unsafe {
            self.first = core::mem::take(&mut *(page as *mut usize));
            page
        })
    }
}

impl Drop for EmptyPages {
    fn drop(&mut self) {
        while self.first != 0 {
            let mut frames = FRAMES.lock();
            for _ in 0..Self::AT_ONCE {
                let Some(page) = self.next() else { break };
                frames.free(page);
            }
        }
    }
}

/// Hands `[start, end)` to the frame allocator, keeping `reserved` out of it, which is in
/// order. The allocator's own bitmap goes to the first place that is large enough.
///
/// # Safety
/// The range must be mapped, unused RAM. Call once during early boot.
pub unsafe fn init(start: usize, end: usize, reserved: &[(usize, usize)]) {
    let words = FrameAllocator::words_for(start, end);
    let mut at = start;
    for r in reserved {
        if r.0 < at + words * 8 && r.1 > at {
            at = r.1.next_multiple_of(PAGE_SIZE);
        }
    }
    let bitmap = core::slice::from_raw_parts_mut(at as *mut u64, words);
    let mut frames = FRAMES.lock();
    // On a PC there may be usable memory before the bitmap; it is small, and left alone.
    frames.init(at + words * 8, end, bitmap);
    reserved.iter().for_each(|r| frames.reserve(r.0, r.1));
}
