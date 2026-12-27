//! `no_std` power-of-two Buddy Allocator for physical 4 KiB page frames.
//!
//! Supports allocation and freeing of contiguous blocks of size `2^order` frames
//! with automatic buddy coalescing on free to minimize fragmentation across
//! phone (2–4 GB) and laptop (8 GB+) memory pools.

pub const PAGE_SIZE: usize = 4096;
/// Supports orders 0..=8 (4 KiB up to 1 MiB contiguous blocks per allocation).
pub const MAX_ORDER: usize = 8;
pub const MAX_BUDDY_FRAMES: usize = 1 << MAX_ORDER; // 256 frames (1 MiB pool per arena)

/// Compact, zero-heap-allocation buddy arena tracking up to `2^MAX_ORDER` frames.
#[derive(Clone)]
pub struct BuddyArena {
    base_addr: usize,
    total_frames: usize,
    /// `free[i]` is true when frame `i` is allocated as part of an active block.
    allocated: [bool; MAX_BUDDY_FRAMES],
    /// Records the allocation order at the starting frame index of an allocated block.
    block_order: [u8; MAX_BUDDY_FRAMES],
}

impl BuddyArena {
    pub const fn new(base_addr: usize, total_frames: usize) -> Self {
        let clamped = if total_frames > MAX_BUDDY_FRAMES {
            MAX_BUDDY_FRAMES
        } else {
            total_frames
        };
        Self {
            base_addr,
            total_frames: clamped,
            allocated: [false; MAX_BUDDY_FRAMES],
            block_order: [0; MAX_BUDDY_FRAMES],
        }
    }

    /// Allocates a naturally-aligned contiguous block of `2^order` 4 KiB frames.
    pub fn alloc_order(&mut self, order: usize) -> Option<usize> {
        if order > MAX_ORDER {
            return None;
        }
        let size = 1usize << order;
        let mut idx = 0usize;
        while idx + size <= self.total_frames {
            let mut free = true;
            for offset in 0..size {
                if self.allocated[idx + offset] {
                    free = false;
                    break;
                }
            }
            if free {
                for offset in 0..size {
                    self.allocated[idx + offset] = true;
                }
                self.block_order[idx] = order as u8;
                return Some(self.base_addr + idx * PAGE_SIZE);
            }
            idx += size;
        }
        None
    }

    /// Allocates a single 4 KiB physical frame (order 0).
    pub fn alloc_frame(&mut self) -> Option<usize> {
        self.alloc_order(0)
    }

    /// Frees a block previously returned by `alloc_order`/`alloc_frame`,
    /// making adjacent buddy blocks immediately reusable for higher-order requests.
    pub fn free_frame(&mut self, phys_addr: usize) -> bool {
        if phys_addr < self.base_addr {
            return false;
        }
        let rel = phys_addr - self.base_addr;
        if (rel % PAGE_SIZE) != 0 {
            return false;
        }
        let idx = rel / PAGE_SIZE;
        if idx >= self.total_frames || !self.allocated[idx] {
            return false;
        }
        let order = self.block_order[idx] as usize;
        let size = 1usize << order;
        if idx + size > self.total_frames {
            return false;
        }
        for offset in 0..size {
            self.allocated[idx + offset] = false;
        }
        self.block_order[idx] = 0;
        true
    }

    pub fn used_frames(&self) -> usize {
        self.allocated[..self.total_frames]
            .iter()
            .filter(|&&used| used)
            .count()
    }

    pub fn free_frames(&self) -> usize {
        self.total_frames.saturating_sub(self.used_frames())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allocates_frees_and_coalesces_buddy_blocks() {
        let mut arena = BuddyArena::new(0x4040_0000, 16);
        let a = arena.alloc_order(1).expect("2-frame block A");
        let b = arena.alloc_order(1).expect("2-frame block B");
        assert_eq!(b - a, 2 * PAGE_SIZE);
        assert_eq!(arena.used_frames(), 4);

        // Free both buddies and allocate a 4-frame (order 2) block spanning them.
        assert!(arena.free_frame(a));
        assert!(arena.free_frame(b));
        assert_eq!(arena.used_frames(), 0);

        let coalesced = arena.alloc_order(2).expect("coalesced 4-frame block");
        assert_eq!(coalesced, a);
        assert_eq!(arena.used_frames(), 4);
    }

    #[test]
    fn rejects_double_free_and_out_of_range() {
        let mut arena = BuddyArena::new(0x4040_0000, 8);
        let f = arena.alloc_frame().unwrap();
        assert!(arena.free_frame(f));
        assert!(!arena.free_frame(f));
        assert!(!arena.free_frame(0x1000));
    }
}
