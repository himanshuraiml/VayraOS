//! First-fit heap with coalescing (`no_std`, host-testable).
//!
//! Free blocks form a search tree by their address, stored inside the free memory itself.
//! Each knows the size of the largest one below it, so that the first block that is large
//! enough is found in a few steps, however many there are.

use core::alloc::Layout;
use core::ptr::null_mut;

/// A free block must have room for its place in the tree.
const UNIT: usize = 32;

#[repr(C)]
struct Free {
    size: usize,
    /// Of the largest block of this and all below it.
    most: usize,
    /// With lower addresses, and with higher ones.
    left: *mut Free,
    right: *mut Free,
}

pub struct Heap {
    root: *mut Free,
    free_bytes: usize,
}

// The heap owns its regions exclusively; callers provide locking.
unsafe impl Send for Heap {}

fn rounded(layout: Layout) -> usize {
    layout.size().max(1).next_multiple_of(UNIT)
}

/// Blocks with a higher rank are above others. It looks random, so that the tree is flat
/// whatever the order in which blocks come and go.
fn rank(block: *mut Free) -> u64 {
    let x = (block as u64 >> 5).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    (x ^ x >> 32).wrapping_mul(0xD6E8_FEB8_6659_FD93)
}

unsafe fn most(tree: *mut Free) -> usize {
    if tree.is_null() { 0 } else { (*tree).most }
}

unsafe fn update(tree: *mut Free) {
    (*tree).most = (*tree).size.max(most((*tree).left)).max(most((*tree).right));
}

/// The blocks before an address, and those after it.
unsafe fn split(tree: *mut Free, at: *mut Free) -> (*mut Free, *mut Free) {
    if tree.is_null() {
        return (tree, tree);
    }
    if tree < at {
        let (left, right) = split((*tree).right, at);
        (*tree).right = left;
        update(tree);
        (tree, right)
    } else {
        let (left, right) = split((*tree).left, at);
        (*tree).left = right;
        update(tree);
        (left, tree)
    }
}

/// All in `left` are before all in `right`.
unsafe fn join(left: *mut Free, right: *mut Free) -> *mut Free {
    if left.is_null() {
        return right;
    }
    if right.is_null() {
        return left;
    }
    if rank(left) > rank(right) {
        (*left).right = join((*left).right, right);
        update(left);
        left
    } else {
        (*right).left = join(left, (*right).left);
        update(right);
        right
    }
}

unsafe fn with(tree: *mut Free, block: *mut Free) -> *mut Free {
    if tree.is_null() || rank(block) > rank(tree) {
        ((*block).left, (*block).right) = split(tree, block);
        update(block);
        return block;
    }
    if block < tree {
        (*tree).left = with((*tree).left, block);
    } else {
        (*tree).right = with((*tree).right, block);
    }
    update(tree);
    tree
}

unsafe fn without(tree: *mut Free, block: *mut Free) -> *mut Free {
    if tree == block {
        return join((*tree).left, (*tree).right);
    }
    if block < tree {
        (*tree).left = without((*tree).left, block);
    } else {
        (*tree).right = without((*tree).right, block);
    }
    update(tree);
    tree
}

/// The first block with this many bytes.
unsafe fn first(mut tree: *mut Free, size: usize) -> *mut Free {
    while most(tree) >= size {
        if most((*tree).left) >= size {
            tree = (*tree).left;
        } else if (*tree).size >= size {
            return tree;
        } else {
            tree = (*tree).right;
        }
    }
    null_mut()
}

/// The same, but it must also have room for the alignment. This may look at many.
unsafe fn first_aligned(tree: *mut Free, size: usize, align: usize) -> *mut Free {
    if most(tree) < size {
        return null_mut();
    }
    let found = first_aligned((*tree).left, size, align);
    if !found.is_null() {
        return found;
    }
    let start = tree as usize;
    if (start.next_multiple_of(align) - start).checked_add(size).is_some_and(|s| s <= (*tree).size) {
        return tree;
    }
    first_aligned((*tree).right, size, align)
}

impl Heap {
    pub const fn new() -> Self {
        Self {
            root: null_mut(),
            free_bytes: 0,
        }
    }

    pub fn free_bytes(&self) -> usize {
        self.free_bytes
    }

    /// Adds memory to the heap. Adjacent regions merge.
    ///
    /// # Safety
    /// `[start, start + size)` must be unused, writable, 32-byte aligned, and given
    /// to the heap for good.
    pub unsafe fn add_region(&mut self, start: *mut u8, size: usize) {
        self.insert(start as *mut Free, size & !(UNIT - 1));
    }

    /// Returns null when no block fits.
    pub fn alloc(&mut self, layout: Layout) -> *mut u8 {
        if layout.size() > isize::MAX as usize - UNIT {
            return null_mut();
        }
        let size = rounded(layout);
        let align = layout.align().max(UNIT);
        unsafe {
            // One in which it fits wherever that begins.
            let mut block = first(self.root, size.saturating_add(align - UNIT));
            if block.is_null() && align > UNIT {
                block = first_aligned(self.root, size, align);
            }
            if block.is_null() {
                return null_mut();
            }
            let start = block as usize;
            let (at, end) = (start.next_multiple_of(align), start + (*block).size);
            self.root = without(self.root, block);
            self.put(start, at);
            self.put(at + size, end);
            self.free_bytes -= size;
            at as *mut u8
        }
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
        self.root = without(self.root, block);
        self.put(start, first);
        self.put(last, end);
        self.free_bytes -= last - first;
        Some((first as *mut u8, last - first))
    }

    /// Makes a block of what is between two addresses, which has no free neighbours.
    unsafe fn put(&mut self, start: usize, end: usize) {
        if start < end {
            let block = start as *mut Free;
            block.write(Free { size: end - start, most: 0, left: null_mut(), right: null_mut() });
            self.root = with(self.root, block);
        }
    }

    /// Returns the free block that `block` is part of now.
    unsafe fn insert(&mut self, block: *mut Free, size: usize) -> *mut Free {
        if size == 0 {
            return null_mut();
        }
        self.free_bytes += size;
        let (mut prev, mut next, mut at) = (null_mut::<Free>(), null_mut::<Free>(), self.root);
        while !at.is_null() {
            if at < block {
                prev = at;
                at = (*at).right;
            } else {
                next = at;
                at = (*at).left;
            }
        }
        let (mut start, mut end) = (block as usize, block as usize + size);
        if end == next as usize {
            end += (*next).size;
            self.root = without(self.root, next);
        }
        if !prev.is_null() && prev as usize + (*prev).size == start {
            start = prev as usize;
            self.root = without(self.root, prev);
        }
        self.put(start, end);
        start as *mut Free
    }
}

/// The next free block of the same size.
struct Next(*mut Next);

/// The alignment of small blocks, and their smallest size.
const SMALL: usize = 16;
/// Block sizes for what programs ask for most.
const SIZES: [usize; 15] = [16, 32, 48, 64, 80, 96, 128, 160, 192, 256, 384, 512, 576, 768, 1024];
/// Blocks are cut from chunks: the first of each size is small, later ones are larger.
const MAX_CHUNK: usize = 16 * 1024;

/// A heap with a list of free blocks for each small size. Taking and giving back such a
/// block takes the same short time however many there are. Memory for small blocks stays
/// with their size.
pub struct Pools {
    heap: Heap,
    /// All memory it has.
    size: usize,
    free: [*mut Next; SIZES.len()],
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
            size: 0,
            free: [null_mut(); SIZES.len()],
            fresh: [(0, 0); SIZES.len()],
            next_chunk: [0; SIZES.len()],
        }
    }

    /// # Safety
    /// See [`Heap::add_region`].
    pub unsafe fn add_region(&mut self, start: *mut u8, size: usize) {
        self.heap.add_region(start, size);
        self.size += size;
    }

    pub fn size(&self) -> usize {
        self.size
    }

    /// Which list blocks for this belong to. Depends on nothing else.
    fn class(layout: Layout) -> Option<usize> {
        if layout.align() > SMALL {
            return None;
        }
        SIZES.iter().position(|s| layout.size() <= *s)
    }

    /// Returns null when more memory is needed.
    pub fn alloc(&mut self, layout: Layout) -> *mut u8 {
        let Some(i) = Self::class(layout) else { return self.heap.alloc(layout) };
        let block = self.free[i];
        if !block.is_null() {
            self.free[i] = unsafe { (*block).0 };
            return block as *mut u8;
        }
        let size = SIZES[i];
        if self.fresh[i].0 == self.fresh[i].1 {
            // Whole blocks only.
            let chunk = self.next_chunk[i].max(size * 4);
            let Ok(wanted) = Layout::from_size_align(chunk, SMALL) else { return null_mut() };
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
                let taken = if much { self.heap.take_pages(block, page, least) } else { None };
                self.size -= taken.map_or(0, |t| t.1);
                return taken;
            }
            Some(i) => {
                let block = ptr as *mut Next;
                block.write(Next(self.free[i]));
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
    fn very_many_free_blocks_are_no_problem() {
        const COUNT: usize = 200_000;
        let layout = Layout::from_size_align(64, 32).unwrap();
        let memory = vec![[0u128; 4]; COUNT + 1];
        let mut heap = Heap::new();
        let start = (memory.as_ptr() as usize).next_multiple_of(32);
        unsafe { heap.add_region(start as *mut u8, COUNT * 64) };
        let all: Vec<_> = (0..COUNT).map(|_| heap.alloc(layout)).collect();
        assert!(all.windows(2).all(|p| p[0] < p[1]) && heap.alloc(layout).is_null());
        for p in all.iter().step_by(2) {
            unsafe { heap.dealloc(*p, layout) };
        }
        // None of them is large enough; with a list, this would look at each every time.
        let large = Layout::from_size_align(65, 32).unwrap();
        assert!((0..100_000).all(|_| heap.alloc(large).is_null()));
        assert_eq!(heap.alloc(layout), all[0]);
        unsafe { heap.dealloc(all[1], layout) };
        assert_eq!(heap.alloc(large), all[1]);
        assert_eq!(heap.free_bytes(), (COUNT / 2 - 1) * 64 + 64 - 96);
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
