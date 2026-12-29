//! Kinds of pictures that need more than a small library: GIF, WebP and SVG.
//!
//! Files come from strangers: whatever they contain, reading ends, does not panic and needs
//! memory only for the pixels allowed.
#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

pub mod canvas;
mod draw;
pub mod gif;
pub mod svg;
pub mod webp;

#[cfg(test)]
mod tests;

use alloc::vec::Vec;

/// Pixels are `0xAARRGGBB`.
#[derive(Clone, PartialEq, Debug)]
pub struct Picture {
    pub pixels: Vec<u32>,
    pub w: usize,
    pub h: usize,
}
