//! Modern VirtIO-Input v2 driver supporting **both mouse/tablet and keyboard**!
//!
//! Tracks up to 2 independent VirtIO-Input MMIO devices (`eventq` queue 0) and
//! includes a Linux evdev keycode → ASCII decoder so **Notes**, **Terminal**,
//! **Browser**, and **Vayra AI** accept real keyboard typing inside QEMU!

use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{fence, Ordering};

use crate::virtqueue::SplitVirtqueue;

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
const VIRTQ_DESC_F_WRITE: u16 = 2;

pub const EV_KEY: u16 = 0x01;
pub const EV_REL: u16 = 0x02;
pub const EV_ABS: u16 = 0x03;

pub const REL_X: u16 = 0x00;
pub const REL_Y: u16 = 0x01;
pub const ABS_X: u16 = 0x00;
pub const ABS_Y: u16 = 0x01;
pub const BTN_LEFT: u16 = 0x110;

pub const KEY_BACKSPACE: u16 = 14;
pub const KEY_ENTER: u16 = 28;
pub const KEY_LSHIFT: u16 = 42;
pub const KEY_RSHIFT: u16 = 54;
pub const KEY_ESC: u16 = 1;
pub const KEY_LCTRL: u16 = 29;
pub const KEY_RCTRL: u16 = 97;
pub const KEY_PAGE_UP: u16 = 104;
pub const KEY_PAGE_DOWN: u16 = 109;

#[derive(Debug, Clone, Copy)]
#[repr(C)]
pub struct VirtioInputEvent {
    pub event_type: u16,
    pub code: u16,
    pub value: u32,
}

const MAX_INPUT_DEVS: usize = 2;
const INPUT_QSIZE: usize = 16;

static mut INPUT_QS: [SplitVirtqueue<INPUT_QSIZE>; MAX_INPUT_DEVS] =
    [SplitVirtqueue::new(), SplitVirtqueue::new()];
static mut INPUT_EVENTS: [[VirtioInputEvent; INPUT_QSIZE]; MAX_INPUT_DEVS] = [[VirtioInputEvent {
    event_type: 0,
    code: 0,
    value: 0,
}; INPUT_QSIZE]; MAX_INPUT_DEVS];
static mut INPUT_LAST_USED: [u16; MAX_INPUT_DEVS] = [0; MAX_INPUT_DEVS];
static mut INPUT_BASES: [usize; MAX_INPUT_DEVS] = [0; MAX_INPUT_DEVS];
static mut INPUT_COUNT: usize = 0;

/// Initializes a modern VirtIO-Input v2 device and returns its slot index (`0` or `1`).
///
/// # Safety
/// `base` must point to a valid VirtIO-Input MMIO v2 device mapped as Device-nGnRnE.
pub unsafe fn init_input_v2(base: usize) -> Option<usize> {
    if INPUT_COUNT >= MAX_INPUT_DEVS {
        return None;
    }
    let slot = INPUT_COUNT;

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
        return None;
    }

    write_volatile((base + REG_QUEUE_SEL) as *mut u32, 0);
    if read_volatile((base + REG_QUEUE_NUM_MAX) as *const u32) < INPUT_QSIZE as u32 {
        return None;
    }
    let q = &mut INPUT_QS[slot];
    write_volatile((base + REG_QUEUE_NUM) as *mut u32, INPUT_QSIZE as u32);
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

    let evs = &mut INPUT_EVENTS[slot];
    for i in 0..INPUT_QSIZE {
        q.desc[i].addr = (&mut evs[i] as *mut VirtioInputEvent) as u64;
        q.desc[i].len = core::mem::size_of::<VirtioInputEvent>() as u32;
        q.desc[i].flags = VIRTQ_DESC_F_WRITE;
        q.desc[i].next = 0;
        q.avail.ring[i] = i as u16;
    }
    fence(Ordering::Release);
    q.avail.idx = INPUT_QSIZE as u16;
    fence(Ordering::SeqCst);
    write_volatile((base + REG_QUEUE_NOTIFY) as *mut u32, 0);

    INPUT_BASES[slot] = base;
    INPUT_COUNT += 1;
    Some(slot)
}

/// Polls all registered VirtIO-Input devices and returns the next event if any.
///
/// # Safety
/// Must be called only after at least one `init_input_v2` call succeeds.
pub unsafe fn poll_any_event() -> Option<VirtioInputEvent> {
    let count = INPUT_COUNT;
    for slot in 0..count {
        let base = INPUT_BASES[slot];
        let q = &mut INPUT_QS[slot];
        fence(Ordering::Acquire);
        let used_idx = read_volatile(&q.used.idx as *const u16);
        if used_idx != INPUT_LAST_USED[slot] {
            let elem = q.used.ring[(INPUT_LAST_USED[slot] as usize) % INPUT_QSIZE];
            INPUT_LAST_USED[slot] = INPUT_LAST_USED[slot].wrapping_add(1);
            let desc_id = (elem.id as usize) % INPUT_QSIZE;
            let ev = read_volatile(&INPUT_EVENTS[slot][desc_id] as *const VirtioInputEvent);

            let avail_idx = q.avail.idx;
            q.avail.ring[(avail_idx as usize) % INPUT_QSIZE] = desc_id as u16;
            fence(Ordering::Release);
            q.avail.idx = avail_idx.wrapping_add(1);
            fence(Ordering::SeqCst);
            write_volatile((base + REG_QUEUE_NOTIFY) as *mut u32, 0);
            return Some(ev);
        }
    }
    None
}

/// Converts a Linux evdev keycode (with Shift state) into printable ASCII.
pub fn keycode_to_ascii(code: u16, shift: bool) -> Option<u8> {
    let ch = match code {
        2 => if shift { b'!' } else { b'1' },
        3 => if shift { b'@' } else { b'2' },
        4 => if shift { b'#' } else { b'3' },
        5 => if shift { b'$' } else { b'4' },
        6 => if shift { b'%' } else { b'5' },
        7 => if shift { b'^' } else { b'6' },
        8 => if shift { b'&' } else { b'7' },
        9 => if shift { b'*' } else { b'8' },
        10 => if shift { b'(' } else { b'9' },
        11 => if shift { b')' } else { b'0' },
        12 => if shift { b'_' } else { b'-' },
        13 => if shift { b'+' } else { b'=' },
        16 => if shift { b'Q' } else { b'q' },
        17 => if shift { b'W' } else { b'w' },
        18 => if shift { b'E' } else { b'e' },
        19 => if shift { b'R' } else { b'r' },
        20 => if shift { b'T' } else { b't' },
        21 => if shift { b'Y' } else { b'y' },
        22 => if shift { b'U' } else { b'u' },
        23 => if shift { b'I' } else { b'i' },
        24 => if shift { b'O' } else { b'o' },
        25 => if shift { b'P' } else { b'p' },
        30 => if shift { b'A' } else { b'a' },
        31 => if shift { b'S' } else { b's' },
        32 => if shift { b'D' } else { b'd' },
        33 => if shift { b'F' } else { b'f' },
        34 => if shift { b'G' } else { b'g' },
        35 => if shift { b'H' } else { b'h' },
        36 => if shift { b'J' } else { b'j' },
        37 => if shift { b'K' } else { b'k' },
        38 => if shift { b'L' } else { b'l' },
        39 => if shift { b':' } else { b';' },
        40 => if shift { b'"' } else { b'\'' },
        44 => if shift { b'Z' } else { b'z' },
        45 => if shift { b'X' } else { b'x' },
        46 => if shift { b'C' } else { b'c' },
        47 => if shift { b'V' } else { b'v' },
        48 => if shift { b'B' } else { b'b' },
        49 => if shift { b'N' } else { b'n' },
        50 => if shift { b'M' } else { b'm' },
        51 => if shift { b'<' } else { b',' },
        52 => if shift { b'>' } else { b'.' },
        53 => if shift { b'?' } else { b'/' },
        57 => b' ',
        _ => return None,
    };
    Some(ch)
}
