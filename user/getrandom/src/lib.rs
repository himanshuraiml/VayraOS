//! Stands in for the `getrandom` crate, which other crates use. Theirs would ask Linux when
//! programs are built for a PC (see `kernel/build.rs`); this one always asks VayraOS.

#![no_std]

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Error(());

impl Error {
    pub const UNSUPPORTED: Self = Self(());
}

impl core::fmt::Display for Error {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("there are no random numbers")
    }
}

extern "Rust" {
    /// In `user/src/tls.rs`.
    fn vayra_random(out: &mut [u8]) -> bool;
}

/// Fills `out`, or fails and leaves it unusable.
pub fn getrandom(out: &mut [u8]) -> Result<(), Error> {
    if unsafe { vayra_random(out) } {
        Ok(())
    } else {
        Err(Error::UNSUPPORTED)
    }
}
