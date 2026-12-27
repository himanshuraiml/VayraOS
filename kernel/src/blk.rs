//! Modern VirtIO-Blk v2 MMIO block device driver (`no_std`, 512-byte sectors).
//!
//! Executes the standard 3-descriptor request chain (header -> data -> status)
//! over a split virtqueue so VayraOS persists Notes, Theme, and Power Profile
//! across real reboots in QEMU.

use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{fence, Ordering};

use crate::virtqueue::SplitVirtqueue;

pub const SECTOR_SIZE: usize = 512;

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
const REG_QUEUE_DESC_HIGH: usize = 0x084;
const REG_QUEUE_AVAIL_LOW: usize = 0x090;
const REG_QUEUE_AVAIL_HIGH: usize = 0x094;
const REG_QUEUE_USED_LOW: usize = 0x0A0;
const REG_QUEUE_USED_HIGH: usize = 0x0A4;

const STATUS_ACKNOWLEDGE: u32 = 1;
const STATUS_DRIVER: u32 = 2;
const STATUS_DRIVER_OK: u32 = 4;
const STATUS_FEATURES_OK: u32 = 8;

const VIRTQ_DESC_F_NEXT: u16 = 1;
const VIRTQ_DESC_F_WRITE: u16 = 2;

const VIRTIO_BLK_T_IN: u32 = 0; // Read from disk
const VIRTIO_BLK_T_OUT: u32 = 1; // Write to disk

#[repr(C)]
#[derive(Clone, Copy)]
struct BlkReqHeader {
    req_type: u32,
    reserved: u32,
    sector: u64,
}

const BLK_QSIZE: usize = 8;
static mut BLK_Q: SplitVirtqueue<BLK_QSIZE> = SplitVirtqueue::new();
static mut BLK_HDR: BlkReqHeader = BlkReqHeader {
    req_type: 0,
    reserved: 0,
    sector: 0,
};
static mut BLK_DATA: [u8; SECTOR_SIZE] = [0; SECTOR_SIZE];
static mut BLK_STATUS: u8 = 0xFF;
static mut BLK_LAST_USED: u16 = 0;

/// Initializes a modern VirtIO-Blk MMIO v2 device.
///
/// # Safety
/// `base` must point to a valid VirtIO-Blk MMIO v2 device mapped as Device-nGnRnE.
pub unsafe fn init_blk_v2(base: usize) -> bool {
    write_volatile((base + REG_STATUS) as *mut u32, 0);
    let mut status = STATUS_ACKNOWLEDGE | STATUS_DRIVER;
    write_volatile((base + REG_STATUS) as *mut u32, status);

    write_volatile((base + REG_DEVICE_FEATURES_SEL) as *mut u32, 0);
    let _ = read_volatile((base + REG_DEVICE_FEATURES) as *const u32);
    write_volatile((base + REG_DRIVER_FEATURES_SEL) as *mut u32, 0);
    write_volatile((base + REG_DRIVER_FEATURES) as *mut u32, 0);

    write_volatile((base + REG_DEVICE_FEATURES_SEL) as *mut u32, 1);
    let feat_hi = read_volatile((base + REG_DEVICE_FEATURES) as *const u32);
    write_volatile((base + REG_DRIVER_FEATURES_SEL) as *mut u32, 1);
    write_volatile((base + REG_DRIVER_FEATURES) as *mut u32, feat_hi & 1);

    status |= STATUS_FEATURES_OK;
    write_volatile((base + REG_STATUS) as *mut u32, status);
    if (read_volatile((base + REG_STATUS) as *const u32) & STATUS_FEATURES_OK) == 0 {
        return false;
    }

    write_volatile((base + REG_QUEUE_SEL) as *mut u32, 0);
    if read_volatile((base + REG_QUEUE_NUM_MAX) as *const u32) < BLK_QSIZE as u32 {
        return false;
    }
    let q = &*core::ptr::addr_of!(BLK_Q);
    write_volatile((base + REG_QUEUE_NUM) as *mut u32, BLK_QSIZE as u32);
    let desc = q.desc_addr();
    let avail = q.avail_addr();
    let used = q.used_addr();
    write_volatile((base + REG_QUEUE_DESC_LOW) as *mut u32, desc as u32);
    write_volatile((base + REG_QUEUE_DESC_HIGH) as *mut u32, (desc >> 32) as u32);
    write_volatile((base + REG_QUEUE_AVAIL_LOW) as *mut u32, avail as u32);
    write_volatile((base + REG_QUEUE_AVAIL_HIGH) as *mut u32, (avail >> 32) as u32);
    write_volatile((base + REG_QUEUE_USED_LOW) as *mut u32, used as u32);
    write_volatile((base + REG_QUEUE_USED_HIGH) as *mut u32, (used >> 32) as u32);
    write_volatile((base + REG_QUEUE_READY) as *mut u32, 1);

    status |= STATUS_DRIVER_OK;
    write_volatile((base + REG_STATUS) as *mut u32, status);
    true
}

unsafe fn submit_request(base: usize, req_type: u32, sector: u64) -> bool {
    let q = &mut *core::ptr::addr_of_mut!(BLK_Q);
    let hdr = &mut *core::ptr::addr_of_mut!(BLK_HDR);
    let data = &mut *core::ptr::addr_of_mut!(BLK_DATA);
    let st = &mut *core::ptr::addr_of_mut!(BLK_STATUS);

    hdr.req_type = req_type;
    hdr.reserved = 0;
    hdr.sector = sector;
    *st = 0xFF;

    q.desc[0].addr = hdr as *mut BlkReqHeader as u64;
    q.desc[0].len = core::mem::size_of::<BlkReqHeader>() as u32;
    q.desc[0].flags = VIRTQ_DESC_F_NEXT;
    q.desc[0].next = 1;

    q.desc[1].addr = data.as_mut_ptr() as u64;
    q.desc[1].len = SECTOR_SIZE as u32;
    q.desc[1].flags = VIRTQ_DESC_F_NEXT
        | if req_type == VIRTIO_BLK_T_IN {
            VIRTQ_DESC_F_WRITE
        } else {
            0
        };
    q.desc[1].next = 2;

    q.desc[2].addr = st as *mut u8 as u64;
    q.desc[2].len = 1;
    q.desc[2].flags = VIRTQ_DESC_F_WRITE;
    q.desc[2].next = 0;

    let avail_idx = q.avail.idx;
    q.avail.ring[(avail_idx as usize) % BLK_QSIZE] = 0;
    fence(Ordering::Release);
    q.avail.idx = avail_idx.wrapping_add(1);
    write_volatile((base + REG_QUEUE_NOTIFY) as *mut u32, 0);

    for _ in 0..5_000_000 {
        fence(Ordering::Acquire);
        if read_volatile(&q.used.idx as *const u16) != BLK_LAST_USED {
            BLK_LAST_USED = BLK_LAST_USED.wrapping_add(1);
            return read_volatile(st as *const u8) == 0;
        }
        core::hint::spin_loop();
    }
    false
}

/// Reads one 512-byte sector from `sector` into `out`.
///
/// # Safety
/// Must be called only after `init_blk_v2(base)` succeeds.
pub unsafe fn read_sector(base: usize, sector: u64, out: &mut [u8; SECTOR_SIZE]) -> bool {
    if !submit_request(base, VIRTIO_BLK_T_IN, sector) {
        return false;
    }
    let data = &*core::ptr::addr_of!(BLK_DATA);
    out.copy_from_slice(data);
    true
}

/// Writes one 512-byte sector from `src` to `sector`.
///
/// # Safety
/// Must be called only after `init_blk_v2(base)` succeeds.
pub unsafe fn write_sector(base: usize, sector: u64, src: &[u8; SECTOR_SIZE]) -> bool {
    let data = &mut *core::ptr::addr_of_mut!(BLK_DATA);
    data.copy_from_slice(src);
    submit_request(base, VIRTIO_BLK_T_OUT, sector)
}
