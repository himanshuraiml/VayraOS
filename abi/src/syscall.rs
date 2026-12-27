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
    /// `(endpoint, ptr, len)` -> `(message_len, cap_or_0, sender_pid)`. Blocks while empty.
    RecvIpc = 6,
    /// `(shared_memory, writable)` -> `(address, bytes)`.
    MapShmem = 7,
    /// `(name_ptr, name_len, arg, cap_or_0)` -> pid. The new task starts with `arg` in `x0`
    /// and its own copy of the capability in `x1`.
    Spawn = 8,
    /// `(pid)` -> exit status of a direct child (see [`fault_class`]).
    Wait = 9,
    GetPid = 10,
    /// `(bytes)` -> address of new zeroed read/write memory, at most [`MAX_MAP`] per call.
    /// Consecutive calls return adjacent memory.
    MapMem = 11,
    /// Nanoseconds since boot.
    TimeNs = 12,
    /// Free physical memory in bytes.
    MemFree = 13,
    /// -> endpoint capability that can send (`WRITE`) and receive (`READ`).
    EndpointCreate = 14,
    /// `(bytes)` -> capability for zeroed shared memory, at most [`MAX_MAP`].
    ShmCreate = 15,
    /// `(cap, rights_mask)` -> new capability with at most those rights.
    CapDerive = 16,
    /// `(cap)`
    CapClose = 17,
    /// -> number of CPUs running.
    CpuCount = 18,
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
            _ => None,
        }
    }
}

/// Largest message; use shared memory for more.
pub const MAX_MESSAGE: usize = 256;
/// Largest single memory request, so one call never holds up other CPUs for long.
pub const MAX_MAP: u64 = 4 << 20;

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
            _ => Self::Invalid,
        })
    }
}

/// Set in a `Wait` status when the kernel killed the task for a CPU fault.
pub const STATUS_FAULT: u64 = 1 << 32;

/// The ARM exception class that killed the task, or `None` for a normal exit.
pub const fn fault_class(status: u64) -> Option<u64> {
    if status & STATUS_FAULT != 0 {
        Some(status & 0x3F)
    } else {
        None
    }
}

/// User address-space layout (one 1 GiB region, identical for every process).
pub mod layout {
    pub const USER_BASE: u64 = 0x40_0000_0000;
    pub const USER_END: u64 = USER_BASE + 0x4000_0000;
    /// Programs are linked and loaded in `[IMAGE_BASE, HEAP_BASE)`.
    pub const IMAGE_BASE: u64 = USER_BASE + 0x1_0000;
    pub const HEAP_BASE: u64 = USER_BASE + 0x1000_0000;
    pub const HEAP_END: u64 = USER_BASE + 0x3000_0000;
    /// Grows down; the page below it is never mapped.
    pub const STACK_TOP: u64 = USER_BASE + 0x3800_0000;
    pub const STACK_SIZE: u64 = 64 * 1024;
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
        assert_eq!(SyscallNumber::from_raw(18), Some(SyscallNumber::CpuCount));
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
        ] {
            assert_eq!(SysError::decode(e as u64), Err(e));
        }
        assert_eq!(SysError::decode(STATUS_FAULT | 0x24), Ok(STATUS_FAULT | 0x24));
        assert_eq!(fault_class(STATUS_FAULT | 0x24), Some(0x24));
        assert_eq!(fault_class(7), None);
    }
}
