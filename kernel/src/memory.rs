//! Minimal bitmap physical frame allocator (4 KiB frames).

pub const PAGE_SIZE: usize = 4096;
const MAX_BITMAP_WORDS: usize = 64; // Tracks up to 64 * 64 * 4 KiB = 16 MiB in M1 skeleton.

pub struct FrameAllocator {
    bitmap: [u64; MAX_BITMAP_WORDS],
    total_frames: usize,
    base_addr: usize,
}

impl FrameAllocator {
    pub const fn new(base_addr: usize, total_frames: usize) -> Self {
        let clamped = if total_frames > MAX_BITMAP_WORDS * 64 {
            MAX_BITMAP_WORDS * 64
        } else {
            total_frames
        };
        Self {
            bitmap: [0; MAX_BITMAP_WORDS],
            total_frames: clamped,
            base_addr,
        }
    }

    /// Allocates the first free 4 KiB physical frame and returns its physical address.
    pub fn alloc_frame(&mut self) -> Option<usize> {
        for (word_idx, word) in self.bitmap.iter_mut().enumerate() {
            if *word != u64::MAX {
                for bit in 0..64 {
                    let frame_idx = word_idx * 64 + bit;
                    if frame_idx >= self.total_frames {
                        return None;
                    }
                    if (*word & (1u64 << bit)) == 0 {
                        *word |= 1u64 << bit;
                        return Some(self.base_addr + frame_idx * PAGE_SIZE);
                    }
                }
            }
        }
        None
    }

    /// Releases a previously allocated frame back to the pool.
    #[allow(dead_code)]
    pub fn free_frame(&mut self, phys_addr: usize) {
        if phys_addr < self.base_addr {
            return;
        }
        let frame_idx = (phys_addr - self.base_addr) / PAGE_SIZE;
        if frame_idx >= self.total_frames {
            return;
        }
        let word_idx = frame_idx / 64;
        let bit = frame_idx % 64;
        self.bitmap[word_idx] &= !(1u64 << bit);
    }

    pub fn used_frames(&self) -> usize {
        self.bitmap.iter().map(|w| w.count_ones() as usize).sum()
    }
}
