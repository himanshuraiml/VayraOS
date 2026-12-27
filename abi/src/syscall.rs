//! Canonical `SVC #0` syscall ABI shared between the VayraOS microkernel and EL0 tasks.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u64)]
pub enum SyscallNumber {
    Write = 1,
    Exit = 2,
    Yield = 3,
    SleepNs = 4,
    SendIpc = 5,
    RecvIpc = 6,
    MapShmem = 7,
    Spawn = 8,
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
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_known_and_rejects_unknown_syscalls() {
        assert_eq!(SyscallNumber::from_raw(1), Some(SyscallNumber::Write));
        assert_eq!(SyscallNumber::from_raw(5), Some(SyscallNumber::SendIpc));
        assert_eq!(SyscallNumber::from_raw(8), Some(SyscallNumber::Spawn));
        assert_eq!(SyscallNumber::from_raw(99), None);
    }
}
