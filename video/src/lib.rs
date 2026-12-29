//! Decodes the pictures of videos: AV1 with dav1d, VP8 and VP9 with libvpx (both BSD licence, in
//! `dav1d/` and `libvpx/`, unchanged), H.264 and H.265 with `rust_h264` and `rust_h265` (MIT
//! licence; can be left out, see `docs/CODECS.md`). They get packets and give pictures; taking a file
//! apart is not done here. What they read is not trusted: on VayraOS they run in a program that
//! can do nothing else.
#![cfg_attr(not(test), no_std)]

extern crate alloc;
// Only the C code calls it.
extern crate vayra_clib;

use alloc::vec::Vec;
use core::ffi::{c_int, c_void};
use core::marker::PhantomData;

mod colour;
#[cfg(any(feature = "h264", feature = "h265"))]
mod units;

/// Pixels of the largest picture: more than "4K" has.
pub const MAX_PIXELS: u32 = 4096 * 2304;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Codec {
    Av1,
    Vp8,
    Vp9,
    /// Packets are "byte streams" (Annex B), each with one whole picture.
    H264,
    H265,
}

impl Codec {
    /// Whether this system was built with it.
    pub fn is_here(self) -> bool {
        match self {
            Codec::Av1 | Codec::Vp8 | Codec::Vp9 => true,
            Codec::H264 => cfg!(feature = "h264"),
            Codec::H265 => cfg!(feature = "h265"),
        }
    }
}

/// The packet is damaged or not supported; a later one may be fine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Damaged;

/// As in `c/movie.h`.
#[repr(C)]
struct Raw {
    planes: [*const u8; 3],
    strides: [isize; 3],
    width: i32,
    height: i32,
    depth: i32,
    half_x: i32,
    half_y: i32,
    matrix: i32,
    full: i32,
}

extern "C" {
    fn va_open(most: u32) -> *mut c_void;
    fn va_close(c: *mut c_void);
    fn va_new() -> *mut c_void;
    fn va_drop(m: *mut c_void);
    fn va_put(m: *mut c_void, packet: *const u8, len: usize) -> c_int;
    fn va_next(c: *mut c_void, m: *mut c_void, to: *mut Raw) -> c_int;
    fn vv_open(kind: c_int, most: u32) -> *mut c_void;
    fn vv_close(m: *mut c_void);
    fn vv_put(m: *mut c_void, packet: *const u8, len: usize) -> c_int;
    fn vv_next(m: *mut c_void, to: *mut Raw) -> c_int;
}

enum Inner {
    Av1(*mut c_void, *mut c_void),
    Vpx(*mut c_void),
    #[cfg(any(feature = "h264", feature = "h265"))]
    Units(units::Units),
}

pub struct Decoder(Inner);

impl Decoder {
    /// `None` if there is not enough memory, or it was left out.
    pub fn new(codec: Codec) -> Option<Self> {
        let inner = unsafe {
            match codec {
                Codec::Av1 => {
                    let decoder = va_open(MAX_PIXELS);
                    if decoder.is_null() {
                        return None;
                    }
                    let movie = va_new();
                    if movie.is_null() {
                        va_close(decoder);
                        return None;
                    }
                    Inner::Av1(decoder, movie)
                }
                Codec::Vp8 | Codec::Vp9 => {
                    let movie = vv_open(if codec == Codec::Vp8 { 8 } else { 9 }, MAX_PIXELS);
                    if movie.is_null() {
                        return None;
                    }
                    Inner::Vpx(movie)
                }
                #[cfg(any(feature = "h264", feature = "h265"))]
                Codec::H264 | Codec::H265 => Inner::Units(units::Units::new(codec)?),
                #[cfg(not(any(feature = "h264", feature = "h265")))]
                Codec::H264 | Codec::H265 => return None,
            }
        };
        Some(Self(inner))
    }

    /// Takes a packet; all pictures of the last one have to be taken out before. Its picture comes
    /// at once, even if it is to be shown after that of a later packet.
    pub fn put(&mut self, packet: &[u8]) -> Result<(), Damaged> {
        let result = unsafe {
            match &mut self.0 {
                Inner::Av1(_, movie) => va_put(*movie, packet.as_ptr(), packet.len()),
                Inner::Vpx(movie) => vv_put(*movie, packet.as_ptr(), packet.len()),
                #[cfg(any(feature = "h264", feature = "h265"))]
                Inner::Units(units) => return units.put(packet),
            }
        };
        if result < 0 { Err(Damaged) } else { Ok(()) }
    }

    /// The next picture. `None`: another packet is needed.
    pub fn next(&mut self) -> Result<Option<Picture<'_>>, Damaged> {
        let mut raw = Raw { planes: [core::ptr::null(); 3], strides: [0; 3], width: 0, height: 0, depth: 0, half_x: 0, half_y: 0, matrix: 0, full: 0 };
        loop {
            let result = unsafe {
                match &mut self.0 {
                    Inner::Av1(decoder, movie) => va_next(*decoder, *movie, &mut raw),
                    Inner::Vpx(movie) => vv_next(*movie, &mut raw),
                    #[cfg(any(feature = "h264", feature = "h265"))]
                    Inner::Units(units) => units.next(&mut raw) as c_int,
                }
            };
            match result {
                0 => return Ok(None),
                1 => return Picture::of(&raw).map(Some).ok_or(Damaged),
                2 => {}
                _ => return Err(Damaged),
            }
        }
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        unsafe {
            match self.0 {
                Inner::Av1(decoder, movie) => {
                    va_drop(movie);
                    va_close(decoder);
                }
                Inner::Vpx(movie) => vv_close(movie),
                #[cfg(any(feature = "h264", feature = "h265"))]
                Inner::Units(_) => {}
            }
        }
    }
}

/// One of brightness, blue and red.
#[derive(Clone, Copy)]
struct Plane {
    start: *const u8,
    stride: isize,
    width: usize,
    height: usize,
    /// 1 or 2 bytes for each value.
    bytes: usize,
}

impl Plane {
    fn row(&self, y: usize) -> &[u8] {
        // What `Raw` says is right: it comes from the decoder, not from the file.
        unsafe { core::slice::from_raw_parts(self.start.offset(y.min(self.height - 1) as isize * self.stride), self.width * self.bytes) }
    }
}

pub struct Picture<'a> {
    pub width: usize,
    pub height: usize,
    planes: [Plane; 3],
    has_colours: bool,
    depth: u32,
    half: (bool, bool),
    matrix: i32,
    full: bool,
    of: PhantomData<&'a Decoder>,
}

impl Picture<'_> {
    fn of(raw: &Raw) -> Option<Self> {
        let (width, height) = (usize::try_from(raw.width).ok()?, usize::try_from(raw.height).ok()?);
        if width == 0 || height == 0 || raw.planes[0].is_null() || !(8..=12).contains(&raw.depth) {
            return None;
        }
        let half = (raw.half_x != 0, raw.half_y != 0);
        let bytes = if raw.depth > 8 { 2 } else { 1 };
        let plane = |i: usize| {
            let (w, h) = if i == 0 { (width, height) } else { (width.div_ceil(1 + half.0 as usize), height.div_ceil(1 + half.1 as usize)) };
            Plane { start: raw.planes[i], stride: raw.strides[i], width: w, height: h, bytes }
        };
        let has_colours = !raw.planes[1].is_null() && !raw.planes[2].is_null();
        Some(Self { width, height, planes: [plane(0), plane(1), plane(2)], has_colours, depth: raw.depth as u32, half, matrix: raw.matrix, full: raw.full != 0, of: PhantomData })
    }

    /// How much smaller it has to become to be hardly larger than this.
    pub fn shrink_for(&self, width: usize, height: usize) -> usize {
        (self.width / width.max(1)).min(self.height / height.max(1)).clamp(1, 16)
    }

    /// Adds its pixels to `out` as `0x00RRGGBB`, with each square of `shrink` pixels as one.
    /// Returns width and height.
    pub fn pixels(&self, shrink: usize, out: &mut Vec<u32>) -> (usize, usize) {
        colour::pixels(self, shrink, out)
    }
}

#[cfg(test)]
mod tests;
