//! The program's heap, grown with `map_mem`. Memory is reused but never handed back.

use core::alloc::{GlobalAlloc, Layout};
use core::cell::UnsafeCell;
use core::ptr::null_mut;

use new_os_hal::heap::Pools;

const MIN_GROWTH: usize = 64 * 1024;
/// Small blocks are cut from chunks up to this large.
const MIN_CHUNKS: usize = 16 * 1024;

struct UserHeap(UnsafeCell<Pools>);
// Programs have one thread.
unsafe impl Sync for UserHeap {}

#[global_allocator]
static HEAP: UserHeap = UserHeap(UnsafeCell::new(Pools::new()));

unsafe impl GlobalAlloc for UserHeap {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let heap = &mut *self.0.get();
        let ptr = heap.alloc(layout);
        if !ptr.is_null() {
            return ptr;
        }
        let Some(wanted) = layout.size().max(MIN_CHUNKS).checked_add(layout.align()) else {
            return null_mut();
        };
        let Ok(region) = crate::map_mem(wanted.max(MIN_GROWTH).next_multiple_of(4096)) else {
            return null_mut();
        };
        heap.add_region(region.as_mut_ptr(), region.len());
        heap.alloc(layout)
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        (*self.0.get()).dealloc(ptr, layout);
    }
}
