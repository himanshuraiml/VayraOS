//! VayraOS user library: safe wrappers over the kernel's system calls.

#![no_std]

use core::fmt;
pub use new_os_abi::syscall::{fault_class, layout, SysError};
use new_os_abi::syscall::SyscallNumber;

/// Raw system call, for wrappers and for testing how the kernel treats bad arguments.
pub fn syscall(number: u64, a0: u64, a1: u64, a2: u64) -> Result<u64, SysError> {
    let raw: u64;
    unsafe {
        core::arch::asm!(
            "svc #0",
            in("x8") number,
            inlateout("x0") a0 => raw,
            in("x1") a1,
            in("x2") a2,
            options(nostack)
        );
    }
    SysError::decode(raw)
}

fn call(n: SyscallNumber, a0: u64, a1: u64, a2: u64) -> Result<u64, SysError> {
    syscall(n as u64, a0, a1, a2)
}

/// Writes to the system log; may write fewer bytes than given.
pub fn write(bytes: &[u8]) -> Result<usize, SysError> {
    call(SyscallNumber::Write, bytes.as_ptr() as u64, bytes.len() as u64, 0).map(|n| n as usize)
}

pub fn exit(code: u32) -> ! {
    let _ = call(SyscallNumber::Exit, code as u64, 0, 0);
    unreachable!()
}

pub fn yield_now() {
    let _ = call(SyscallNumber::Yield, 0, 0, 0);
}

pub fn sleep_ms(ms: u64) {
    let _ = call(SyscallNumber::SleepNs, ms.saturating_mul(1_000_000), 0, 0);
}

pub fn time_ms() -> u64 {
    call(SyscallNumber::TimeNs, 0, 0, 0).unwrap_or(0) / 1_000_000
}

pub fn pid() -> u64 {
    call(SyscallNumber::GetPid, 0, 0, 0).unwrap_or(0)
}

/// Starts a program; `arg` is passed to its `main`.
pub fn spawn(name: &str, arg: u64) -> Result<u64, SysError> {
    call(SyscallNumber::Spawn, name.as_ptr() as u64, name.len() as u64, arg)
}

/// Waits for a child to end and returns its status (see [`fault_class`]).
pub fn wait(pid: u64) -> Result<u64, SysError> {
    call(SyscallNumber::Wait, pid, 0, 0)
}

/// Requests new zeroed memory, rounded up to whole pages.
pub fn map_mem(bytes: usize) -> Result<&'static mut [u8], SysError> {
    let ptr = call(SyscallNumber::MapMem, bytes as u64, 0, 0)?;
    Ok(unsafe { core::slice::from_raw_parts_mut(ptr as *mut u8, bytes) })
}

pub fn free_memory() -> u64 {
    call(SyscallNumber::MemFree, 0, 0, 0).unwrap_or(0)
}

/// Collects a whole line so concurrent programs do not mix output mid-line.
pub struct LineBuffer {
    buf: [u8; 256],
    len: usize,
}

impl LineBuffer {
    pub const fn new() -> Self {
        Self { buf: [0; 256], len: 0 }
    }

    pub fn flush(&mut self) {
        let mut rest = &self.buf[..self.len];
        while !rest.is_empty() {
            match write(rest) {
                Ok(n) if n > 0 => rest = &rest[n..],
                _ => break,
            }
        }
        self.len = 0;
    }
}

impl fmt::Write for LineBuffer {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        for &b in s.as_bytes() {
            if self.len == self.buf.len() {
                self.flush();
            }
            self.buf[self.len] = b;
            self.len += 1;
        }
        Ok(())
    }
}

#[macro_export]
macro_rules! println {
    ($($arg:tt)*) => {{
        use core::fmt::Write as _;
        let mut line = $crate::LineBuffer::new();
        let _ = writeln!(line, $($arg)*);
        line.flush();
    }};
}

/// Declares the program's entry point: `fn main(arg: u64) -> u32`.
#[macro_export]
macro_rules! entry {
    ($main:path) => {
        #[no_mangle]
        extern "C" fn _start(arg: u64) -> ! {
            let main: fn(u64) -> u32 = $main;
            $crate::exit(main(arg))
        }
    };
}

#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    println!("[pid {}] {}", pid(), info);
    exit(101)
}
