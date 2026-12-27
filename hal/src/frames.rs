//! Bitmap physical frame allocator (4 KiB frames, `no_std`, host-testable).

pub const PAGE_SIZE: usize = 4096;

/// Tracks up to `WORDS * 64` frames starting at `base`.
pub struct FrameAllocator<const WORDS: usize> {
    bitmap: [u64; WORDS],
    base: usize,
    total: usize,
    used: usize,
    hint: usize,
}

impl<const WORDS: usize> FrameAllocator<WORDS> {
    pub const fn empty() -> Self {
        Self {
            bitmap: [0; WORDS],
            base: 0,
            total: 0,
            used: 0,
            hint: 0,
        }
    }

    /// Manages `[base, end)`. Memory beyond the bitmap's capacity is ignored.
    pub fn init(&mut self, base: usize, end: usize) {
        self.bitmap = [0; WORDS];
        self.base = (base + PAGE_SIZE - 1) & !(PAGE_SIZE - 1);
        self.total = (end.saturating_sub(self.base) / PAGE_SIZE).min(WORDS * 64);
        self.used = 0;
        self.hint = 0;
    }

    pub fn total_frames(&self) -> usize {
        self.total
    }

    pub fn free_frames(&self) -> usize {
        self.total - self.used
    }

    /// Marks every frame overlapping `[start, end)` as used.
    pub fn reserve(&mut self, start: usize, end: usize) {
        let limit = self.base + self.total * PAGE_SIZE;
        let mut addr = start.max(self.base) & !(PAGE_SIZE - 1);
        while addr < end.min(limit) {
            let idx = (addr - self.base) / PAGE_SIZE;
            if self.bitmap[idx / 64] & (1 << (idx % 64)) == 0 {
                self.bitmap[idx / 64] |= 1 << (idx % 64);
                self.used += 1;
            }
            addr += PAGE_SIZE;
        }
    }

    pub fn alloc(&mut self) -> Option<usize> {
        if self.used == self.total {
            return None;
        }
        let words = self.total.div_ceil(64);
        for step in 0..words {
            let w = (self.hint + step) % words;
            if self.bitmap[w] == u64::MAX {
                continue;
            }
            let idx = w * 64 + (!self.bitmap[w]).trailing_zeros() as usize;
            if idx >= self.total {
                continue;
            }
            self.bitmap[w] |= 1 << (idx % 64);
            self.used += 1;
            self.hint = w;
            return Some(self.base + idx * PAGE_SIZE);
        }
        None
    }

    /// Returns `false` for addresses that were not allocated (including double frees).
    pub fn free(&mut self, addr: usize) -> bool {
        if addr < self.base || addr % PAGE_SIZE != 0 {
            return false;
        }
        let idx = (addr - self.base) / PAGE_SIZE;
        if idx >= self.total || self.bitmap[idx / 64] & (1 << (idx % 64)) == 0 {
            return false;
        }
        self.bitmap[idx / 64] &= !(1 << (idx % 64));
        self.used -= 1;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allocates_every_frame_once_then_reuses_freed() {
        let mut f: FrameAllocator<2> = FrameAllocator::empty();
        f.init(0x1000, 0x1000 + 100 * PAGE_SIZE);
        let mut seen = std::collections::HashSet::new();
        while let Some(a) = f.alloc() {
            assert!((0x1000..0x1000 + 100 * PAGE_SIZE).contains(&a));
            assert!(seen.insert(a));
        }
        assert_eq!(seen.len(), 100);
        assert!(f.free(0x5000));
        assert!(!f.free(0x5000), "double free must be rejected");
        assert_eq!(f.alloc(), Some(0x5000));
        assert_eq!(f.free_frames(), 0);
    }

    #[test]
    fn reserved_and_foreign_frames_are_never_handed_out() {
        let mut f: FrameAllocator<1> = FrameAllocator::empty();
        f.init(0x1000, 0x5000);
        f.reserve(0x0, 0x2800);
        assert_eq!(f.free_frames(), 2);
        assert_eq!(f.alloc(), Some(0x3000));
        assert_eq!(f.alloc(), Some(0x4000));
        assert_eq!(f.alloc(), None);
        assert!(!f.free(0x9000));
    }
}
