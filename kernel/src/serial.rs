//! ARM PrimeCell PL011 UART driver for QEMU `virt` (`0x0900_0000`).
//!
//! Implements `new_os_hal::SerialPort` for architecture-independent logging.

use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{AtomicBool, Ordering};
use new_os_hal::SerialPort;

use crate::lock::{IrqGuard, IrqLock};

static SERIAL: IrqLock<()> = IrqLock::new(());
static PANICKING: AtomicBool = AtomicBool::new(false);

/// Keeps other CPUs from writing in the middle of a line. `None` after a panic, when
/// the lock may never be released again.
pub fn exclusive() -> Option<IrqGuard<'static, ()>> {
    (!PANICKING.load(Ordering::Acquire)).then(|| SERIAL.lock())
}

pub fn enter_panic() {
    PANICKING.store(true, Ordering::Release);
}

/// Default MMIO base address of PL011 UART0 on QEMU `virt` machine.
const PL011_BASE: usize = 0x0900_0000;

const UART_DR: usize = 0x00; // Data register
const UART_FR: usize = 0x18; // Flag register
const UART_CR: usize = 0x30; // Control register
const UART_LCR_H: usize = 0x2C; // Line control register
const UART_IMSC: usize = 0x38; // Interrupt mask set/clear
const UART_ICR: usize = 0x44; // Interrupt clear

pub const IRQ: u32 = 33;
const INT_RECEIVE: u32 = 1 << 4 | 1 << 6; // Data, and data waiting below the FIFO level
const FR_RXFE: u32 = 1 << 4; // Receive FIFO empty

const FR_TXFF: u32 = 1 << 5; // Transmit FIFO full
const LCR_H_8N1_FIFO: u32 = (0b11 << 5) | (1 << 4); // 8-bit word, FIFO enabled
const CR_UARTEN_TXE_RXE: u32 = (1 << 0) | (1 << 8) | (1 << 9);

/// Typed characters nobody has read yet.
struct Input {
    buf: [u8; 1024],
    start: usize,
    len: usize,
}

static INPUT: IrqLock<Input> = IrqLock::new(Input {
    buf: [0; 1024],
    start: 0,
    len: 0,
});

/// Interrupt handler: empties the receive FIFO. Characters beyond the buffer are lost.
pub fn receive() {
    let mut input = INPUT.lock();
    unsafe {
        write_volatile((PL011_BASE + UART_ICR) as *mut u32, INT_RECEIVE);
        while read_volatile((PL011_BASE + UART_FR) as *const u32) & FR_RXFE == 0 {
            let byte = read_volatile((PL011_BASE + UART_DR) as *const u32) as u8;
            if input.len < input.buf.len() {
                let at = (input.start + input.len) % input.buf.len();
                input.buf[at] = byte;
                input.len += 1;
            }
        }
    }
}

pub fn read_byte() -> Option<u8> {
    let mut input = INPUT.lock();
    if input.len == 0 {
        return None;
    }
    let byte = input.buf[input.start];
    input.start = (input.start + 1) % input.buf.len();
    input.len -= 1;
    Some(byte)
}

/// Starts delivering typed characters.
///
/// # Safety
/// The interrupt controller must be running.
pub unsafe fn enable_input() {
    crate::gic::enable_device_irq(IRQ, false);
    write_volatile((PL011_BASE + UART_IMSC) as *mut u32, INT_RECEIVE);
}

pub struct Pl011Serial {
    base: usize,
}

impl Pl011Serial {
    /// Initializes PL011 UART0 for 8N1 polling output.
    ///
    /// # Safety
    /// Caller must ensure `PL011_BASE` maps to valid PL011 MMIO registers and is
    /// initialized once during single-core early boot.
    pub unsafe fn init() -> Self {
        Self::init_at(PL011_BASE)
    }

    /// Initializes a PL011 UART at the given MMIO base address.
    ///
    /// # Safety
    /// Caller must ensure `base` maps to valid PL011 MMIO registers.
    pub unsafe fn init_at(base: usize) -> Self {
        write_volatile((base + UART_CR) as *mut u32, 0); // Disable UART during setup
        write_volatile((base + UART_IMSC) as *mut u32, 0); // Mask all UART interrupts
        write_volatile((base + UART_LCR_H) as *mut u32, LCR_H_8N1_FIFO);
        write_volatile((base + UART_CR) as *mut u32, CR_UARTEN_TXE_RXE);
        Self { base }
    }

    /// Uses the already-initialized UART0 without resetting it.
    pub fn attach() -> Self {
        Self { base: PL011_BASE }
    }

    #[inline]
    fn is_tx_full(&self) -> bool {
        unsafe { (read_volatile((self.base + UART_FR) as *const u32) & FR_TXFF) != 0 }
    }
}

impl SerialPort for Pl011Serial {
    fn write_byte(&mut self, byte: u8) {
        while self.is_tx_full() {
            core::hint::spin_loop();
        }
        unsafe {
            write_volatile((self.base + UART_DR) as *mut u32, byte as u32);
        }
    }

    fn write_str(&mut self, s: &str) {
        let _lock = exclusive();
        let _ = core::fmt::Write::write_str(self, s);
    }
}

impl core::fmt::Write for Pl011Serial {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        for b in s.bytes() {
            if b == b'\n' {
                self.write_byte(b'\r');
            }
            self.write_byte(b);
        }
        Ok(())
    }
}

/// Formats a line to the serial log.
macro_rules! kprintln {
    ($($arg:tt)*) => {{
        use core::fmt::Write as _;
        let _lock = $crate::serial::exclusive();
        let _ = writeln!($crate::serial::Pl011Serial::attach(), $($arg)*);
    }};
}
pub(crate) use kprintln;
