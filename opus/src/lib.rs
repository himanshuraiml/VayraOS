//! Decodes Opus sound with libopus (BSD licence, in `libopus/`, unchanged, without what
//! makes such sound). It gets packets and gives samples. What it reads is not trusted: on
//! VayraOS it runs in a program that can do nothing else.
#![cfg_attr(not(test), no_std)]

extern crate alloc;
// Only the C code calls it.
extern crate vayra_clib;

use alloc::vec::Vec;
use core::ffi::{c_int, c_void};

pub const RATE: u32 = 48_000;
/// Of one packet: 120 ms.
pub const MAX_PAIRS: usize = RATE as usize * 120 / 1000;
const MAX_CHANNELS: usize = 8;

pub type Pair = [i16; 2];

extern "C" {
    fn vo_open(channels: c_int, streams: c_int, coupled: c_int, mapping: *const u8, gain: c_int) -> *mut c_void;
    fn vo_close(d: *mut c_void);
    fn vo_restart(d: *mut c_void);
    fn vo_read(d: *mut c_void, packet: *const u8, len: c_int, out: *mut i16, most: c_int) -> c_int;
}

pub struct Decoder {
    inner: *mut c_void,
    channels: usize,
    samples: Vec<i16>,
}

impl Decoder {
    /// `head`: the first packet of an OGG file, or what a WebM file says about its sound.
    pub fn new(head: &[u8]) -> Option<Self> {
        let rest = head.strip_prefix(b"OpusHead")?;
        let [version, channels, _, _, _, _, _, _, g0, g1, family, more @ ..] = rest else { return None };
        let count = *channels as usize;
        if version >> 4 != 0 || !(1..=MAX_CHANNELS).contains(&count) {
            return None;
        }
        // How many streams it has, how many of these have two channels, and which is which.
        let (streams, coupled, mapping) = match (family, more) {
            (0, _) if count <= 2 => (1, count as u8 - 1, &[0, 1][..count]),
            (1, [streams, coupled, mapping @ ..]) => (*streams, *coupled, mapping.get(..count)?),
            _ => return None,
        };
        let gain = i16::from_le_bytes([*g0, *g1]);
        // It checks these numbers itself.
        let inner = unsafe { vo_open(count as c_int, streams as c_int, coupled as c_int, mapping.as_ptr(), gain as c_int) };
        (!inner.is_null()).then(|| Self { inner, channels: count, samples: alloc::vec![0; MAX_PAIRS * count] })
    }

    /// The next packet does not follow on the last one.
    pub fn restart(&mut self) {
        unsafe { vo_restart(self.inner) };
    }

    /// Adds what is in a packet. Damaged ones give nothing.
    pub fn read(&mut self, packet: &[u8], out: &mut Vec<Pair>) {
        let Ok(len) = c_int::try_from(packet.len()) else { return };
        if len == 0 {
            return;
        }
        let made = unsafe { vo_read(self.inner, packet.as_ptr(), len, self.samples.as_mut_ptr(), MAX_PAIRS as c_int) };
        let made = usize::try_from(made).unwrap_or(0).min(MAX_PAIRS);
        let frames = self.samples[..made * self.channels].chunks_exact(self.channels);
        // Three, and five or more, have one in the middle, as in Vorbis.
        let has_middle = self.channels == 3 || self.channels > 4;
        let right = if has_middle { 2 } else { 1.min(self.channels - 1) };
        out.extend(frames.map(|f| {
            let middle = if has_middle { f[1] as i32 * 7 / 10 } else { 0 };
            [0, right].map(|c| (f[c] as i32 + middle).clamp(i16::MIN as i32, i16::MAX as i32) as i16)
        }));
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        unsafe { vo_close(self.inner) };
    }
}

#[cfg(test)]
mod tests;
