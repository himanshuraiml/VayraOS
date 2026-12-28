//! The log and console on the serial port. The port itself belongs to `arch::uart`.

use core::sync::atomic::{AtomicBool, Ordering};
use new_os_hal::SerialPort;

use crate::arch::uart;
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

/// Interrupt handler: takes what has arrived. Characters beyond the buffer are lost.
pub fn receive() {
    let mut input = INPUT.lock();
    while let Some(byte) = uart::read_byte() {
        if input.len < input.buf.len() {
            let at = (input.start + input.len) % input.buf.len();
            input.buf[at] = byte;
            input.len += 1;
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

pub struct Serial;

impl SerialPort for Serial {
    fn write_byte(&mut self, byte: u8) {
        uart::write_byte(byte);
    }

    fn write_str(&mut self, s: &str) {
        let _lock = exclusive();
        let _ = core::fmt::Write::write_str(self, s);
    }
}

impl core::fmt::Write for Serial {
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
        let _ = writeln!($crate::serial::Serial, $($arg)*);
    }};
}
pub(crate) use kprintln;
