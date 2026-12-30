//! Everything that depends on the kind of computer. Each folder has the same modules and
//! functions, so the rest of the kernel does not know which one it uses:
//! - `aarch64`: 64-bit ARM, today QEMU's `virt` machine
//! - `x86_64`: PCs with an Intel or AMD processor, started through UEFI

#[cfg(target_arch = "aarch64")]
mod aarch64;
#[cfg(target_arch = "aarch64")]
pub use aarch64::*;

#[cfg(target_arch = "x86_64")]
mod x86_64;
#[cfg(target_arch = "x86_64")]
pub use x86_64::*;

mod user_memory;

/// What one CPU can ask of another.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Signal {
    /// Look for work.
    Reschedule,
    /// Stop for good (kernel panic).
    Halt,
}

/// What `start_devices` found.
#[derive(Default)]
pub struct Devices {
    /// The disk for files.
    pub files: Option<blk::Disk>,
    /// Sector range `(first, count)` of the files partition when `files` is a whole drive.
    pub files_part: Option<(u64, u64)>,
    /// Sector ranges `(first, count)` for the `(running, other)` system copies on that drive.
    pub system_parts: Option<[(u64, u64); 2]>,
    /// One with the desktop state of the first version; only read.
    pub old_state: Option<blk::Disk>,
    pub display: Option<gpu::Display>,
    pub network: Option<net::Receiver>,
    /// The events of keyboard and mouse, for `proc::wait_devices`.
    pub input_events: u64,
    pub has_sound: bool,
    /// Whole drives with their names, for an installation. Only if none of them is in use.
    pub drives: alloc::vec::Vec<(alloc::string::String, blk::Disk)>,
    /// Memory with what an installation needs (see `new_os_hal::system::package`).
    pub package: Option<(usize, usize)>,
}
