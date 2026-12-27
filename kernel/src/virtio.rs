//! VirtIO MMIO transport scanner for QEMU `virt`.
//!
//! Probes the 32 standard MMIO slots starting at `0x0A00_0000` (stride `0x200`)
//! to discover attached display (`virtio-gpu`), input/touch (`virtio-input`),
//! network (`virtio-net`), and storage (`virtio-blk`) hardware.

use core::ptr::{read_volatile, write_volatile};

use crate::virtqueue::SplitVirtqueue;

const VIRTIO_MMIO_BASE: usize = 0x0A00_0000;
const VIRTIO_MMIO_STRIDE: usize = 0x200;
const VIRTIO_MMIO_SLOTS: usize = 32;

const VIRTIO_MAGIC: u32 = 0x7472_6976; // "virt"

const REG_MAGIC: usize = 0x000;
const REG_VERSION: usize = 0x004;
const REG_DEVICE_ID: usize = 0x008;
const REG_VENDOR_ID: usize = 0x00C;
const REG_DEVICE_FEATURES: usize = 0x010;
const REG_DEVICE_FEATURES_SEL: usize = 0x014;
const REG_DRIVER_FEATURES: usize = 0x020;
const REG_DRIVER_FEATURES_SEL: usize = 0x024;
const REG_QUEUE_SEL: usize = 0x030;
const REG_QUEUE_NUM_MAX: usize = 0x034;
const REG_QUEUE_NUM: usize = 0x038;
const REG_QUEUE_READY: usize = 0x044;
const REG_STATUS: usize = 0x070;
const REG_QUEUE_DESC_LOW: usize = 0x080;
const REG_QUEUE_DESC_HIGH: usize = 0x084;
const REG_QUEUE_AVAIL_LOW: usize = 0x090;
const REG_QUEUE_AVAIL_HIGH: usize = 0x094;
const REG_QUEUE_USED_LOW: usize = 0x0A0;
const REG_QUEUE_USED_HIGH: usize = 0x0A4;
const REG_QUEUE_NOTIFY: usize = 0x050;
const REG_INTERRUPT_STATUS: usize = 0x060;
const REG_INTERRUPT_ACK: usize = 0x064;
pub const REG_CONFIG: usize = 0x100;
/// Slot 0's interrupt on QEMU `virt`; the other slots follow in order.
const FIRST_IRQ: u32 = 48;

const STATUS_ACKNOWLEDGE: u32 = 1;
const STATUS_DRIVER: u32 = 2;
const STATUS_DRIVER_OK: u32 = 4;
const STATUS_FEATURES_OK: u32 = 8;

pub const VIRTQ_DESC_F_WRITE: u16 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VirtioDeviceKind {
    Net,
    Blk,
    Rng,
    Console,
    Gpu,
    Input,
    Sound,
    Other(u32),
}

impl VirtioDeviceKind {
    pub const fn from_id(id: u32) -> Self {
        match id {
            1 => Self::Net,
            2 => Self::Blk,
            4 => Self::Rng,
            3 => Self::Console,
            16 => Self::Gpu,
            18 => Self::Input,
            25 => Self::Sound,
            other => Self::Other(other),
        }
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::Net => "Net",
            Self::Blk => "Blk",
            Self::Rng => "Rng",
            Self::Console => "Console",
            Self::Gpu => "Gpu",
            Self::Input => "Input",
            Self::Sound => "Sound",
            Self::Other(_) => "Other",
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct VirtioDevice {
    pub base: usize,
    pub version: u32,
    pub kind: VirtioDeviceKind,
    #[allow(dead_code)]
    pub vendor_id: u32,
}

/// Starts a device: agrees on `VIRTIO_F_VERSION_1` and those of `features` it has, then
/// sets up its queues.
///
/// # Safety
/// `base` must be a device found by [`scan`], and the queues must live forever.
pub unsafe fn start<const N: usize>(
    base: usize,
    features: u32,
    queues: &[*const SplitVirtqueue<N>],
) -> bool {
    let write = |reg: usize, value: u32| write_volatile((base + reg) as *mut u32, value);
    let read = |reg: usize| read_volatile((base + reg) as *const u32);
    write(REG_STATUS, 0);
    let mut status = STATUS_ACKNOWLEDGE | STATUS_DRIVER;
    write(REG_STATUS, status);
    for (half, wanted) in [(0, features), (1, 1)] {
        write(REG_DEVICE_FEATURES_SEL, half);
        let offered = read(REG_DEVICE_FEATURES);
        write(REG_DRIVER_FEATURES_SEL, half);
        write(REG_DRIVER_FEATURES, offered & wanted);
    }
    status |= STATUS_FEATURES_OK;
    write(REG_STATUS, status);
    if read(REG_STATUS) & STATUS_FEATURES_OK == 0 {
        return false;
    }
    for (index, queue) in queues.iter().enumerate() {
        write(REG_QUEUE_SEL, index as u32);
        if read(REG_QUEUE_NUM_MAX) < N as u32 {
            return false;
        }
        write(REG_QUEUE_NUM, N as u32);
        let queue = &**queue;
        for (low, high, addr) in [
            (REG_QUEUE_DESC_LOW, REG_QUEUE_DESC_HIGH, queue.desc_addr()),
            (REG_QUEUE_AVAIL_LOW, REG_QUEUE_AVAIL_HIGH, queue.avail_addr()),
            (REG_QUEUE_USED_LOW, REG_QUEUE_USED_HIGH, queue.used_addr()),
        ] {
            write(low, addr as u32);
            write(high, (addr >> 32) as u32);
        }
        write(REG_QUEUE_READY, 1);
    }
    write(REG_STATUS, status | STATUS_DRIVER_OK);
    true
}

/// Hands descriptor `id` to the device.
///
/// # Safety
/// `queue` must be queue `index` of the started device at `base`, and the descriptor must
/// describe memory that stays valid until the device has used it.
pub unsafe fn offer<const N: usize>(
    base: usize,
    index: u32,
    queue: *mut SplitVirtqueue<N>,
    id: usize,
) {
    use core::sync::atomic::{fence, Ordering};
    let avail = core::ptr::addr_of_mut!((*queue).avail);
    let at = read_volatile(core::ptr::addr_of!((*avail).idx));
    write_volatile(core::ptr::addr_of_mut!((*avail).ring[at as usize % N]), id as u16);
    fence(Ordering::Release);
    write_volatile(core::ptr::addr_of_mut!((*avail).idx), at.wrapping_add(1));
    fence(Ordering::SeqCst);
    write_volatile((base + REG_QUEUE_NOTIFY) as *mut u32, index);
}

/// The next descriptor the device has finished with, and how many bytes it wrote.
///
/// # Safety
/// `queue` must belong to a started device.
pub unsafe fn take_used<const N: usize>(
    queue: *const SplitVirtqueue<N>,
    last: &mut u16,
) -> Option<(usize, usize)> {
    let used = core::ptr::addr_of!((*queue).used);
    if read_volatile(core::ptr::addr_of!((*used).idx)) == *last {
        return None;
    }
    core::sync::atomic::fence(core::sync::atomic::Ordering::Acquire);
    let elem = read_volatile(core::ptr::addr_of!((*used).ring[*last as usize % N]));
    *last = last.wrapping_add(1);
    Some((elem.id as usize % N, elem.len as usize))
}

/// Scans all 32 VirtIO MMIO slots and invokes `on_device` for every attached device.
///
/// # Safety
/// Must be called from EL1 with `0x0A00_0000..0x0A00_4000` mapped as Device-nGnRnE.
pub unsafe fn scan<F>(mut on_device: F) -> usize
where
    F: FnMut(VirtioDevice),
{
    let mut found = 0usize;
    for slot in 0..VIRTIO_MMIO_SLOTS {
        let base = VIRTIO_MMIO_BASE + slot * VIRTIO_MMIO_STRIDE;
        let magic = read_volatile((base + REG_MAGIC) as *const u32);
        if magic != VIRTIO_MAGIC {
            continue;
        }
        let device_id = read_volatile((base + REG_DEVICE_ID) as *const u32);
        if device_id == 0 {
            continue; // Empty transport slot
        }
        let version = read_volatile((base + REG_VERSION) as *const u32);
        let vendor_id = read_volatile((base + REG_VENDOR_ID) as *const u32);
        on_device(VirtioDevice {
            base,
            version,
            kind: VirtioDeviceKind::from_id(device_id),
            vendor_id,
        });
        found += 1;
    }
    found
}

fn slot_of(base: usize) -> usize {
    (base - VIRTIO_MMIO_BASE) / VIRTIO_MMIO_STRIDE
}

/// The bit that stands for this device in [`crate::proc::wait_devices`].
pub fn irq_bit(base: usize) -> u64 {
    1 << slot_of(base)
}

/// Lets the device at `base` interrupt this CPU.
///
/// # Safety
/// `base` must be a device found by [`scan`].
pub unsafe fn enable_irq(base: usize) {
    crate::gic::enable_device_irq(FIRST_IRQ + slot_of(base) as u32, true);
}

/// Quiets the device behind `irq` and returns its bit, or `None` for other interrupts.
pub fn acknowledge_irq(irq: u32) -> Option<u64> {
    let slot = irq.checked_sub(FIRST_IRQ)? as usize;
    if slot >= VIRTIO_MMIO_SLOTS {
        return None;
    }
    let base = VIRTIO_MMIO_BASE + slot * VIRTIO_MMIO_STRIDE;
    unsafe {
        let status = read_volatile((base + REG_INTERRUPT_STATUS) as *const u32);
        write_volatile((base + REG_INTERRUPT_ACK) as *mut u32, status);
    }
    Some(1 << slot)
}

/// Sleeps until the device has used another buffer. `false` after two seconds.
///
/// # Safety
/// `used_idx` must point into the live virtqueue of the device at `base`.
pub unsafe fn wait_used(base: usize, used_idx: *const u16, last: u16) -> bool {
    let deadline = crate::timer::now_ns() + 2_000_000_000;
    loop {
        if read_volatile(used_idx) != last {
            core::sync::atomic::fence(core::sync::atomic::Ordering::Acquire);
            return true;
        }
        let now = crate::timer::now_ns();
        if now >= deadline {
            return false;
        }
        crate::proc::wait_devices(irq_bit(base), deadline - now);
    }
}
