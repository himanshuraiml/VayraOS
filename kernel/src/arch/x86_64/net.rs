//! Network cards by Intel that many PCs have, and QEMU too (e1000, e1000e). Frames are
//! passed on unchanged; the network server (`netd`) does the rest. Receiving and sending
//! use separate state, since they run on different CPUs.

use core::ptr::{addr_of, addr_of_mut, read_volatile, write_volatile};
use core::sync::atomic::{fence, AtomicUsize, Ordering};

use new_os_abi::syscall::MAX_FRAME;

use super::pci::Device;
use super::timer;
use crate::lock::IrqLock;

/// For `proc::wait_devices`; one of those for PCI devices.
pub const EVENT: u8 = 17;

const INTEL: u16 = 0x8086;
/// Those that work the same way: 8254x, 8257x, I217, I218 and I219.
const KNOWN: [u16; 24] = [
    0x100E, 0x100F, 0x10D3, 0x10F6, 0x10EA, 0x10EB, 0x10EF, 0x10F0, 0x1502, 0x1503, 0x153A, 0x153B, 0x155A,
    0x1559, 0x15A0, 0x15A1, 0x15A2, 0x15A3, 0x156F, 0x1570, 0x15B7, 0x15B8, 0x15D7, 0x15D8,
];

const CONTROL: usize = 0x0000;
const CAUSES: usize = 0x00C0;
const ENABLE: usize = 0x00D0;
const DISABLE: usize = 0x00D8;
const RECEIVE: usize = 0x0100;
const SEND: usize = 0x0400;
const GAP: usize = 0x0410;
const RX: usize = 0x2800;
const TX: usize = 0x3800;
const FILTER: usize = 0x5200;
const ADDRESS: usize = 0x5400;
/// From the start of a ring's registers.
const LENGTH: usize = 0x08;
const HEAD: usize = 0x10;
const TAIL: usize = 0x18;

const RECEIVED: u32 = 1 << 7 | 1 << 6 | 1 << 4;

const QUEUE: usize = 32;
const BUFFER: usize = 2048;

#[repr(C)]
#[derive(Clone, Copy)]
struct Descriptor {
    address: u64,
    len: u16,
    sum: u8,
    command: u8,
    status: u8,
    errors: u8,
    special: u16,
}

#[repr(C, align(4096))]
struct Ring {
    descriptors: [Descriptor; QUEUE],
    buffers: [[u8; BUFFER]; QUEUE],
}

const EMPTY: Ring = Ring {
    descriptors: [Descriptor { address: 0, len: 0, sum: 0, command: 0, status: 0, errors: 0, special: 0 }; QUEUE],
    buffers: [[0; BUFFER]; QUEUE],
};
static mut RECEIVING: Ring = EMPTY;
static mut SENDING_RING: Ring = EMPTY;

static BASE: AtomicUsize = AtomicUsize::new(0);

struct Sending {
    base: usize,
    next: usize,
}

static SENDING: IrqLock<Option<Sending>> = IrqLock::new(None);

unsafe fn get(at: usize) -> u32 {
    read_volatile(at as *const u32)
}

unsafe fn set(at: usize, value: u32) {
    write_volatile(at as *mut u32, value);
}

/// The receiving half.
pub struct Receiver {
    base: usize,
    /// For `proc::wait_devices`.
    pub event: u64,
    pub mac: [u8; 6],
    next: usize,
}

pub fn is_known(d: &Device) -> bool {
    d.vendor == INTEL && KNOWN.contains(&d.id)
}

impl Receiver {
    /// Starts the device. Must be called once.
    ///
    /// # Safety
    /// `device` must be one that [`is_known`].
    pub unsafe fn start(device: &Device) -> Option<Self> {
        const RESET: u32 = 1 << 26;
        const LINK_UP: u32 = 1 << 6;
        const ON: u32 = 1 << 1;
        const EVERYBODY: u32 = 1 << 15;
        // IPv6 does not work without: routers and neighbours speak to groups.
        const GROUPS: u32 = 1 << 4;
        const WITHOUT_SUM: u32 = 1 << 26;
        const SHORT_ONES: u32 = 1 << 3;
        device.enable();
        let base = device.registers(0, 0x2_0000)?;
        set(base + DISABLE, u32::MAX);
        set(base + CONTROL, get(base + CONTROL) | RESET);
        timer::pause_us(20_000);
        set(base + DISABLE, u32::MAX);
        get(base + CAUSES);
        set(base + CONTROL, get(base + CONTROL) | LINK_UP);

        let (low, high) = (get(base + ADDRESS), get(base + ADDRESS + 4));
        let mac = [low.to_le_bytes(), high.to_le_bytes()].concat();
        let mac: [u8; 6] = mac[..6].try_into().ok()?;
        if mac == [0; 6] || mac[0] & 1 != 0 {
            return None;
        }
        (0..128).for_each(|i| set(base + FILTER + 4 * i, 0));

        for (registers, ring) in [(RX, addr_of_mut!(RECEIVING)), (TX, addr_of_mut!(SENDING_RING))] {
            for i in 0..QUEUE {
                (*ring).descriptors[i].address = addr_of!((*ring).buffers[i]) as u64;
                // So that every one for sending counts as sent.
                (*ring).descriptors[i].status = (registers == TX) as u8;
            }
            let at = ring as u64;
            set(base + registers, at as u32);
            set(base + registers + 4, (at >> 32) as u32);
            set(base + registers + LENGTH, (QUEUE * size_of::<Descriptor>()) as u32);
            set(base + registers + HEAD, 0);
            set(base + registers + TAIL, 0);
        }
        fence(Ordering::SeqCst);
        set(base + SEND, ON | SHORT_ONES | 15 << 4 | 64 << 12);
        set(base + GAP, 0x0060_200A);
        set(base + RECEIVE, ON | EVERYBODY | GROUPS | WITHOUT_SUM);
        // The last one stays empty, or the ring would look empty when it is full.
        set(base + RX + TAIL, QUEUE as u32 - 1);
        BASE.store(base, Ordering::Release);
        *SENDING.lock() = Some(Sending { base, next: 0 });
        let has_messages = device.enable_messages(EVENT - 16);
        set(base + ENABLE, RECEIVED);
        has_messages.then_some(Self { base, event: 1 << EVENT, mac, next: 0 })
    }

    /// The oldest frame that was not taken yet.
    pub fn peek(&mut self) -> Option<&[u8]> {
        const DONE: u8 = 1;
        const WHOLE: u8 = 2;
        loop {
            let d = unsafe { read_volatile(addr_of!(RECEIVING.descriptors[self.next])) };
            if d.status & DONE == 0 {
                return None;
            }
            fence(Ordering::Acquire);
            let len = d.len as usize;
            if d.status & WHOLE != 0 && d.errors == 0 && (1..=MAX_FRAME).contains(&len) {
                // The device does not touch it until it is given back.
                let buffer = unsafe { &*addr_of!(RECEIVING.buffers[self.next]) };
                return Some(&buffer[..len]);
            }
            self.take();
        }
    }

    /// Gives the buffer of the frame last seen back to the device.
    pub fn take(&mut self) {
        unsafe {
            write_volatile(addr_of_mut!(RECEIVING.descriptors[self.next].status), 0);
            fence(Ordering::SeqCst);
            set(self.base + RX + TAIL, self.next as u32);
        }
        self.next = (self.next + 1) % QUEUE;
    }
}

/// `false` if every buffer is in use.
pub fn send(frame: &[u8]) -> bool {
    const DONE: u8 = 1;
    /// The whole frame, with its checksum, and a note when it is sent.
    const COMMAND: u8 = 1 << 0 | 1 << 1 | 1 << 3;
    let mut sending = SENDING.lock();
    let Some(s) = sending.as_mut().filter(|_| frame.len() <= MAX_FRAME) else { return false };
    unsafe {
        let d = addr_of_mut!(SENDING_RING.descriptors[s.next]);
        if read_volatile(addr_of!((*d).status)) & DONE == 0 {
            return false;
        }
        let buffer = &mut *addr_of_mut!(SENDING_RING.buffers[s.next]);
        buffer[..frame.len()].copy_from_slice(frame);
        (*d).len = frame.len() as u16;
        (*d).command = COMMAND;
        write_volatile(addr_of_mut!((*d).status), 0);
        fence(Ordering::SeqCst);
        s.next = (s.next + 1) % QUEUE;
        set(s.base + TX + TAIL, s.next as u32);
    }
    true
}

/// Interrupt handler: asking for the cause is all that it needs.
pub fn acknowledge() {
    let base = BASE.load(Ordering::Acquire);
    if base != 0 {
        unsafe { get(base + CAUSES) };
    }
}
