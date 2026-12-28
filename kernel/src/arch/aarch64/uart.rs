//! ARM PrimeCell PL011 UART of QEMU `virt` (`0x0900_0000`): 8N1, output by polling.

use core::ptr::{read_volatile, write_volatile};

const PL011_BASE: usize = 0x0900_0000;

const UART_DR: usize = PL011_BASE; // Data register
const UART_FR: usize = PL011_BASE + 0x18; // Flag register
const UART_LCR_H: usize = PL011_BASE + 0x2C; // Line control register
const UART_CR: usize = PL011_BASE + 0x30; // Control register
const UART_IMSC: usize = PL011_BASE + 0x38; // Interrupt mask set/clear
const UART_ICR: usize = PL011_BASE + 0x44; // Interrupt clear

pub const IRQ: u32 = 33;
const INT_RECEIVE: u32 = 1 << 4 | 1 << 6; // Data, and data waiting below the FIFO level
const FR_RXFE: u32 = 1 << 4; // Receive FIFO empty
const FR_TXFF: u32 = 1 << 5; // Transmit FIFO full
const LCR_H_8N1_FIFO: u32 = (0b11 << 5) | (1 << 4); // 8-bit word, FIFO enabled
const CR_UARTEN_TXE_RXE: u32 = (1 << 0) | (1 << 8) | (1 << 9);

/// # Safety
/// Call once during single-core early boot, with the registers mapped.
pub unsafe fn init() {
    write_volatile(UART_CR as *mut u32, 0); // Disable UART during setup
    write_volatile(UART_IMSC as *mut u32, 0); // Mask all UART interrupts
    write_volatile(UART_LCR_H as *mut u32, LCR_H_8N1_FIFO);
    write_volatile(UART_CR as *mut u32, CR_UARTEN_TXE_RXE);
}

pub fn write_byte(byte: u8) {
    unsafe {
        while read_volatile(UART_FR as *const u32) & FR_TXFF != 0 {
            core::hint::spin_loop();
        }
        write_volatile(UART_DR as *mut u32, byte as u32);
    }
}

/// The next received character, if there is one.
pub fn read_byte() -> Option<u8> {
    unsafe {
        let empty = read_volatile(UART_FR as *const u32) & FR_RXFE != 0;
        (!empty).then(|| read_volatile(UART_DR as *const u32) as u8)
    }
}

pub fn acknowledge() {
    unsafe { write_volatile(UART_ICR as *mut u32, INT_RECEIVE) };
}

/// Starts delivering typed characters.
///
/// # Safety
/// The interrupt controller must be running.
pub unsafe fn enable_input() {
    super::gic::enable_device_irq(IRQ, false);
    write_volatile(UART_IMSC as *mut u32, INT_RECEIVE);
}
