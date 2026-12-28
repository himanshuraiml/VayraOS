//! Reusable modern VirtIO 1.x split-virtqueue data structures (`no_std`).
//!
//! Shared across `virtio-net` (Soft Bus), `virtio-gpu` (display),
//! `virtio-input` (touch/keyboard), and `virtio-blk` (storage).

#[derive(Debug, Clone, Copy)]
#[repr(C, align(16))]
pub struct VirtqDesc {
    pub addr: u64,
    pub len: u32,
    pub flags: u16,
    pub next: u16,
}

#[derive(Debug, Clone, Copy)]
#[repr(C, align(2))]
pub struct VirtqAvail<const N: usize> {
    pub flags: u16,
    pub idx: u16,
    pub ring: [u16; N],
    pub used_event: u16,
}

#[derive(Debug, Clone, Copy)]
#[repr(C)]
pub struct VirtqUsedElem {
    pub id: u32,
    pub len: u32,
}

#[derive(Debug, Clone, Copy)]
#[repr(C, align(4))]
pub struct VirtqUsed<const N: usize> {
    pub flags: u16,
    pub idx: u16,
    pub ring: [VirtqUsedElem; N],
    pub avail_event: u16,
}

/// Fixed-size split virtqueue suitable for static early-boot allocation.
#[repr(C, align(4096))]
pub struct SplitVirtqueue<const N: usize> {
    pub desc: [VirtqDesc; N],
    pub avail: VirtqAvail<N>,
    pub used: VirtqUsed<N>,
}

impl<const N: usize> SplitVirtqueue<N> {
    pub const fn new() -> Self {
        Self {
            desc: [VirtqDesc {
                addr: 0,
                len: 0,
                flags: 0,
                next: 0,
            }; N],
            avail: VirtqAvail {
                flags: 0,
                idx: 0,
                ring: [0; N],
                used_event: 0,
            },
            used: VirtqUsed {
                flags: 0,
                idx: 0,
                ring: [VirtqUsedElem { id: 0, len: 0 }; N],
                avail_event: 0,
            },
        }
    }

    #[inline]
    pub fn desc_addr(&self) -> u64 {
        self.desc.as_ptr() as u64
    }

    #[inline]
    pub fn avail_addr(&self) -> u64 {
        (&self.avail as *const VirtqAvail<N>) as u64
    }

    #[inline]
    pub fn used_addr(&self) -> u64 {
        (&self.used as *const VirtqUsed<N>) as u64
    }
}
