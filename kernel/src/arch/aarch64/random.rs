//! Random numbers from the VirtIO entropy device. Each byte is handed out once. Without
//! the device there are none: guessable keys would be worse than an error.

use core::ptr::{addr_of, addr_of_mut, write_volatile};

use crate::lock::IrqLock;
use super::timer;
use super::virtio::{self, VIRTQ_DESC_F_WRITE};
use super::virtqueue::SplitVirtqueue;

const POOL: usize = 1024;
const TIMEOUT_NS: u64 = 100_000_000;

static mut QUEUE: SplitVirtqueue<2> = SplitVirtqueue::new();
static mut BUFFER: [u8; POOL] = [0; POOL];

struct Source {
    base: usize,
    last_used: u16,
    /// A request the device has not answered yet.
    waiting: bool,
    /// Bytes of the buffer that are still unused.
    left: usize,
}

static SOURCE: IrqLock<Option<Source>> = IrqLock::new(None);

/// # Safety
/// `base` must be an entropy device found by `virtio::scan`. Call it once.
pub unsafe fn start(base: usize) -> bool {
    let ok = virtio::start(base, 0, &[addr_of!(QUEUE)]);
    if ok {
        *SOURCE.lock() = Some(Source {
            base,
            last_used: 0,
            waiting: false,
            left: 0,
        });
    }
    ok
}

impl Source {
    fn refill(&mut self) -> bool {
        unsafe {
            if !self.waiting {
                let d = &mut *addr_of_mut!(QUEUE.desc[0]);
                d.addr = addr_of!(BUFFER) as u64;
                d.len = POOL as u32;
                d.flags = VIRTQ_DESC_F_WRITE;
                virtio::offer(self.base, 0, addr_of_mut!(QUEUE), 0);
                self.waiting = true;
            }
            let deadline = timer::now_ns() + TIMEOUT_NS;
            loop {
                if let Some((_, len)) = virtio::take_used(addr_of!(QUEUE), &mut self.last_used) {
                    self.waiting = false;
                    self.left = len.min(POOL);
                    return self.left > 0;
                }
                if timer::now_ns() > deadline {
                    return false;
                }
                core::hint::spin_loop();
            }
        }
    }
}

/// Fills `out`, or returns `false` and leaves it unusable.
pub fn fill(out: &mut [u8]) -> bool {
    let mut source = SOURCE.lock();
    let Some(s) = source.as_mut() else { return false };
    out.iter_mut().all(|b| {
        if s.left == 0 && !s.refill() {
            return false;
        }
        s.left -= 1;
        unsafe {
            let from = addr_of_mut!(BUFFER[s.left]);
            *b = from.read_volatile();
            write_volatile(from, 0);
        }
        true
    })
}
