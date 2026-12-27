//! VirtIO block driver (MMIO v2). One request at a time per disk.

use alloc::boxed::Box;
use alloc::vec;
use alloc::vec::Vec;
use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{fence, Ordering};

use new_os_abi::syscall::{DISK_BLOCK, MAX_DISK_RUN};

use crate::virtqueue::SplitVirtqueue;

pub const SECTOR_SIZE: usize = 512;
pub const SECTORS_PER_BLOCK: u64 = (DISK_BLOCK / SECTOR_SIZE) as u64;
/// Smaller disks only hold the desktop state.
pub const MIN_FS_SECTORS: u64 = (4 << 20) / SECTOR_SIZE as u64;

const REG_DEVICE_FEATURES: usize = 0x010;
const REG_DEVICE_FEATURES_SEL: usize = 0x014;
const REG_DRIVER_FEATURES: usize = 0x020;
const REG_DRIVER_FEATURES_SEL: usize = 0x024;
const REG_QUEUE_SEL: usize = 0x030;
const REG_QUEUE_NUM_MAX: usize = 0x034;
const REG_QUEUE_NUM: usize = 0x038;
const REG_QUEUE_READY: usize = 0x044;
const REG_QUEUE_NOTIFY: usize = 0x050;
const REG_STATUS: usize = 0x070;
const REG_QUEUE_DESC_LOW: usize = 0x080;
const REG_QUEUE_AVAIL_LOW: usize = 0x090;
const REG_QUEUE_USED_LOW: usize = 0x0A0;
const REG_CAPACITY: usize = 0x100;

const STATUS_ACKNOWLEDGE: u32 = 1;
const STATUS_DRIVER: u32 = 2;
const STATUS_DRIVER_OK: u32 = 4;
const STATUS_FEATURES_OK: u32 = 8;

const VIRTQ_DESC_F_NEXT: u16 = 1;
const VIRTQ_DESC_F_WRITE: u16 = 2;

/// Without this feature the disk makes every write durable by itself.
const FEATURE_FLUSH: u32 = 1 << 9;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum Op {
    Read = 0,
    Write = 1,
    Flush = 4,
}

const QUEUE_LEN: usize = 8;

#[repr(C)]
struct Header {
    op: u32,
    reserved: u32,
    sector: u64,
}

/// Memory shared with the device. RAM is identity-mapped, so addresses are physical.
#[repr(C)]
struct Shared {
    queue: SplitVirtqueue<QUEUE_LEN>,
    header: Header,
    status: u8,
}

pub struct Disk {
    pub base: usize,
    pub sectors: u64,
    can_flush: bool,
    last_used: u16,
    /// A request timed out and may still complete: nothing after it can be trusted.
    failed: bool,
    shared: Box<Shared>,
    /// Data of the current request.
    pub buffer: Vec<u8>,
}

impl Disk {
    unsafe fn set(&self, reg: usize, value: u32) {
        write_volatile((self.base + reg) as *mut u32, value);
    }

    unsafe fn get(&self, reg: usize) -> u32 {
        read_volatile((self.base + reg) as *const u32)
    }

    /// Brings up the device.
    ///
    /// # Safety
    /// `base` must be a VirtIO block device in MMIO v2 mode, not yet in use.
    pub unsafe fn init(base: usize) -> Option<Self> {
        let mut disk = Self {
            base,
            sectors: 0,
            can_flush: false,
            last_used: 0,
            failed: false,
            shared: Box::new(Shared {
                queue: SplitVirtqueue::new(),
                header: Header {
                    op: 0,
                    reserved: 0,
                    sector: 0,
                },
                status: 0,
            }),
            buffer: vec![0; MAX_DISK_RUN * DISK_BLOCK],
        };
        disk.set(REG_STATUS, 0);
        let mut status = STATUS_ACKNOWLEDGE | STATUS_DRIVER;
        disk.set(REG_STATUS, status);

        disk.set(REG_DEVICE_FEATURES_SEL, 0);
        let features = disk.get(REG_DEVICE_FEATURES) & FEATURE_FLUSH;
        disk.can_flush = features != 0;
        disk.set(REG_DRIVER_FEATURES_SEL, 0);
        disk.set(REG_DRIVER_FEATURES, features);
        disk.set(REG_DEVICE_FEATURES_SEL, 1);
        let high = disk.get(REG_DEVICE_FEATURES) & 1; // VIRTIO_F_VERSION_1
        disk.set(REG_DRIVER_FEATURES_SEL, 1);
        disk.set(REG_DRIVER_FEATURES, high);

        status |= STATUS_FEATURES_OK;
        disk.set(REG_STATUS, status);
        if disk.get(REG_STATUS) & STATUS_FEATURES_OK == 0 {
            return None;
        }
        disk.set(REG_QUEUE_SEL, 0);
        if disk.get(REG_QUEUE_NUM_MAX) < QUEUE_LEN as u32 {
            return None;
        }
        disk.set(REG_QUEUE_NUM, QUEUE_LEN as u32);
        let q = &disk.shared.queue;
        for (reg, addr) in [
            (REG_QUEUE_DESC_LOW, q.desc_addr()),
            (REG_QUEUE_AVAIL_LOW, q.avail_addr()),
            (REG_QUEUE_USED_LOW, q.used_addr()),
        ] {
            disk.set(reg, addr as u32);
            disk.set(reg + 4, (addr >> 32) as u32);
        }
        disk.set(REG_QUEUE_READY, 1);
        disk.set(REG_STATUS, status | STATUS_DRIVER_OK);
        disk.sectors =
            disk.get(REG_CAPACITY) as u64 | (disk.get(REG_CAPACITY + 4) as u64) << 32;
        Some(disk)
    }

    /// Hands a request for `len` bytes of `buffer` to the device. The previous request
    /// must have finished.
    pub fn start(&mut self, op: Op, sector: u64, len: usize) {
        assert!(len <= self.buffer.len());
        if op == Op::Flush && !self.can_flush {
            // Already durable. A read of sector 0 keeps the request path uniform.
            return self.start(Op::Read, 0, SECTOR_SIZE);
        }
        let shared = &mut *self.shared;
        shared.header = Header {
            op: op as u32,
            reserved: 0,
            sector,
        };
        shared.status = 0xFF;
        let q = &mut shared.queue;
        let data_flags = if op == Op::Read { VIRTQ_DESC_F_WRITE } else { 0 };
        let mut parts = [
            (&shared.header as *const Header as u64, 16, 0),
            (self.buffer.as_mut_ptr() as u64, len as u32, data_flags),
            (&mut shared.status as *mut u8 as u64, 1, VIRTQ_DESC_F_WRITE),
        ];
        let mut count = 3;
        if op == Op::Flush {
            parts[1] = parts[2];
            count = 2;
        }
        for (i, (addr, len, flags)) in parts[..count].iter().enumerate() {
            let last = i == count - 1;
            q.desc[i].addr = *addr;
            q.desc[i].len = *len;
            q.desc[i].flags = flags | if last { 0 } else { VIRTQ_DESC_F_NEXT };
            q.desc[i].next = if last { 0 } else { i as u16 + 1 };
        }
        let idx = q.avail.idx;
        q.avail.ring[idx as usize % QUEUE_LEN] = 0;
        fence(Ordering::Release);
        unsafe { write_volatile(&mut q.avail.idx, idx.wrapping_add(1)) };
        fence(Ordering::SeqCst);
        unsafe { self.set(REG_QUEUE_NOTIFY, 0) };
    }

    /// `None` while the request is running, then once whether it succeeded.
    pub fn finished(&mut self) -> Option<bool> {
        if self.failed {
            return Some(false);
        }
        if unsafe { read_volatile(&self.shared.queue.used.idx) } == self.last_used {
            return None;
        }
        fence(Ordering::Acquire);
        self.last_used = self.last_used.wrapping_add(1);
        Some(unsafe { read_volatile(&self.shared.status) } == 0)
    }

    /// Runs one request and sleeps until it is done. Only for kernel tasks.
    fn run(&mut self, op: Op, sector: u64, len: usize) -> bool {
        if self.failed {
            return false;
        }
        self.start(op, sector, len);
        let used = &self.shared.queue.used.idx as *const u16;
        if !unsafe { crate::virtio::wait_used(self.base, used, self.last_used) } {
            self.failed = true;
        }
        self.finished() == Some(true)
    }

    pub fn read_sector(&mut self, sector: u64, out: &mut [u8; SECTOR_SIZE]) -> bool {
        let ok = self.run(Op::Read, sector, SECTOR_SIZE);
        out.copy_from_slice(&self.buffer[..SECTOR_SIZE]);
        ok
    }

    /// Writes one sector and makes it durable.
    pub fn write_sector(&mut self, sector: u64, data: &[u8; SECTOR_SIZE]) -> bool {
        self.buffer[..SECTOR_SIZE].copy_from_slice(data);
        self.run(Op::Write, sector, SECTOR_SIZE) && self.run(Op::Flush, 0, 0)
    }
}
