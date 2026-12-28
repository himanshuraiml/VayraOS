//! First-fit free-list heap with coalescing (`no_std`, host-testable).
//!
//! Free blocks form an address-ordered list stored inside the free memory itself.

use core::alloc::Layout;
use core::ptr::null_mut;

const UNIT: usize = 16;

#[repr(C)]
struct Free {
    size: usize,
    next: *mut Free,
}

pub struct Heap {
    head: *mut Free,
    free_bytes: usize,
}

// The heap owns its regions exclusively; callers provide locking.
unsafe impl Send for Heap {}

fn rounded(layout: Layout) -> usize {
    layout.size().max(1).next_multiple_of(UNIT)
}

impl Heap {
    pub const fn new() -> Self {
        Self {
            head: null_mut(),
            free_bytes: 0,
        }
    }

    pub fn free_bytes(&self) -> usize {
        self.free_bytes
    }

    /// Adds memory to the heap. Adjacent regions merge.
    ///
    /// # Safety
    /// `[start, start + size)` must be unused, writable, 16-byte aligned, and given
    /// to the heap for good.
    pub unsafe fn add_region(&mut self, start: *mut u8, size: usize) {
        self.insert(start as *mut Free, size & !(UNIT - 1));
    }

    /// Returns null when no block fits.
    pub fn alloc(&mut self, layout: Layout) -> *mut u8 {
        let size = rounded(layout);
        let align = layout.align().max(UNIT);
        let mut link: *mut *mut Free = &mut self.head;
        unsafe {
            while !(*link).is_null() {
                let block = *link;
                let start = block as usize;
                let end = start + (*block).size;
                let at = start.next_multiple_of(align);
                if at.checked_add(size).is_some_and(|e| e <= end) {
                    let mut rest = (*block).next;
                    if at + size < end {
                        let tail = (at + size) as *mut Free;
                        tail.write(Free {
                            size: end - at - size,
                            next: rest,
                        });
                        rest = tail;
                    }
                    if at > start {
                        (*block).size = at - start;
                        (*block).next = rest;
                    } else {
                        *link = rest;
                    }
                    self.free_bytes -= size;
                    return at as *mut u8;
                }
                link = &mut (*block).next;
            }
        }
        null_mut()
    }

    /// Returns the free block that `ptr` is part of now.
    ///
    /// # Safety
    /// `ptr` must come from [`Self::alloc`] on this heap with the same `layout`.
    pub unsafe fn dealloc(&mut self, ptr: *mut u8, layout: Layout) -> *mut u8 {
        self.insert(ptr as *mut Free, rounded(layout)) as *mut u8
    }

    /// Takes the whole pages out of a free block if they have at least `least` bytes, so
    /// that they can be given back to the system. Returns their start and size.
    ///
    /// # Safety
    /// `block` must be what [`Self::dealloc`] has just returned.
    pub unsafe fn take_pages(&mut self, block: *mut u8, page: usize, least: usize) -> Option<(*mut u8, usize)> {
        let block = block as *mut Free;
        let (start, end) = (block as usize, block as usize + (*block).size);
        let (first, last) = (start.next_multiple_of(page), end / page * page);
        if last.saturating_sub(first) < least {
            return None;
        }
        let mut link: *mut *mut Free = &mut self.head;
        while *link != block {
            link = &mut (**link).next;
        }
        let mut rest = (*block).next;
        if last < end {
            let tail = last as *mut Free;
            tail.write(Free { size: end - last, next: rest });
            rest = tail;
        }
        if first > start {
            (*block).size = first - start;
            (*block).next = rest;
        } else {
            *link = rest;
        }
        self.free_bytes -= last - first;
        Some((first as *mut u8, last - first))
    }

    /// Returns the free block that `block` is part of now.
    unsafe fn insert(&mut self, block: *mut Free, size: usize) -> *mut Free {
        if size == 0 {
            return null_mut();
        }
        self.free_bytes += size;
        let mut prev: *mut Free = null_mut();
        let mut next = self.head;
        while !next.is_null() && next < block {
            prev = next;
            next = (*next).next;
        }
        block.write(Free { size, next });
        if block as usize + size == next as usize {
            (*block).size += (*next).size;
            (*block).next = (*next).next;
        }
        if prev.is_null() {
            self.head = block;
        } else if prev as usize + (*prev).size == block as usize {
            (*prev).size += (*block).size;
            (*prev).next = (*block).next;
            return prev;
        } else {
            (*prev).next = block;
        }
        block
    }
}

/// Block sizes for what programs ask for most.
const SIZES: [usize; 14] = [16, 32, 48, 64, 80, 96, 128, 160, 192, 256, 384, 512, 768, 1024];
/// Blocks are cut from chunks: the first of each size is small, later ones are larger.
const MAX_CHUNK: usize = 16 * 1024;

/// A heap with a list of free blocks for each small size. Taking and giving back such a
/// block takes the same short time however many there are. Memory for small blocks stays
/// with their size.
pub struct Pools {
    heap: Heap,
    free: [*mut Free; SIZES.len()],
    /// The part of the last chunk that was never used.
    fresh: [(usize, usize); SIZES.len()],
    next_chunk: [usize; SIZES.len()],
}

// Like `Heap`.
unsafe impl Send for Pools {}

impl Default for Pools {
    fn default() -> Self {
        Self::new()
    }
}

impl Pools {
    pub const fn new() -> Self {
        Self {
            heap: Heap::new(),
            free: [null_mut(); SIZES.len()],
            fresh: [(0, 0); SIZES.len()],
            next_chunk: [0; SIZES.len()],
        }
    }

    /// # Safety
    /// See [`Heap::add_region`].
    pub unsafe fn add_region(&mut self, start: *mut u8, size: usize) {
        self.heap.add_region(start, size);
    }

    /// Which list blocks for this belong to. Depends on nothing else.
    fn class(layout: Layout) -> Option<usize> {
        if layout.align() > UNIT {
            return None;
        }
        SIZES.iter().position(|s| layout.size() <= *s)
    }

    /// Returns null when more memory is needed.
    pub fn alloc(&mut self, layout: Layout) -> *mut u8 {
        let Some(i) = Self::class(layout) else { return self.heap.alloc(layout) };
        let block = self.free[i];
        if !block.is_null() {
            self.free[i] = unsafe { (*block).next };
            return block as *mut u8;
        }
        let size = SIZES[i];
        if self.fresh[i].0 == self.fresh[i].1 {
            // Whole blocks only.
            let chunk = self.next_chunk[i].max(size * 4);
            let Ok(wanted) = Layout::from_size_align(chunk, UNIT) else { return null_mut() };
            let start = self.heap.alloc(wanted) as usize;
            if start == 0 {
                return null_mut();
            }
            self.fresh[i] = (start, start + chunk);
            self.next_chunk[i] = (chunk * 2).min(MAX_CHUNK / size * size);
        }
        let at = self.fresh[i].0;
        self.fresh[i].0 += size;
        at as *mut u8
    }

    /// If much is free now (`least` bytes in one piece, and `keep` besides), returns whole
    /// pages that are not part of the heap any more, to be given back to the system.
    ///
    /// # Safety
    /// See [`Heap::dealloc`].
    pub unsafe fn dealloc(&mut self, ptr: *mut u8, layout: Layout, page: usize, least: usize, keep: usize) -> Option<(*mut u8, usize)> {
        match Self::class(layout) {
            None => {
                let block = self.heap.dealloc(ptr, layout);
                let much = self.heap.free_bytes() >= least + keep;
                return if much { self.heap.take_pages(block, page, least) } else { None };
            }
            Some(i) => {
                let block = ptr as *mut Free;
                block.write(Free { size: SIZES[i], next: self.free[i] });
                self.free[i] = block;
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[repr(align(4096))]
    struct Arena([u8; 65536]);

    #[test]
    fn random_use_never_overlaps_and_fully_coalesces() {
        let mut arena = Box::new(Arena([0; 65536]));
        let base = arena.0.as_mut_ptr();
        let mut heap = Heap::new();
        // Two adjacent halves, added in reverse order, must merge.
        unsafe {
            heap.add_region(base.add(32768), 32768);
            heap.add_region(base, 32768);
        }
        let mut rng = 0x9E37_79B9_7F4A_7C15u64;
        let mut live: Vec<(*mut u8, Layout, u8)> = Vec::new();
        for step in 0..20_000u32 {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            if rng % 5 < 3 {
                let layout =
                    Layout::from_size_align((rng >> 8) as usize % 900, 1 << ((rng >> 20) % 9))
                        .unwrap();
                let p = heap.alloc(layout);
                if p.is_null() {
                    continue;
                }
                assert_eq!(p as usize % layout.align(), 0);
                let end = p as usize + layout.size();
                assert!(p >= base && end <= base as usize + 65536);
                unsafe { p.write_bytes(step as u8, layout.size()) };
                live.push((p, layout, step as u8));
            } else if !live.is_empty() {
                let (p, layout, tag) = live.swap_remove((rng >> 8) as usize % live.len());
                let bytes = unsafe { core::slice::from_raw_parts(p, layout.size()) };
                assert!(bytes.iter().all(|b| *b == tag), "block was overwritten");
                unsafe { heap.dealloc(p, layout) };
            }
        }
        for (p, layout, _) in live {
            unsafe { heap.dealloc(p, layout) };
        }
        assert_eq!(heap.free_bytes(), 65536);
        let whole = Layout::from_size_align(65536, 4096).unwrap();
        assert_eq!(heap.alloc(whole), base);
        assert!(heap.alloc(Layout::new::<u8>()).is_null());
    }

    #[test]
    fn small_blocks_never_overlap_and_are_used_again() {
        const SIZE: usize = 1 << 20;
        let mut memory = vec![0u128; SIZE / 16];
        let base = memory.as_mut_ptr() as *mut u8;
        let mut pools = Pools::new();
        unsafe { pools.add_region(base, SIZE) };
        let mut rng = 0x9E37_79B9_7F4A_7C15u64;
        let mut live: Vec<(*mut u8, Layout, u8)> = Vec::new();
        let mut returned = 0;
        for step in 0..200_000u32 {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            if live.len() < 400 && rng % 5 < 3 {
                let layout = Layout::from_size_align((rng >> 8) as usize % if rng % 50 == 0 { 9000 } else { 1500 }, 1 << ((rng >> 20) % 7)).unwrap();
                let p = pools.alloc(layout);
                // If blocks were not used again, this would soon run out.
                assert!(!p.is_null(), "step {step}");
                assert_eq!(p as usize % layout.align(), 0);
                assert!(p >= base && p as usize + layout.size() <= base as usize + SIZE);
                unsafe { p.write_bytes(step as u8, layout.size()) };
                live.push((p, layout, step as u8));
            } else if !live.is_empty() {
                let (p, layout, tag) = live.swap_remove((rng >> 8) as usize % live.len());
                let bytes = unsafe { core::slice::from_raw_parts(p, layout.size()) };
                assert!(bytes.iter().all(|b| *b == tag), "block was overwritten");
                if let Some((start, size)) = unsafe { pools.dealloc(p, layout, 4096, 8192, 0) } {
                    assert!(start as usize % 4096 == 0 && size % 4096 == 0 && size >= 8192);
                    unsafe { start.write_bytes(0xEE, size) }; // Not part of the heap now.
                    unsafe { pools.add_region(start, size) };
                    returned += 1;
                }
            }
        }
        assert!(returned > 10);
    }

    #[test]
    fn impossible_sizes_return_null() {
        let mut heap = Heap::new();
        assert!(heap.alloc(Layout::from_size_align(isize::MAX as usize - 4096, 16).unwrap()).is_null());
    }
}
