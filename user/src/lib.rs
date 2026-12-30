//! VayraOS user library: safe wrappers over the kernel's system calls.

#![no_std]

pub extern crate alloc;

pub mod archives;
pub mod env;
pub mod files;
pub mod form;
pub mod gfx;
mod heap;
#[cfg(target_arch = "x86_64")]
mod builtins;
pub mod http;
pub mod link;
pub mod load;
pub mod media;
pub mod movie;
pub mod pdf;
pub mod scripts;
pub mod sockets;
pub mod net;
pub mod sound;
pub mod splash;
pub mod sync;
pub mod system;
pub mod thread;
pub mod tls;
pub mod opus;
pub mod pictures;
pub mod services;
pub mod settings;
pub mod time;
pub mod trees;
pub mod ui;
pub mod unrar;
pub mod updates;
pub mod windows;

pub use heap::{limit_heap, map_mem, unmap_mem};
use core::fmt;
use core::sync::atomic::{AtomicU64, Ordering};
pub use new_os_abi::syscall::{
    fault_class, layout, notice, ProcInfo, SysError, DISK_BLOCK, MAX_DISK_RUN, MAX_MAP, MAX_FRAME, MAX_LABEL, MAX_MESSAGE, MAX_RANDOM,
    SOUND_PART, STATUS_KILLED,
};
pub use new_os_abi::Rights;
use new_os_abi::syscall::SyscallNumber;

/// The kind of processor.
pub const ARCH: &str = if cfg!(target_arch = "x86_64") { "x86_64" } else { "aarch64" };

/// Raw system call, for wrappers and for testing how the kernel treats bad arguments.
pub fn syscall(number: u64, args: [u64; 4]) -> Result<[u64; 3], SysError> {
    let [a, b, c, d] = args;
    syscall5(number, [a, b, c, d, 0])
}

fn syscall5(number: u64, args: [u64; 5]) -> Result<[u64; 3], SysError> {
    let (r0, r1, r2): (u64, u64, u64);
    #[cfg(target_arch = "x86_64")]
    unsafe {
        core::arch::asm!(
            "int 0x80",
            inlateout("rax") number => r0,
            in("rdi") args[0],
            inlateout("rsi") args[1] => r1,
            inlateout("rdx") args[2] => r2,
            in("r10") args[3],
            in("r8") args[4],
            options(nostack)
        );
    }
    #[cfg(target_arch = "aarch64")]
    unsafe {
        core::arch::asm!(
            "svc #0",
            in("x8") number,
            inlateout("x0") args[0] => r0,
            inlateout("x1") args[1] => r1,
            inlateout("x2") args[2] => r2,
            in("x3") args[3],
            in("x4") args[4],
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
    env::return_input();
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

/// Fills `out` with random bytes that nobody can guess. Fails without a random source.
pub fn random(out: &mut [u8]) -> Result<(), SysError> {
    out.chunks_mut(MAX_RANDOM).try_for_each(|part| {
        call(SyscallNumber::Random, part.as_mut_ptr() as u64, part.len() as u64, 0).map(drop)
    })
}

/// Seconds since 1970 (UTC).
pub fn unix_time() -> u64 {
    syscall(SyscallNumber::TimeNs as u64, [0; 4]).map_or(0, |r| r[1])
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
    spawn_with_both(name, arg, cap, None)
}

/// Like [`spawn_with`]. The program also gets `inbox` (see `env::inbox`), which may be the
/// receiving side of an endpoint: only at its start can a program be given that.
pub fn spawn_with_both(name: &str, arg: u64, cap: Cap, inbox: Option<Cap>) -> Result<u64, SysError> {
    let inbox = inbox.map_or(0, |c| c.0);
    let args = [name.as_ptr() as u64, name.len() as u64, arg, cap.0, inbox];
    syscall5(SyscallNumber::Spawn as u64, args).map(|r| r[0])
}

/// Waits for a child to end and returns its status (see [`fault_class`]).
pub fn wait(pid: u64) -> Result<u64, SysError> {
    call(SyscallNumber::Wait, pid, 0, 0)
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
    /// Label of the capability it was sent with, or 0 (see [`Cap::label`]).
    pub label: u32,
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

    /// A capability to send here whose messages carry `label`. Needs the right to receive.
    pub fn label(self, label: u32) -> Result<Cap, SysError> {
        call(SyscallNumber::Label, self.0, label as u64, 0).map(Cap)
    }

    /// Also gives the receiver a copy of `attached`.
    pub fn send_with(self, data: &[u8], attached: Cap) -> Result<(), SysError> {
        let args = [self.0, data.as_ptr() as u64, data.len() as u64, attached.0];
        syscall(SyscallNumber::SendIpc as u64, args).map(drop)
    }

    /// Like [`Self::send_with`], but `WouldBlock` instead of waiting while the queue is full.
    pub fn try_send(self, data: &[u8]) -> Result<(), SysError> {
        self.try_send_with(data, Cap(0))
    }

    pub fn try_send_with(self, data: &[u8], attached: Cap) -> Result<(), SysError> {
        let args = [self.0, data.as_ptr() as u64, data.len() as u64, attached.0];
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
            sender: sender & 0xFFFF_FFFF,
            label: (sender >> 33) as u32,
        })
    }

    /// Maps shared memory. Other programs may change it at any time, hence atomics.
    pub fn map(self, writable: bool) -> Result<&'static [AtomicU64], SysError> {
        let (addr, bytes) = self.map_raw(writable)?;
        Ok(unsafe { core::slice::from_raw_parts(addr as *const AtomicU64, bytes / 8) })
    }

    /// Maps shared memory and returns its address and size.
    pub fn map_raw(self, writable: bool) -> Result<(*mut u8, usize), SysError> {
        let args = [self.0, writable as u64, 0, 0];
        let [addr, bytes, _] = syscall(SyscallNumber::MapShmem as u64, args)?;
        Ok((addr as *mut u8, bytes as usize))
    }

    /// `(width, height)` in pixels.
    pub fn screen_size(self) -> Result<(u32, u32), SysError> {
        let r = syscall(SyscallNumber::ScreenSize as u64, [self.0, 0, 0, 0])?;
        Ok((r[0] as u32, r[1] as u32))
    }

    /// Shows a changed part of the framebuffer.
    pub fn screen_flush(self, x: u32, y: u32, width: u32, height: u32) -> Result<(), SysError> {
        let pack = |a: u32, b: u32| (a as u64) << 32 | b as u64;
        call(SyscallNumber::ScreenFlush, self.0, pack(x, y), pack(width, height)).map(drop)
    }

    /// Sends an Ethernet frame through a network device.
    pub fn send_frame(self, frame: &[u8]) -> Result<(), SysError> {
        call(SyscallNumber::NetSend, self.0, frame.as_ptr() as u64, frame.len() as u64).map(drop)
    }

    /// Plays [`SOUND_PART`] bytes on a sound device, or turns it off if there are none.
    pub fn play_sound(self, part: &[u8]) -> Result<(), SysError> {
        call(SyscallNumber::SoundPlay, self.0, part.as_ptr() as u64, part.len() as u64).map(drop)
    }

    /// Sends received frames to `endpoint` (see `notice::FRAMES`). Returns the MAC address.
    pub fn listen_to_network(self, endpoint: Cap) -> Result<[u8; 6], SysError> {
        let mac = call(SyscallNumber::NetListen, self.0, endpoint.0, 0)?.to_le_bytes();
        Ok([mac[0], mac[1], mac[2], mac[3], mac[4], mac[5]])
    }

    /// Sends keyboard and mouse input to `endpoint` (see `notice::INPUT`).
    pub fn listen_to_input(self, endpoint: Cap) -> Result<(), SysError> {
        call(SyscallNumber::InputListen, self.0, endpoint.0, 0).map(drop)
    }
}

/// Puts data into new shared memory, which others can only read.
pub fn share(data: &[u8]) -> Result<Cap, SysError> {
    let memory = shared_memory(data.len().max(1))?;
    let filled = memory.map_raw(true).and_then(|(at, _)| {
        unsafe { core::ptr::copy_nonoverlapping(data.as_ptr(), at, data.len()) };
        unsafe { unmap(at)? };
        memory.restrict(Rights::READ)
    });
    memory.close()?;
    filled
}

/// The first `len` bytes of shared memory; `None` if it is smaller.
pub fn read_shared(memory: Cap, len: usize) -> Option<alloc::vec::Vec<u8>> {
    let (at, size) = memory.map_raw(false).ok()?;
    let mut data = None;
    if len <= size {
        let mut copy = alloc::vec![0; len];
        unsafe { core::ptr::copy_nonoverlapping(at, copy.as_mut_ptr(), len) };
        data = Some(copy);
    }
    unsafe { unmap(at) }.ok()?;
    data
}

/// Removes a mapping made with [`Cap::map_raw`].
///
/// # Safety
/// Nothing may use that memory any more.
pub unsafe fn unmap(address: *mut u8) -> Result<(), SysError> {
    call(SyscallNumber::UnmapShmem, address as u64, 0, 0).map(drop)
}

/// Announces the end of every child on `endpoint` from now on (see `notice::ENDED`).
pub fn watch_children(endpoint: Cap) -> Result<(), SysError> {
    call(SyscallNumber::WatchChildren, endpoint.0, 0, 0).map(drop)
}

/// Whether `pid` was started by `ancestor`, directly or through others.
pub fn descends(mut pid: u64, ancestor: u64) -> bool {
    let Ok(all) = processes() else { return false };
    // A chain cannot be longer than the list.
    for _ in 0..all.len() {
        match all.iter().find(|p| p.pid as u64 == pid) {
            Some(p) if p.parent as u64 == ancestor => return true,
            Some(p) => pid = p.parent as u64,
            None => return false,
        }
    }
    false
}

/// If `message` came from the kernel and says that a child ended: its pid and status.
pub fn ended_child(sender: u64, message: &[u8]) -> Option<(u64, u64)> {
    let ended = sender == 0 && message.len() == 16 && message[0] == notice::ENDED;
    ended.then(|| {
        let pid = u32::from_le_bytes(message[4..8].try_into().expect("4 bytes"));
        let status = u64::from_le_bytes(message[8..].try_into().expect("8 bytes"));
        (pid as u64, status)
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wait {
    Forever,
    /// Fail with `TimedOut` at once if nothing is there.
    Never,
    Ms(u64),
}

/// Takes a message from `first` or, if it has none, from `second`. Also returns whether
/// it came from the second. `Closed` once both are.
pub fn receive_any(
    first: Cap,
    second: Cap,
    buf: &mut [u8],
    wait: Wait,
) -> Result<(Received, bool), SysError> {
    let timeout = match wait {
        Wait::Forever => 0,
        Wait::Never => 1,
        Wait::Ms(ms) => ms.max(1).saturating_mul(1_000_000),
    };
    let args = [first.0, second.0, buf.as_mut_ptr() as u64, buf.len() as u64, timeout];
    let [len, cap, sender] = syscall5(SyscallNumber::RecvAny as u64, args)?;
    let received = Received {
        len: len as usize,
        cap: (cap != 0).then_some(Cap(cap)),
        sender: sender & 0xFFFF_FFFF,
        label: (sender >> 33) as u32,
    };
    Ok((received, sender >> 32 & 1 != 0))
}

/// The raw disk, addressed in [`DISK_BLOCK`]-byte blocks.
impl Cap {
    pub fn disk_blocks(self) -> Result<u64, SysError> {
        call(SyscallNumber::DiskSize, self.0, 0, 0)
    }

    /// Its size in sectors of 512 bytes: the last block may not be a whole one.
    pub fn disk_sectors(self) -> Result<u64, SysError> {
        syscall(SyscallNumber::DiskSize as u64, [self.0, 0, 0, 0]).map(|r| r[1])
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

/// Ends a child, or a program started by one. Its status is [`STATUS_KILLED`].
pub fn kill(pid: u64) -> Result<(), SysError> {
    call(SyscallNumber::Kill, pid, 0, 0).map(drop)
}

/// The same, with everything that it has started.
pub fn kill_all(pid: u64) -> Result<(), SysError> {
    call(SyscallNumber::Kill, pid, 1, 0).map(drop)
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

/// Turns the computer off or starts it anew, at once. Returns if it cannot.
pub fn power(right: Cap, restart: bool) -> SysError {
    call(SyscallNumber::Power, right.0, restart as u64, 0).err().unwrap_or(SysError::Unsupported)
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
        extern "C" fn _start(arg: u64, cap: u64, inbox: u64) -> ! {
            let main: fn(u64) -> u32 = $main;
            $crate::exit(main($crate::env::start(arg, cap, inbox)))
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
