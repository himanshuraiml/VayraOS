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
const REG_CONFIG: usize = 0x100;
/// Slot 0's interrupt on QEMU `virt`; the other slots follow in order.
const FIRST_IRQ: u32 = 48;

const STATUS_ACKNOWLEDGE: u32 = 1;
const STATUS_DRIVER: u32 = 2;
const STATUS_DRIVER_OK: u32 = 4;
const STATUS_FEATURES_OK: u32 = 8;

const VIRTQ_DESC_F_WRITE: u16 = 2;
const VIRTIO_NET_HDR_LEN: usize = 12;
pub const NET_BUF_SIZE: usize = 256;

const NET_QUEUE_SIZE: usize = 16;
static mut NET_RX_QUEUE: SplitVirtqueue<NET_QUEUE_SIZE> = SplitVirtqueue::new();
static mut NET_TX_QUEUE: SplitVirtqueue<NET_QUEUE_SIZE> = SplitVirtqueue::new();
static mut NET_RX_BUF: [u8; NET_BUF_SIZE] = [0; NET_BUF_SIZE];
static mut NET_TX_BUF: [u8; NET_BUF_SIZE] = [0; NET_BUF_SIZE];
static mut NET_LAST_USED_RX: u16 = 0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VirtioDeviceKind {
    Net,
    Blk,
    Console,
    Gpu,
    Input,
    Other(u32),
}

impl VirtioDeviceKind {
    pub const fn from_id(id: u32) -> Self {
        match id {
            1 => Self::Net,
            2 => Self::Blk,
            3 => Self::Console,
            16 => Self::Gpu,
            18 => Self::Input,
            other => Self::Other(other),
        }
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::Net => "Net",
            Self::Blk => "Blk",
            Self::Console => "Console",
            Self::Gpu => "Gpu",
            Self::Input => "Input",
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

/// Result of bringing up a modern VirtIO MMIO v2 network interface.
pub struct NetInitInfo {
    pub mac: [u8; 6],
    pub queue_size: u32,
}

unsafe fn setup_queue_v2(base: usize, queue_idx: u32, queue: &SplitVirtqueue<NET_QUEUE_SIZE>) -> bool {
    write_volatile((base + REG_QUEUE_SEL) as *mut u32, queue_idx);
    let max_num = read_volatile((base + REG_QUEUE_NUM_MAX) as *const u32);
    if max_num == 0 || max_num < NET_QUEUE_SIZE as u32 {
        return false;
    }
    write_volatile((base + REG_QUEUE_NUM) as *mut u32, NET_QUEUE_SIZE as u32);
    let desc = queue.desc_addr();
    let avail = queue.avail_addr();
    let used = queue.used_addr();
    write_volatile((base + REG_QUEUE_DESC_LOW) as *mut u32, desc as u32);
    write_volatile((base + REG_QUEUE_DESC_HIGH) as *mut u32, (desc >> 32) as u32);
    write_volatile((base + REG_QUEUE_AVAIL_LOW) as *mut u32, avail as u32);
    write_volatile((base + REG_QUEUE_AVAIL_HIGH) as *mut u32, (avail >> 32) as u32);
    write_volatile((base + REG_QUEUE_USED_LOW) as *mut u32, used as u32);
    write_volatile((base + REG_QUEUE_USED_HIGH) as *mut u32, (used >> 32) as u32);
    write_volatile((base + REG_QUEUE_READY) as *mut u32, 1);
    true
}

/// Initializes a modern VirtIO MMIO v2 network device (queues 0=RX, 1=TX) and reads its MAC.
///
/// # Safety
/// `base` must point to a valid VirtIO MMIO v2 Net device mapped as Device-nGnRnE.
pub unsafe fn init_net_v2(base: usize) -> Option<NetInitInfo> {
    // 1. Reset device.
    write_volatile((base + REG_STATUS) as *mut u32, 0);
    // 2. Acknowledge & claim driver.
    let mut status = STATUS_ACKNOWLEDGE | STATUS_DRIVER;
    write_volatile((base + REG_STATUS) as *mut u32, status);

    // 3. Negotiate minimal features: VIRTIO_NET_F_MAC (bit 5) + VIRTIO_F_VERSION_1 (bit 32).
    write_volatile((base + REG_DEVICE_FEATURES_SEL) as *mut u32, 0);
    let dev_feat_lo = read_volatile((base + REG_DEVICE_FEATURES) as *const u32);
    write_volatile((base + REG_DRIVER_FEATURES_SEL) as *mut u32, 0);
    write_volatile((base + REG_DRIVER_FEATURES) as *mut u32, dev_feat_lo & (1 << 5));

    write_volatile((base + REG_DEVICE_FEATURES_SEL) as *mut u32, 1);
    let dev_feat_hi = read_volatile((base + REG_DEVICE_FEATURES) as *const u32);
    write_volatile((base + REG_DRIVER_FEATURES_SEL) as *mut u32, 1);
    write_volatile((base + REG_DRIVER_FEATURES) as *mut u32, dev_feat_hi & 1);

    status |= STATUS_FEATURES_OK;
    write_volatile((base + REG_STATUS) as *mut u32, status);
    if (read_volatile((base + REG_STATUS) as *const u32) & STATUS_FEATURES_OK) == 0 {
        return None;
    }

    // 4. Configure RX (queue 0) and TX (queue 1) split virtqueues.
    let rx_q = &*core::ptr::addr_of!(NET_RX_QUEUE);
    let tx_q = &*core::ptr::addr_of!(NET_TX_QUEUE);
    if !setup_queue_v2(base, 0, rx_q) || !setup_queue_v2(base, 1, tx_q) {
        return None;
    }

    // 5. Mark device live (`DRIVER_OK`).
    status |= STATUS_DRIVER_OK;
    write_volatile((base + REG_STATUS) as *mut u32, status);

    // 6. Read 6-byte MAC address from device config space (`0x100..0x106`).
    let mut mac = [0u8; 6];
    for (i, byte) in mac.iter_mut().enumerate() {
        *byte = read_volatile((base + REG_CONFIG + i) as *const u8);
    }

    // 7. Pre-post one RX buffer on queue 0 so incoming frames are captured immediately.
    net_post_rx(base);

    Some(NetInitInfo {
        mac,
        queue_size: NET_QUEUE_SIZE as u32,
    })
}

/// Posts `NET_RX_BUF` to VirtIO-Net RX queue 0 so the host can deliver an Ethernet frame.
///
/// # Safety
/// Must be called only after `init_net_v2(base)` succeeds.
pub unsafe fn net_post_rx(base: usize) {
    let rx_q = &mut *core::ptr::addr_of_mut!(NET_RX_QUEUE);
    let buf_ptr = core::ptr::addr_of_mut!(NET_RX_BUF) as u64;
    rx_q.desc[0].addr = buf_ptr;
    rx_q.desc[0].len = NET_BUF_SIZE as u32;
    rx_q.desc[0].flags = VIRTQ_DESC_F_WRITE;
    rx_q.desc[0].next = 0;

    let avail_idx = rx_q.avail.idx;
    rx_q.avail.ring[(avail_idx as usize) % NET_QUEUE_SIZE] = 0;
    core::sync::atomic::fence(core::sync::atomic::Ordering::Release);
    rx_q.avail.idx = avail_idx.wrapping_add(1);
    core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
    write_volatile((base + REG_QUEUE_NOTIFY) as *mut u32, 0);
}

/// Sends a raw Ethernet frame over VirtIO-Net TX queue 1 (prepending 12-byte virtio_net_hdr).
///
/// # Safety
/// Must be called only after `init_net_v2(base)` succeeds.
pub unsafe fn net_send_frame(base: usize, frame: &[u8]) -> bool {
    let total_len = VIRTIO_NET_HDR_LEN + frame.len();
    if total_len > NET_BUF_SIZE {
        return false;
    }
    let tx_buf = &mut *core::ptr::addr_of_mut!(NET_TX_BUF);
    // Zero 12-byte virtio_net_hdr_v1.
    for b in tx_buf[..VIRTIO_NET_HDR_LEN].iter_mut() {
        *b = 0;
    }
    tx_buf[VIRTIO_NET_HDR_LEN..total_len].copy_from_slice(frame);

    let tx_q = &mut *core::ptr::addr_of_mut!(NET_TX_QUEUE);
    tx_q.desc[0].addr = tx_buf.as_ptr() as u64;
    tx_q.desc[0].len = total_len as u32;
    tx_q.desc[0].flags = 0;
    tx_q.desc[0].next = 0;

    let avail_idx = tx_q.avail.idx;
    tx_q.avail.ring[(avail_idx as usize) % NET_QUEUE_SIZE] = 0;
    core::sync::atomic::fence(core::sync::atomic::Ordering::Release);
    tx_q.avail.idx = avail_idx.wrapping_add(1);
    core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
    write_volatile((base + REG_QUEUE_NOTIFY) as *mut u32, 1);
    true
}

/// Copies the next received Ethernet frame into `out` and returns its length.
/// The device buffer is always handed back, so bad frames cannot block later ones.
///
/// # Safety
/// Must be called only after `init_net_v2(base)` succeeds.
pub unsafe fn net_poll_rx(base: usize, out: &mut [u8; NET_BUF_SIZE]) -> Option<usize> {
    let rx_q = &*core::ptr::addr_of!(NET_RX_QUEUE);
    let used_idx = read_volatile(&rx_q.used.idx as *const u16);
    core::sync::atomic::fence(core::sync::atomic::Ordering::Acquire);
    if used_idx == NET_LAST_USED_RX {
        return None;
    }
    let elem = read_volatile(&rx_q.used.ring[(NET_LAST_USED_RX as usize) % NET_QUEUE_SIZE]);
    NET_LAST_USED_RX = NET_LAST_USED_RX.wrapping_add(1);
    let len = elem.len as usize;
    let valid = len > VIRTIO_NET_HDR_LEN && len <= NET_BUF_SIZE;
    if valid {
        let buf = &*core::ptr::addr_of!(NET_RX_BUF);
        out[..len - VIRTIO_NET_HDR_LEN].copy_from_slice(&buf[VIRTIO_NET_HDR_LEN..len]);
    }
    net_post_rx(base);
    valid.then(|| len - VIRTIO_NET_HDR_LEN)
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
