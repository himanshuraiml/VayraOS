//! VayraOS user library: safe wrappers over the kernel's system calls.

#![no_std]

use core::fmt;
use core::sync::atomic::{AtomicU64, Ordering};
pub use new_os_abi::syscall::{fault_class, layout, SysError, MAX_MAP, MAX_MESSAGE};
pub use new_os_abi::Rights;
use new_os_abi::syscall::SyscallNumber;

/// Raw system call, for wrappers and for testing how the kernel treats bad arguments.
pub fn syscall(number: u64, args: [u64; 4]) -> Result<[u64; 3], SysError> {
    let (r0, r1, r2): (u64, u64, u64);
    unsafe {
        core::arch::asm!(
            "svc #0",
            in("x8") number,
            inlateout("x0") args[0] => r0,
            inlateout("x1") args[1] => r1,
            inlateout("x2") args[2] => r2,
            in("x3") args[3],
            options(nostack)
        );
    }
    SysError::decode(r0).map(|r0| [r0, r1, r2])
}

fn call(n: SyscallNumber, a0: u64, a1: u64, a2: u64) -> Result<u64, SysError> {
    syscall(n as u64, [a0, a1, a2, 0]).map(|r| r[0])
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

/// Like [`spawn`], and gives the program its own copy of `cap` (see [`startup_cap`]).
pub fn spawn_with(name: &str, arg: u64, cap: Cap) -> Result<u64, SysError> {
    let args = [name.as_ptr() as u64, name.len() as u64, arg, cap.0];
    syscall(SyscallNumber::Spawn as u64, args).map(|r| r[0])
}

/// Waits for a child to end and returns its status (see [`fault_class`]).
pub fn wait(pid: u64) -> Result<u64, SysError> {
    call(SyscallNumber::Wait, pid, 0, 0)
}

/// Requests new zeroed memory, rounded up to whole pages. If memory runs out part-way,
/// what was already obtained stays with the program until it exits.
pub fn map_mem(bytes: usize) -> Result<&'static mut [u8], SysError> {
    let first = call(SyscallNumber::MapMem, (bytes as u64).min(MAX_MAP), 0, 0)?;
    let mut done = MAX_MAP;
    while done < bytes as u64 {
        call(SyscallNumber::MapMem, (bytes as u64 - done).min(MAX_MAP), 0, 0)?;
        done += MAX_MAP;
    }
    Ok(unsafe { core::slice::from_raw_parts_mut(first as *mut u8, bytes) })
}

/// Handle to a kernel object plus the rights to use it. Meaningless in other programs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cap(pub u64);

static STARTUP_CAP: AtomicU64 = AtomicU64::new(0);

#[doc(hidden)]
pub fn set_startup_cap(raw: u64) {
    STARTUP_CAP.store(raw, Ordering::Relaxed);
}

/// The capability given by whoever started this program, if any.
pub fn startup_cap() -> Option<Cap> {
    match STARTUP_CAP.load(Ordering::Relaxed) {
        0 => None,
        raw => Some(Cap(raw)),
    }
}

/// Creates a message queue. The result can both send and receive; use
/// [`Cap::restrict`] to hand out one side.
pub fn endpoint() -> Result<Cap, SysError> {
    call(SyscallNumber::EndpointCreate, 0, 0, 0).map(Cap)
}

/// Creates zeroed memory that can be mapped by every program holding the capability.
pub fn shared_memory(bytes: usize) -> Result<Cap, SysError> {
    call(SyscallNumber::ShmCreate, bytes as u64, 0, 0).map(Cap)
}

pub struct Received {
    pub len: usize,
    pub cap: Option<Cap>,
    pub sender: u64,
}

impl Cap {
    /// A copy limited to `rights` (`WRITE` sends, `READ` receives).
    pub fn restrict(self, rights: Rights) -> Result<Cap, SysError> {
        call(SyscallNumber::CapDerive, self.0, rights.0 as u64, 0).map(Cap)
    }

    pub fn close(self) -> Result<(), SysError> {
        call(SyscallNumber::CapClose, self.0, 0, 0).map(drop)
    }

    /// Queues a message, waiting while the queue is full.
    pub fn send(self, data: &[u8]) -> Result<(), SysError> {
        self.send_with(data, Cap(0))
    }

    /// Also gives the receiver a copy of `attached`.
    pub fn send_with(self, data: &[u8], attached: Cap) -> Result<(), SysError> {
        let args = [self.0, data.as_ptr() as u64, data.len() as u64, attached.0];
        syscall(SyscallNumber::SendIpc as u64, args).map(drop)
    }

    /// Waits for a message. `Closed` once the queue is empty and nobody can send.
    pub fn receive(self, buf: &mut [u8]) -> Result<Received, SysError> {
        let args = [self.0, buf.as_mut_ptr() as u64, buf.len() as u64, 0];
        let [len, cap, sender] = syscall(SyscallNumber::RecvIpc as u64, args)?;
        Ok(Received {
            len: len as usize,
            cap: (cap != 0).then_some(Cap(cap)),
            sender,
        })
    }

    /// Maps shared memory. Other programs may change it at any time, hence atomics.
    pub fn map(self, writable: bool) -> Result<&'static [AtomicU64], SysError> {
        let args = [self.0, writable as u64, 0, 0];
        let [addr, bytes, _] = syscall(SyscallNumber::MapShmem as u64, args)?;
        Ok(unsafe { core::slice::from_raw_parts(addr as *const AtomicU64, bytes as usize / 8) })
    }
}

pub fn cpu_count() -> u64 {
    call(SyscallNumber::CpuCount, 0, 0, 0).unwrap_or(1)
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
        extern "C" fn _start(arg: u64, cap: u64) -> ! {
            $crate::set_startup_cap(cap);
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
