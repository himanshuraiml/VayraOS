//! VirtIO GPU driver (MMIO v2, 2D): one framebuffer in RAM, copied to the display on
//! request. What it shows is decided by the window server, a normal program.

use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{fence, Ordering};

use super::virtqueue::SplitVirtqueue;
use crate::kalloc::FRAMES;
use new_os_hal::frames::PAGE_SIZE;

/// Used when the display does not say what it prefers.
const DEFAULT_SIZE: (u32, u32) = (1280, 720);
/// Windows must fit into one shared memory object.
const MAX_BYTES: usize = new_os_abi::syscall::MAX_SHARED as usize;

pub struct Display {
    base: usize,
    pub width: u32,
    pub height: u32,
    /// Physical address of the pixels.
    pub pixels: usize,
}

impl Display {
    pub fn bytes(&self) -> usize {
        self.width as usize * self.height as usize * 4
    }
}

const RESOURCE_ID: u32 = 1;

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

const CMD_GET_DISPLAY_INFO: u32 = 0x0100;
const CMD_RESOURCE_CREATE_2D: u32 = 0x0101;
const CMD_SET_SCANOUT: u32 = 0x0103;
const CMD_RESOURCE_FLUSH: u32 = 0x0104;
const CMD_TRANSFER_TO_HOST_2D: u32 = 0x0105;
const CMD_RESOURCE_ATTACH_BACKING: u32 = 0x0106;
const RESP_OK_NODATA: u32 = 0x1100;
const RESP_OK_DISPLAY_INFO: u32 = 0x1101;
const FORMAT_B8G8R8X8_UNORM: u32 = 2;

#[repr(C)]
#[derive(Clone, Copy)]
struct CtrlHeader {
    cmd_type: u32,
    flags: u32,
    fence_id: u64,
    ctx_id: u32,
    padding: u32,
}

impl CtrlHeader {
    const fn new(cmd_type: u32) -> Self {
        Self {
            cmd_type,
            flags: 0,
            fence_id: 0,
            ctx_id: 0,
            padding: 0,
        }
    }
}

#[repr(C)]
struct Rect {
    x: u32,
    y: u32,
    width: u32,
    height: u32,
}

#[repr(C)]
struct ResourceCreate2d {
    hdr: CtrlHeader,
    resource_id: u32,
    format: u32,
    width: u32,
    height: u32,
}

#[repr(C)]
struct MemEntry {
    addr: u64,
    length: u32,
    padding: u32,
}

#[repr(C)]
struct ResourceAttachBacking {
    hdr: CtrlHeader,
    resource_id: u32,
    nr_entries: u32,
    entry: MemEntry,
}

#[repr(C)]
struct SetScanout {
    hdr: CtrlHeader,
    r: Rect,
    scanout_id: u32,
    resource_id: u32,
}

#[repr(C)]
struct TransferToHost2d {
    hdr: CtrlHeader,
    r: Rect,
    offset: u64,
    resource_id: u32,
    padding: u32,
}

#[repr(C)]
struct ResourceFlush {
    hdr: CtrlHeader,
    r: Rect,
    resource_id: u32,
    padding: u32,
}

const GPU_QSIZE: usize = 8;
static mut GPU_CTRL_Q: SplitVirtqueue<GPU_QSIZE> = SplitVirtqueue::new();
/// Large enough for every answer; the first display follows the header.
#[repr(C)]
struct Response {
    hdr: CtrlHeader,
    first: Rect,
    rest: [u32; 100],
}
static mut GPU_RESP: Response = Response {
    hdr: CtrlHeader::new(0),
    first: Rect {
        x: 0,
        y: 0,
        width: 0,
        height: 0,
    },
    rest: [0; 100],
};
static mut GPU_LAST_USED: u16 = 0;

/// Copies one part of the framebuffer to the display.
pub fn flush(display: &Display, (x, y, w, h): (u32, u32, u32, u32)) -> bool {
    let base = display.base;
    let x = x.min(display.width);
    let y = y.min(display.height);
    let w = w.min(display.width - x);
    let h = h.min(display.height - y);
    if w == 0 || h == 0 {
        return true;
    }
    // VirtIO-GPU requires `offset` to be the backing byte offset of `(x, y)`!
    let offset = ((y as u64) * (display.width as u64) + (x as u64)) * 4;
    let xfer = TransferToHost2d {
        hdr: CtrlHeader::new(CMD_TRANSFER_TO_HOST_2D),
        r: Rect {
            x,
            y,
            width: w,
            height: h,
        },
        offset,
        resource_id: RESOURCE_ID,
        padding: 0,
    };
    if !unsafe { send_cmd(base, &xfer) } {
        return false;
    }
    let flush = ResourceFlush {
        hdr: CtrlHeader::new(CMD_RESOURCE_FLUSH),
        r: Rect {
            x,
            y,
            width: w,
            height: h,
        },
        resource_id: RESOURCE_ID,
        padding: 0,
    };
    unsafe { send_cmd(base, &flush) }
}

unsafe fn send_cmd<T>(base: usize, req: &T) -> bool {
    ask(base, req) == Some(RESP_OK_NODATA)
}

/// Sends a command and sleeps until its answer is in `GPU_RESP`. Returns the answer type.
unsafe fn ask<T>(base: usize, req: &T) -> Option<u32> {
    let q = &mut *core::ptr::addr_of_mut!(GPU_CTRL_Q);
    let resp = &mut *core::ptr::addr_of_mut!(GPU_RESP);
    resp.hdr.cmd_type = 0;

    q.desc[0].addr = req as *const T as u64;
    q.desc[0].len = core::mem::size_of::<T>() as u32;
    q.desc[0].flags = VIRTQ_DESC_F_NEXT;
    q.desc[0].next = 1;

    q.desc[1].addr = resp as *mut Response as u64;
    q.desc[1].len = core::mem::size_of::<Response>() as u32;
    q.desc[1].flags = VIRTQ_DESC_F_WRITE;
    q.desc[1].next = 0;

    let avail_idx = q.avail.idx;
    q.avail.ring[(avail_idx as usize) % GPU_QSIZE] = 0;
    fence(Ordering::Release);
    q.avail.idx = avail_idx.wrapping_add(1);
    fence(Ordering::SeqCst);
    write_volatile((base + REG_QUEUE_NOTIFY) as *mut u32, 0);

    if !super::virtio::wait_used(base, &q.used.idx, GPU_LAST_USED) {
        return None;
    }
    GPU_LAST_USED = GPU_LAST_USED.wrapping_add(1);
    Some(read_volatile(&resp.hdr.cmd_type))
}

/// Brings up the display with a new, black framebuffer.
///
/// # Safety
/// `base` must point to a valid VirtIO-GPU MMIO v2 device mapped as Device-nGnRnE.
pub unsafe fn init(base: usize) -> Option<Display> {
    write_volatile((base + REG_STATUS) as *mut u32, 0);
    let mut status = STATUS_ACKNOWLEDGE | STATUS_DRIVER;
    write_volatile((base + REG_STATUS) as *mut u32, status);

    // Negotiate VIRTIO_F_VERSION_1 (bit 32).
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
        return None;
    }

    // Configure controlq (queue 0).
    write_volatile((base + REG_QUEUE_SEL) as *mut u32, 0);
    if read_volatile((base + REG_QUEUE_NUM_MAX) as *const u32) < GPU_QSIZE as u32 {
        return None;
    }
    let q = &*core::ptr::addr_of!(GPU_CTRL_Q);
    write_volatile((base + REG_QUEUE_NUM) as *mut u32, GPU_QSIZE as u32);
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

    let known = ask(base, &CtrlHeader::new(CMD_GET_DISPLAY_INFO)) == Some(RESP_OK_DISPLAY_INFO);
    let wanted = &(*core::ptr::addr_of!(GPU_RESP)).first;
    let fits = (1..=4096).contains(&wanted.width)
        && (1..=4096).contains(&wanted.height)
        && wanted.width as usize * wanted.height as usize * 4 <= MAX_BYTES;
    let (width, height) = match known && fits {
        true => (wanted.width, wanted.height),
        false => DEFAULT_SIZE,
    };
    let mut display = Display {
        base,
        width,
        height,
        pixels: 0,
    };
    let pages = display.bytes().div_ceil(PAGE_SIZE);
    display.pixels = FRAMES.lock().alloc_contiguous(pages)?;
    core::ptr::write_bytes(display.pixels as *mut u8, 0, pages * PAGE_SIZE);

    let create = ResourceCreate2d {
        hdr: CtrlHeader::new(CMD_RESOURCE_CREATE_2D),
        resource_id: RESOURCE_ID,
        format: FORMAT_B8G8R8X8_UNORM,
        width: width,
        height: height,
    };
    if !send_cmd(base, &create) {
        return None;
    }

    let attach = ResourceAttachBacking {
        hdr: CtrlHeader::new(CMD_RESOURCE_ATTACH_BACKING),
        resource_id: RESOURCE_ID,
        nr_entries: 1,
        entry: MemEntry {
            addr: display.pixels as u64,
            length: display.bytes() as u32,
            padding: 0,
        },
    };
    if !send_cmd(base, &attach) {
        return None;
    }

    let scanout = SetScanout {
        hdr: CtrlHeader::new(CMD_SET_SCANOUT),
        r: Rect {
            x: 0,
            y: 0,
            width: width,
            height: height,
        },
        scanout_id: 0,
        resource_id: RESOURCE_ID,
    };
    send_cmd(base, &scanout).then_some(display)
}

/// After a panic. The device would need answers for this; there is always a serial port.
pub fn report(_: core::fmt::Arguments) {}
