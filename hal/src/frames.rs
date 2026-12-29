//! Bitmap physical frame allocator (4 KiB frames, `no_std`, host-testable).

pub const PAGE_SIZE: usize = 4096;

/// One bit per frame, in a bitmap supplied by the caller so it can match the RAM size.
pub struct FrameAllocator<'a> {
    bitmap: &'a mut [u64],
    base: usize,
    total: usize,
    used: usize,
    hint: usize,
}

impl<'a> FrameAllocator<'a> {
    pub const fn empty() -> Self {
        Self {
            bitmap: &mut [],
            base: 0,
            total: 0,
            used: 0,
            hint: 0,
        }
    }

    /// Bitmap words needed to track `[base, end)`.
    pub const fn words_for(base: usize, end: usize) -> usize {
        (end.saturating_sub(base) / PAGE_SIZE).div_ceil(64)
    }

    /// Manages `[base, end)`. Memory beyond the bitmap's capacity is ignored.
    pub fn init(&mut self, base: usize, end: usize, bitmap: &'a mut [u64]) {
        bitmap.fill(0);
        self.base = (base + PAGE_SIZE - 1) & !(PAGE_SIZE - 1);
        self.total = (end.saturating_sub(self.base) / PAGE_SIZE).min(bitmap.len() * 64);
        self.bitmap = bitmap;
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
            // Large gaps between blocks of memory go faster.
            if idx % 64 == 0 && addr + 64 * PAGE_SIZE <= end.min(limit) {
                self.used += self.bitmap[idx / 64].count_zeros() as usize;
                self.bitmap[idx / 64] = u64::MAX;
                addr += 64 * PAGE_SIZE;
                continue;
            }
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

    /// Allocates `count` physically adjacent frames.
    pub fn alloc_contiguous(&mut self, count: usize) -> Option<usize> {
        let mut run = 0;
        let mut idx = 0;
        while count > 0 && idx < self.total {
            let word = self.bitmap[idx / 64];
            if idx % 64 == 0 && word == u64::MAX {
                run = 0;
                idx += 64;
                continue;
            }
            run = if word & (1 << (idx % 64)) == 0 { run + 1 } else { 0 };
            idx += 1;
            if run == count {
                let start = self.base + (idx - count) * PAGE_SIZE;
                self.reserve(start, start + count * PAGE_SIZE);
                return Some(start);
            }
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
        let mut bits = [u64::MAX; 2];
        let mut f = FrameAllocator::empty();
        f.init(0x1000, 0x1000 + 100 * PAGE_SIZE, &mut bits);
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
        let mut bits = [0; 1];
        let mut f = FrameAllocator::empty();
        f.init(0x1000, 0x5000, &mut bits);
        f.reserve(0x0, 0x2800);
        assert_eq!(f.free_frames(), 2);
        assert_eq!(f.alloc(), Some(0x3000));
        assert_eq!(f.alloc(), Some(0x4000));
        assert_eq!(f.alloc(), None);
        assert!(!f.free(0x9000));

        let mut bits = [0; 5];
        f.init(0, 300 * PAGE_SIZE, &mut bits);
        f.reserve(70 * PAGE_SIZE, 71 * PAGE_SIZE);
        f.reserve(3 * PAGE_SIZE, 290 * PAGE_SIZE);
        assert_eq!(f.free_frames(), 13);
        f.reserve(0, 300 * PAGE_SIZE);
        assert_eq!((f.free_frames(), f.alloc()), (0, None));
    }

    #[test]
    fn contiguous_runs_skip_used_frames() {
        let mut bits = [0; 4];
        let mut f = FrameAllocator::empty();
        f.init(0, 200 * PAGE_SIZE, &mut bits);
        f.reserve(0, 64 * PAGE_SIZE);
        f.reserve(70 * PAGE_SIZE, 71 * PAGE_SIZE);
        assert_eq!(f.alloc_contiguous(6), Some(64 * PAGE_SIZE));
        assert_eq!(f.alloc_contiguous(129), Some(71 * PAGE_SIZE));
        assert_eq!(f.alloc_contiguous(1), None);
        assert_eq!(f.free_frames(), 0);
    }
}
