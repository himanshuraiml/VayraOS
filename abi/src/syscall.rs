//! Canonical `SVC #0` syscall ABI shared between the VayraOS microkernel and EL0 tasks.
//!
//! Number in `x8`, arguments in `x0..x3`, results in `x0..x2`. Results at or above
//! [`SysError::MIN_RAW`] are errors.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u64)]
pub enum SyscallNumber {
    /// `(ptr, len)` -> bytes written to the system log.
    Write = 1,
    /// `(code)`; only the low 32 bits are kept.
    Exit = 2,
    Yield = 3,
    /// `(duration_ns)`
    SleepNs = 4,
    /// `(endpoint, ptr, len, cap_or_0)`: queues a message of up to [`MAX_MESSAGE`] bytes,
    /// optionally handing over a copy of a capability. Blocks while the queue is full.
    SendIpc = 5,
    /// `(endpoint, ptr, len, timeout_ns)` -> `(message_len, cap_or_0, sender_pid)`.
    /// Bits 33 and up of the sender hold the label of the capability it used (see
    /// [`Self::Label`]), or 0.
    /// Blocks while empty; a timeout of 0 means forever.
    RecvIpc = 6,
    /// `(shared_memory, writable)` -> `(address, bytes)`.
    MapShmem = 7,
    /// `(name_ptr, name_len, arg, cap_or_0, cap_or_0)` -> pid. The new task starts with `arg`
    /// in `x0` and its own copies of the capabilities in `x1` and `x2`.
    Spawn = 8,
    /// `(pid)` -> exit status of a direct child (see [`fault_class`]).
    Wait = 9,
    GetPid = 10,
    /// `(bytes, address_or_0)` -> address of new zeroed read/write memory, at most [`MAX_MAP`]
    /// per call. Consecutive calls without an address return adjacent memory; an address must
    /// be one that was given back with [`Self::UnmapMem`].
    MapMem = 11,
    /// -> `(nanoseconds since boot, seconds since 1970)`.
    TimeNs = 12,
    /// -> `(free, total)` physical memory in bytes.
    MemFree = 13,
    /// -> endpoint capability that can send (`WRITE`) and receive (`READ`).
    EndpointCreate = 14,
    /// `(bytes)` -> capability for zeroed shared memory, at most [`MAX_SHARED`].
    ShmCreate = 15,
    /// `(cap, rights_mask)` -> new capability with at most those rights.
    CapDerive = 16,
    /// `(cap)`
    CapClose = 17,
    /// -> number of CPUs running.
    CpuCount = 18,
    /// Like [`Self::SendIpc`], but fails with [`SysError::WouldBlock`] when the queue is
    /// full, so a server cannot be held up by its clients.
    TrySend = 19,
    /// `(pid, all)`: ends a child, or a child's child and so on. It reports [`STATUS_KILLED`].
    /// If `all` is not 0, what it has started ends, too.
    Kill = 20,
    /// `(ptr, len)` -> number of [`ProcInfo`] records written.
    ProcList = 21,
    /// `(disk)` -> size in whole [`DISK_BLOCK`]-byte blocks, and in sectors of 512 bytes. If
    /// there are more sectors than in the blocks, they are a last, shorter block.
    DiskSize = 22,
    /// `(disk, block, ptr, count)`, at most [`MAX_DISK_RUN`] blocks.
    DiskRead = 23,
    /// `(disk, block, ptr, count)`. Durable only after [`Self::DiskFlush`].
    DiskWrite = 24,
    /// `(disk)`: returns once all earlier writes would survive a power cut.
    DiskFlush = 25,
    /// `(address)`: removes shared memory mapped with [`Self::MapShmem`].
    UnmapShmem = 26,
    /// `(first, second, ptr, len, timeout_ns)`: like [`Self::RecvIpc`] on two endpoints,
    /// the first one preferred. Bit 32 of the sender is set for the second. A timeout
    /// below 1000 only looks whether something is there.
    RecvAny = 27,
    /// `(endpoint)`, with the right to send and receive: from now on ended children need no [`Self::Wait`]; each is announced
    /// there with a [`notice::ENDED`] message.
    WatchChildren = 28,
    /// `(screen)` -> `(width, height)` in pixels.
    ScreenSize = 29,
    /// `(screen, x << 32 | y, width << 32 | height)`: shows a changed part of the
    /// framebuffer. Returns before it is done.
    ScreenFlush = 30,
    /// `(screen, endpoint)`, the latter with both rights: sends keyboard and mouse input there as [`notice::INPUT`].
    InputListen = 31,
    /// `(endpoint, label)` -> new capability that can send to it. Messages sent with it
    /// carry the label (1 to [`MAX_LABEL`]), so the receiver knows what it allowed. Needs
    /// the right to receive.
    Label = 32,
    /// `(ptr, len)`: fills at most [`MAX_RANDOM`] bytes with random data for cryptography.
    Random = 33,
    /// `(network, ptr, len)`: sends one Ethernet frame. `WouldBlock` if the device is busy.
    NetSend = 34,
    /// `(network, endpoint)` -> MAC address in the low 48 bits. Received frames go to the
    /// endpoint from now on, as [`notice::FRAMES`].
    NetListen = 35,
    /// `(sound, ptr, len)`: plays [`SOUND_PART`] bytes after those before them. `WouldBlock`
    /// while the device has enough. A length of 0 turns it off, or fails with `WouldBlock`
    /// while it still plays.
    SoundPlay = 36,
    /// `(address, bytes)`: gives back whole pages from [`Self::MapMem`], at most [`MAX_MAP`]
    /// per call.
    UnmapMem = 37,
    /// `(entry, stack_top, arg, thread_register)` -> number of a new thread, which shares
    /// everything with the program and starts at `entry` with `arg` in `x0`. The program ends
    /// with its first thread, or when any thread calls [`Self::Exit`] or crashes.
    ThreadSpawn = 38,
    /// `(address_or_0)`: ends this thread, but not the first one. Once its stack is not used
    /// any more, sets the `u32` at the address to 1 and wakes who waits for it.
    ThreadExit = 39,
    /// `(address, expected, timeout_ns)`: waits for [`Self::FutexWake`] if the `u32` there has
    /// the expected value. Returns once it has another one; a timeout of 0 means forever.
    FutexWait = 40,
    /// `(address, count)`: lets at most `count` waiting threads of this program look again.
    FutexWake = 41,
    /// `(power, 0 = off or 1 = restart)`: at once, so everything must have been saved. Only
    /// returns if the computer cannot do it.
    Power = 42,
}

impl SyscallNumber {
    pub const fn from_raw(raw: u64) -> Option<Self> {
        match raw {
            1 => Some(Self::Write),
            2 => Some(Self::Exit),
            3 => Some(Self::Yield),
            4 => Some(Self::SleepNs),
            5 => Some(Self::SendIpc),
            6 => Some(Self::RecvIpc),
            7 => Some(Self::MapShmem),
            8 => Some(Self::Spawn),
            9 => Some(Self::Wait),
            10 => Some(Self::GetPid),
            11 => Some(Self::MapMem),
            12 => Some(Self::TimeNs),
            13 => Some(Self::MemFree),
            14 => Some(Self::EndpointCreate),
            15 => Some(Self::ShmCreate),
            16 => Some(Self::CapDerive),
            17 => Some(Self::CapClose),
            18 => Some(Self::CpuCount),
            19 => Some(Self::TrySend),
            20 => Some(Self::Kill),
            21 => Some(Self::ProcList),
            22 => Some(Self::DiskSize),
            23 => Some(Self::DiskRead),
            24 => Some(Self::DiskWrite),
            25 => Some(Self::DiskFlush),
            26 => Some(Self::UnmapShmem),
            27 => Some(Self::RecvAny),
            28 => Some(Self::WatchChildren),
            29 => Some(Self::ScreenSize),
            30 => Some(Self::ScreenFlush),
            31 => Some(Self::InputListen),
            32 => Some(Self::Label),
            33 => Some(Self::Random),
            34 => Some(Self::NetSend),
            35 => Some(Self::NetListen),
            36 => Some(Self::SoundPlay),
            37 => Some(Self::UnmapMem),
            38 => Some(Self::ThreadSpawn),
            39 => Some(Self::ThreadExit),
            40 => Some(Self::FutexWait),
            41 => Some(Self::FutexWake),
            42 => Some(Self::Power),
            _ => None,
        }
    }
}

/// Largest message: one disk block plus room for a header and a path.
pub const MAX_MESSAGE: usize = 4096 + 1024;
pub const MAX_LABEL: u64 = (1 << 30) - 1; // Shifted by 33 it must not look like an error.
pub const MAX_RANDOM: usize = 64;
/// Largest Ethernet frame, without checksum.
pub const MAX_FRAME: usize = 1514;
/// 20 ms of sound: 48 kHz, left and right, 16 bits each.
pub const SOUND_PART: usize = 960 * 4;
pub const DISK_BLOCK: usize = 4096;
/// Threads of one program, with the first.
pub const MAX_THREADS: usize = 16;
pub const MAX_DISK_RUN: usize = 16;
/// Largest single memory request, so one call never holds up other CPUs for long.
pub const MAX_MAP: u64 = 4 << 20;
/// Largest shared memory. A window as large as the screen has to fit: 2560 x 1600.
pub const MAX_SHARED: u64 = 16 << 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u64)]
pub enum SysError {
    Invalid = u64::MAX,
    /// A pointer argument was not valid user memory.
    Fault = u64::MAX - 1,
    NoMemory = u64::MAX - 2,
    NotFound = u64::MAX - 3,
    Unsupported = u64::MAX - 4,
    /// Nobody is left at the other end of the endpoint.
    Closed = u64::MAX - 5,
    /// The capability is missing, or lacks the needed right.
    Denied = u64::MAX - 6,
    TimedOut = u64::MAX - 7,
    WouldBlock = u64::MAX - 8,
    /// The disk reported an error.
    Io = u64::MAX - 9,
}

impl SysError {
    pub const MIN_RAW: u64 = u64::MAX - 15;

    /// Splits a raw `x0` result into success or error.
    pub const fn decode(raw: u64) -> Result<u64, Self> {
        if raw < Self::MIN_RAW {
            return Ok(raw);
        }
        Err(match u64::MAX - raw {
            1 => Self::Fault,
            2 => Self::NoMemory,
            3 => Self::NotFound,
            4 => Self::Unsupported,
            5 => Self::Closed,
            6 => Self::Denied,
            7 => Self::TimedOut,
            8 => Self::WouldBlock,
            9 => Self::Io,
            _ => Self::Invalid,
        })
    }
}

/// Set in a `Wait` status when the kernel killed the task for a CPU fault.
pub const STATUS_FAULT: u64 = 1 << 32;

/// The `Wait` status of a task ended by [`SyscallNumber::Kill`].
pub const STATUS_KILLED: u64 = 1 << 33;

pub const NAME_LEN: usize = 16;

/// One running program, as reported by [`SyscallNumber::ProcList`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[repr(C)]
pub struct ProcInfo {
    pub pid: u32,
    pub parent: u32,
    /// Memory held, in KiB (shared memory not included).
    pub memory_kib: u32,
    /// 1 = running or ready, 0 = waiting for something.
    pub active: u32,
    pub name: [u8; NAME_LEN],
}

/// Messages from the kernel. Their sender is 0, which no program can have.
pub mod notice {
    /// Three zero bytes, pid (`u32`), status (`u64`).
    pub const ENDED: u8 = 1;
    /// Seven zero bytes, then events of 8 bytes: type and code (`u16`), value (`u32`),
    /// as defined by Linux evdev. Absolute positions go from 0 to 32767.
    pub const INPUT: u8 = 2;
    /// Seven zero bytes, then for each frame its length (`u16`) and content.
    pub const FRAMES: u8 = 3;
}

/// Messages understood by the console endpoint. The first byte selects the operation.
pub mod console {
    /// The rest is text to show.
    pub const WRITE: u8 = 1;
    /// The attached endpoint receives one line including its newline, or an empty
    /// message for end of input (Ctrl-D).
    pub const READ: u8 = 2;
    /// Like `READ`, but what is typed is not shown or remembered.
    /// A text that follows is shown once nothing typed is shown any more.
    pub const READ_SECRET: u8 = 4;
    /// Followed by pids (`u32`, little endian): started by the sender, to end on Ctrl-C.
    /// Those that others have named before are ended if none of these runs any more.
    pub const FOREGROUND: u8 = 3;
    /// Attached: where to send an empty message, once, when Ctrl-C finds nothing to end.
    pub const INTERRUPT: u8 = 5;
    /// Like `READ`, with Tab for completions: then the answer is the text before the cursor,
    /// a tab, and the text after it. Followed by one of these, and text to insert.
    pub const EDIT: u8 = 6;
    /// Start with an empty line.
    pub const EDIT_NEW: u8 = 0;
    /// Go on with the line from before.
    pub const EDIT_INSERT: u8 = 1;
    /// Go on with it, but show it again: something else was printed.
    pub const EDIT_REDRAW: u8 = 2;
}

/// Messages found in a program's startup endpoint. The first byte says what it is.
pub mod startup {
    /// Value of `arg` when the startup capability is such an endpoint.
    pub const ARG: u64 = u64::MAX;
    /// Working directory and arguments, each followed by a zero byte. Attached, if there
    /// is one: the console endpoint.
    pub const ARGS: u8 = 1;
    /// Attached: the console endpoint.
    pub const CONSOLE: u8 = 2;
    /// Attached: the filesystem server.
    pub const FILES: u8 = 3;
    /// Attached: the raw disk.
    pub const DISK: u8 = 4;
    /// Attached: where a server announces that it is ready.
    pub const READY: u8 = 5;
    /// Followed by a path: write output to this file.
    pub const OUTPUT: u8 = 6;
    /// Attached: the right to show pixels and receive input.
    pub const SCREEN: u8 = 7;
    /// Attached: the framebuffer, 4 bytes per pixel (blue, green, red, unused).
    pub const FRAMEBUFFER: u8 = 8;
    /// Attached: the window server.
    pub const WINDOWS: u8 = 9;
    /// Followed by the newest sector of an old desktop state disk.
    pub const OLD_STATE: u8 = 10;
    /// Attached: the raw network device.
    pub const NETWORK_DEVICE: u8 = 11;
    /// Attached: the network server.
    pub const NETWORK: u8 = 12;
    /// Followed by the options given to the kernel, such as `tz=330`.
    pub const OPTIONS: u8 = 13;
    /// Attached: the server for the link to the user's other device.
    pub const LINK: u8 = 14;
    /// Followed by a length (`u32`). Attached: shared memory with what the app was doing on
    /// the other device.
    pub const STATE: u8 = 15;
    /// Attached: the raw sound device.
    pub const SOUND_DEVICE: u8 = 16;
    /// Attached: the sound server.
    pub const SOUND: u8 = 17;
    /// Attached: memory with the fonts (see [`super::fonts`]).
    pub const FONTS: u8 = 18;
    /// Followed by `NAME=value`, each with a zero byte at the end.
    pub const VARIABLES: u8 = 19;
    /// Followed by a path: read input from this file.
    pub const INPUT: u8 = 20;
    /// Attached: output goes there in messages, to the program on the other side of a pipe.
    pub const PIPE: u8 = 21;
    /// Attached: who looks after the servers.
    pub const SERVICES: u8 = 22;
    /// Attached: the right to turn the computer off.
    pub const POWER: u8 = 23;
    /// Followed by the name of a drive. Attached: the whole drive, for an installation.
    pub const DRIVE: u8 = 24;
    /// Attached: memory with what an installation needs.
    pub const PACKAGE: u8 = 25;
    /// Attached: memory that the filesystem server leaves to the next one.
    pub const KEPT: u8 = 26;
    /// Followed by the beginning of the input, which another program has read but not used.
    /// Attached: where to send what is left of the input that was read, at the end.
    pub const INPUT_REST: u8 = 27;
    /// Attached: the partition holding the running copy of the system (only `init` and `sysd`).
    pub const SYSTEM_CURRENT: u8 = 28;
    /// Attached: the partition holding the other copy of the system (only `init` and `sysd`).
    pub const SYSTEM_OTHER: u8 = 29;
    /// Attached: the system update server, with the right to query and install updates.
    pub const SYSTEM: u8 = 30;
    /// Attached: the update download server (`init`, `wm`, and a restricted label for Settings).
    pub const UPDATES: u8 = 31;
}

/// The memory with the fonts and pictures: for each file its place and length (`u32`), then the files.
pub mod fonts {
    pub const SANS: usize = 0;
    pub const SANS_BOLD: usize = 1;
    pub const MONO: usize = 2;
    /// Has most letters that the others lack.
    pub const FALLBACK: usize = 3;
    pub const DEVANAGARI: usize = 4;
    pub const COUNT: usize = 5;
    /// After the fonts: icons, cursors and wallpapers, made by `scripts/bake_kit`.
    pub const KIT: usize = 5;
}

/// The ARM exception class that killed the task, or `None` for a normal exit.
pub const fn fault_class(status: u64) -> Option<u64> {
    if status & STATUS_FAULT != 0 {
        Some(status & 0x3F)
    } else {
        None
    }
}

/// User address-space layout (one region of 16 GiB, identical for every process).
pub mod layout {
    pub const USER_BASE: u64 = 0x40_0000_0000;
    pub const USER_END: u64 = USER_BASE + 0x4_0000_0000;
    /// Programs are linked and loaded in `[IMAGE_BASE, HEAP_BASE)`.
    pub const IMAGE_BASE: u64 = USER_BASE + 0x1_0000;
    pub const HEAP_BASE: u64 = USER_BASE + 0x1000_0000;
    pub const HEAP_END: u64 = USER_BASE + 0x3_8000_0000;
    /// Shared memory is mapped in `[HEAP_END, SHARED_END)`.
    pub const SHARED_END: u64 = USER_BASE + 0x3_F700_0000;
    /// Grows down; the page below it is never mapped.
    pub const STACK_TOP: u64 = USER_BASE + 0x3_F800_0000;
    /// Unless the program file asks for more, up to the most.
    pub const STACK_SIZE: u64 = 64 * 1024;
    pub const MAX_STACK_SIZE: u64 = 2 * 1024 * 1024;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn syscall_numbers_round_trip() {
        for raw in 0..100 {
            if let Some(n) = SyscallNumber::from_raw(raw) {
                assert_eq!(n as u64, raw);
            }
        }
        assert_eq!(SyscallNumber::from_raw(31), Some(SyscallNumber::InputListen));
        assert_eq!(SyscallNumber::from_raw(0), None);
        assert_eq!(SyscallNumber::from_raw(99), None);
    }

    #[test]
    fn errors_round_trip_and_never_look_like_success() {
        for e in [
            SysError::Invalid,
            SysError::Fault,
            SysError::NoMemory,
            SysError::NotFound,
            SysError::Unsupported,
            SysError::Closed,
            SysError::Denied,
            SysError::TimedOut,
            SysError::WouldBlock,
            SysError::Io,
        ] {
            assert_eq!(SysError::decode(e as u64), Err(e));
        }
        assert_eq!(SysError::decode(STATUS_FAULT | 0x24), Ok(STATUS_FAULT | 0x24));
        assert_eq!(fault_class(STATUS_FAULT | 0x24), Some(0x24));
        assert_eq!(fault_class(7), None);
    }
}
