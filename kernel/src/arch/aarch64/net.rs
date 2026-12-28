//! VirtIO network card. Frames are passed on unchanged; the network server (`netd`) does
//! the rest. Receiving and sending use separate state, since they run on different CPUs.

use core::ptr::{addr_of, addr_of_mut, read_volatile};

use new_os_abi::syscall::MAX_FRAME;

use crate::lock::IrqLock;
use super::virtio::{self, VIRTQ_DESC_F_WRITE};
use super::virtqueue::SplitVirtqueue;

const QUEUE: usize = 32;
/// Comes before every frame; all zero means nothing special.
const HEADER: usize = 12;
const BUFFER: usize = 1536;
const F_MAC: u32 = 1 << 5;
const RX: u32 = 0;
const TX: u32 = 1;

static mut RX_QUEUE: SplitVirtqueue<QUEUE> = SplitVirtqueue::new();
static mut TX_QUEUE: SplitVirtqueue<QUEUE> = SplitVirtqueue::new();
static mut RX_BUFFERS: [[u8; BUFFER]; QUEUE] = [[0; BUFFER]; QUEUE];
static mut TX_BUFFERS: [[u8; BUFFER]; QUEUE] = [[0; BUFFER]; QUEUE];

struct Sending {
    base: usize,
    last_used: u16,
    /// Bit set: the buffer is free.
    free: u32,
}

static SENDING: IrqLock<Option<Sending>> = IrqLock::new(None);

/// The receiving half.
pub struct Receiver {
    base: usize,
    /// For `proc::wait_devices`.
    pub event: u64,
    pub mac: [u8; 6],
    last_used: u16,
    /// A buffer the device has filled, not yet given back.
    current: Option<(usize, usize)>,
}

impl Receiver {
    /// Starts the device. Must be called once.
    ///
    /// # Safety
    /// `base` must be a network device found by `virtio::scan`.
    pub unsafe fn start(base: usize) -> Option<Self> {
        for i in 0..QUEUE {
            let d = &mut *addr_of_mut!(RX_QUEUE.desc[i]);
            d.addr = addr_of!(RX_BUFFERS[i]) as u64;
            d.len = BUFFER as u32;
            d.flags = VIRTQ_DESC_F_WRITE;
        }
        if !virtio::start(base, F_MAC, &[addr_of!(RX_QUEUE), addr_of!(TX_QUEUE)]) {
            return None;
        }
        (0..QUEUE).for_each(|i| virtio::offer(base, RX, addr_of_mut!(RX_QUEUE), i));
        *SENDING.lock() = Some(Sending {
            base,
            last_used: 0,
            free: u32::MAX,
        });
        let mac = core::array::from_fn(|i| read_volatile((base + virtio::REG_CONFIG + i) as *const u8));
        Some(Self {
            base,
            event: virtio::irq_bit(base),
            mac,
            last_used: 0,
            current: None,
        })
    }

    /// The oldest frame that was not taken yet.
    pub fn peek(&mut self) -> Option<&[u8]> {
        while self.current.is_none() {
            let (id, len) = unsafe { virtio::take_used(addr_of!(RX_QUEUE), &mut self.last_used)? };
            self.current = Some((id, len));
            if !(HEADER + 1..=HEADER + MAX_FRAME).contains(&len) {
                self.take();
            }
        }
        let (id, len) = self.current?;
        // The device does not touch it until it is offered again.
        let buffer = unsafe { &*addr_of!(RX_BUFFERS[id]) };
        Some(&buffer[HEADER..len])
    }

    /// Gives the buffer of the frame last seen back to the device.
    pub fn take(&mut self) {
        if let Some((id, _)) = self.current.take() {
            unsafe { virtio::offer(self.base, RX, addr_of_mut!(RX_QUEUE), id) };
        }
    }
}

/// `false` if every buffer is in use.
pub fn send(frame: &[u8]) -> bool {
    let mut sending = SENDING.lock();
    let Some(s) = sending.as_mut().filter(|_| frame.len() <= MAX_FRAME) else { return false };
    unsafe {
        while let Some((id, _)) = virtio::take_used(addr_of!(TX_QUEUE), &mut s.last_used) {
            s.free |= 1 << id;
        }
        if s.free == 0 {
            return false;
        }
        let id = s.free.trailing_zeros() as usize;
        s.free &= !(1 << id);
        // The first bytes stay zero: no header options are used.
        let buffer = &mut *addr_of_mut!(TX_BUFFERS[id]);
        buffer[HEADER..HEADER + frame.len()].copy_from_slice(frame);
        let d = &mut *addr_of_mut!(TX_QUEUE.desc[id]);
        d.addr = buffer.as_ptr() as u64;
        d.len = (HEADER + frame.len()) as u32;
        virtio::offer(s.base, TX, addr_of_mut!(TX_QUEUE), id);
    }
    true
}
