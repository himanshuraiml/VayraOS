//! VayraOS user library: safe wrappers over the kernel's system calls.

#![no_std]

pub extern crate alloc;

pub mod env;
pub mod files;
mod heap;

use core::fmt;
use core::sync::atomic::{AtomicU64, Ordering};
pub use new_os_abi::syscall::{
    fault_class, layout, ProcInfo, SysError, DISK_BLOCK, MAX_DISK_RUN, MAX_MAP, MAX_MESSAGE,
    STATUS_KILLED,
};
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
    let code = if env::finish_output() { code } else { code.max(1) };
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

    /// Like [`Self::send_with`], but `WouldBlock` instead of waiting while the queue is full.
    pub fn try_send(self, data: &[u8]) -> Result<(), SysError> {
        let args = [self.0, data.as_ptr() as u64, data.len() as u64, 0];
        syscall(SyscallNumber::TrySend as u64, args).map(drop)
    }

    /// Waits for a message. `Closed` once the queue is empty and nobody can send.
    pub fn receive(self, buf: &mut [u8]) -> Result<Received, SysError> {
        self.receive_within(buf, 0)
    }

    /// Fails with `TimedOut` after `timeout_ms` (0 = wait forever).
    pub fn receive_within(self, buf: &mut [u8], timeout_ms: u64) -> Result<Received, SysError> {
        let timeout = timeout_ms.saturating_mul(1_000_000);
        let args = [self.0, buf.as_mut_ptr() as u64, buf.len() as u64, timeout];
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

/// The raw disk, addressed in [`DISK_BLOCK`]-byte blocks.
impl Cap {
    pub fn disk_blocks(self) -> Result<u64, SysError> {
        call(SyscallNumber::DiskSize, self.0, 0, 0)
    }

    /// Reads whole blocks, at most [`MAX_DISK_RUN`] at once.
    pub fn disk_read(self, block: u64, out: &mut [u8]) -> Result<(), SysError> {
        let args = [self.0, block, out.as_mut_ptr() as u64, (out.len() / DISK_BLOCK) as u64];
        syscall(SyscallNumber::DiskRead as u64, args).map(drop)
    }

    pub fn disk_write(self, block: u64, data: &[u8]) -> Result<(), SysError> {
        let args = [self.0, block, data.as_ptr() as u64, (data.len() / DISK_BLOCK) as u64];
        syscall(SyscallNumber::DiskWrite as u64, args).map(drop)
    }

    pub fn disk_flush(self) -> Result<(), SysError> {
        call(SyscallNumber::DiskFlush, self.0, 0, 0).map(drop)
    }
}

/// Ends a child; [`wait`] then returns [`STATUS_KILLED`].
pub fn kill(pid: u64) -> Result<(), SysError> {
    call(SyscallNumber::Kill, pid, 0, 0).map(drop)
}

/// Every running program.
pub fn processes() -> Result<alloc::vec::Vec<ProcInfo>, SysError> {
    let mut list = alloc::vec![ProcInfo::default(); 64];
    let bytes = core::mem::size_of_val(&list[..]) as u64;
    let n = call(SyscallNumber::ProcList, list.as_mut_ptr() as u64, bytes, 0)?;
    list.truncate(n as usize);
    Ok(list)
}

/// `(free, total)` physical memory in bytes.
pub fn memory() -> (u64, u64) {
    let r = syscall(SyscallNumber::MemFree as u64, [0; 4]).unwrap_or([0; 3]);
    (r[0], r[1])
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
        env::output(&self.buf[..self.len]);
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

/// Prints a line to the program's output: the console, a file, or the system log.
#[macro_export]
macro_rules! println {
    ($($arg:tt)*) => {{
        use core::fmt::Write as _;
        let mut line = $crate::LineBuffer::new();
        let _ = writeln!(line, $($arg)*);
        line.flush();
    }};
}

/// Prints an error line; always visible, even when output goes to a file.
#[macro_export]
macro_rules! eprintln {
    ($($arg:tt)*) => {
        $crate::env::error(&$crate::alloc::format!($($arg)*))
    };
}

/// Declares the program's entry point: `fn main(arg: u64) -> u32`.
#[macro_export]
macro_rules! entry {
    ($main:path) => {
        #[no_mangle]
        extern "C" fn _start(arg: u64, cap: u64) -> ! {
            let main: fn(u64) -> u32 = $main;
            $crate::exit(main($crate::env::start(arg, cap)))
        }
    };
}

#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    // Without the heap, which may be the reason for the panic.
    use fmt::Write as _;
    let mut line = LineBuffer::new();
    let _ = write!(line, "[pid {}] {}", pid(), info);
    env::raw_error(&line.buf[..line.len]);
    let _ = call(SyscallNumber::Exit, 101, 0, 0);
    unreachable!()
}
