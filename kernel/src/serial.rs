//! ARM PrimeCell PL011 UART driver for QEMU `virt` (`0x0900_0000`).
//!
//! Implements `new_os_hal::SerialPort` for architecture-independent logging.

use core::ptr::{read_volatile, write_volatile};
use new_os_hal::SerialPort;

/// Default MMIO base address of PL011 UART0 on QEMU `virt` machine.
const PL011_BASE: usize = 0x0900_0000;

const UART_DR: usize = 0x00; // Data register
const UART_FR: usize = 0x18; // Flag register
const UART_CR: usize = 0x30; // Control register
const UART_LCR_H: usize = 0x2C; // Line control register
const UART_IMSC: usize = 0x38; // Interrupt mask set/clear

const FR_TXFF: u32 = 1 << 5; // Transmit FIFO full
const LCR_H_8N1_FIFO: u32 = (0b11 << 5) | (1 << 4); // 8-bit word, FIFO enabled
const CR_UARTEN_TXE_RXE: u32 = (1 << 0) | (1 << 8) | (1 << 9);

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
}

impl core::fmt::Write for Pl011Serial {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        SerialPort::write_str(self, s);
        Ok(())
    }
}

/// Formats a line to the serial log.
macro_rules! kprintln {
    ($($arg:tt)*) => {{
        use core::fmt::Write as _;
        let _ = writeln!($crate::serial::Pl011Serial::attach(), $($arg)*);
    }};
}
pub(crate) use kprintln;
