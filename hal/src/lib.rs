//! Architecture-independent Hardware Abstraction Layer (HAL) traits.
//!
//! Implementing these traits for `x86_64` first and `aarch64` second keeps the
//! microkernel scheduler, IPC, and power policy portable across mobile, tablet,
//! laptop, and desktop silicon.

#![cfg_attr(not(test), no_std)]

extern crate alloc;

pub mod access;
pub mod acpi;
pub mod agent;
pub mod ai_daemon;
pub mod apps;
pub mod audio;
pub mod bmp;
pub mod boot;
pub mod buddy;
pub mod camera;
pub mod compositor;
pub mod console;
pub mod cookies;
pub mod crc;
pub mod dtb;
pub mod elf;
pub mod fat;
pub mod frames;
pub mod fs;
pub mod fuzz;
pub mod gpt;
pub mod install;
pub mod journal;
pub mod ipv6;
pub mod keyboard;
pub mod hda;
pub mod heap;
pub mod highlight;
pub mod http;
pub mod ipp;
pub mod saved;
pub mod image_hdr;
pub mod legacy;
pub mod net;
pub mod notif;
pub mod objects;
pub mod ota;
pub mod psci;
pub mod ps2;
pub mod system;
pub mod usb;
pub mod push;
pub mod rng;
pub mod scheduler;
pub mod shell;
pub mod slm;
pub mod softbus;
pub mod sync;
pub mod sync_policy;
pub mod telephony;
pub mod text;
pub mod ui;
pub mod update;
pub mod web;
pub mod zram;

/// Class of CPU core on heterogeneous processors (e.g., ARM big.LITTLE, Intel P/E).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoreKind {
    Efficiency,
    Performance,
}

/// Low-level debug serial console trait (e.g., x86 COM1 UART, ARM PL011).
pub trait SerialPort {
    fn write_byte(&mut self, byte: u8);

    fn write_str(&mut self, s: &str) {
        for byte in s.bytes() {
            if byte == b'\n' {
                self.write_byte(b'\r');
            }
            self.write_byte(byte);
        }
    }

    fn write_hex_u64(&mut self, value: u64) {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        self.write_str("0x");
        let mut started = false;
        for shift in (0..16).rev() {
            let nibble = ((value >> (shift * 4)) & 0xF) as usize;
            if nibble != 0 || started || shift == 0 {
                started = true;
                self.write_byte(HEX[nibble]);
            }
        }
    }

    fn write_dec_u64(&mut self, mut value: u64) {
        if value == 0 {
            self.write_byte(b'0');
            return;
        }
        let mut buf = [0u8; 20];
        let mut i = 0;
        while value > 0 {
            buf[i] = b'0' + (value % 10) as u8;
            value /= 10;
            i += 1;
        }
        while i > 0 {
            i -= 1;
            self.write_byte(buf[i]);
        }
    }
}

/// One-shot tickless timer abstraction (TSC-deadline / APIC timer / ARM Generic Timer).
pub trait TicklessTimer {
    /// Returns the monotonic hardware timestamp in nanoseconds.
    fn now_ns(&self) -> u64;

    /// Programs the next one-shot interrupt deadline in nanoseconds.
    /// Passing `None` disarms the timer so the CPU can remain in deep sleep.
    fn set_next_deadline_ns(&mut self, deadline_ns: Option<u64>);
}

/// Platform power & idle state control.
pub trait PowerController {
    /// Enters a low-power idle state until the next interrupt (`hlt` / `wfi`).
    fn halt_until_interrupt(&self);

    /// Reports the thermal level as a percentage of the throttling ceiling (0–100).
    fn thermal_percent(&self) -> u8;
}

/// Minimal CPU core metadata exposed to the energy-aware scheduler.
pub trait CpuInfo {
    fn core_id(&self) -> u32;
    fn core_kind(&self) -> CoreKind;
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MockSerial {
        buf: Vec<u8>,
    }

    impl SerialPort for MockSerial {
        fn write_byte(&mut self, byte: u8) {
            self.buf.push(byte);
        }
    }

    struct MockTimer {
        now: u64,
        armed_deadline: Option<u64>,
    }

    impl TicklessTimer for MockTimer {
        fn now_ns(&self) -> u64 {
            self.now
        }

        fn set_next_deadline_ns(&mut self, deadline_ns: Option<u64>) {
            self.armed_deadline = deadline_ns;
        }
    }

    #[test]
    fn serial_normalizes_newlines_to_crlf() {
        let mut s = MockSerial { buf: Vec::new() };
        s.write_str("boot\nok");
        assert_eq!(s.buf, b"boot\r\nok");
    }

    #[test]
    fn tickless_timer_can_arm_and_disarm() {
        let mut t = MockTimer {
            now: 1_000,
            armed_deadline: None,
        };
        t.set_next_deadline_ns(Some(5_000));
        assert_eq!(t.armed_deadline, Some(5_000));
        t.set_next_deadline_ns(None);
        assert_eq!(t.armed_deadline, None);
    }

    #[test]
    fn serial_formats_hex_and_decimal() {
        let mut s = MockSerial { buf: Vec::new() };
        s.write_hex_u64(0x4008_0000);
        s.write_byte(b' ');
        s.write_dec_u64(4096);
        assert_eq!(s.buf, b"0x40080000 4096");
    }
}
