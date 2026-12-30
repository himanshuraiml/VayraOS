//! Reads PDF files and turns pages into pixels (`0xFFRRGGBB`, as `Canvas::picture` expects) using
//! the `hayro` crates (Apache-2.0 OR MIT), vendored here only where `no_std` required changes.
//! Everything that comes from a PDF is hostile: on VayraOS this runs in an isolated program with a
//! time limit.
#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

use alloc::vec::Vec;
use hayro::hayro_interpret::{InterpreterSettings, TransformExt};
use hayro::hayro_syntax::{DecryptionError, LoadPdfError, Pdf};
use hayro::kurbo::Affine;
use hayro::vello_cpu::color::palette::css::WHITE;
use hayro::vello_cpu::{Pixmap, RasterizerSettings, RenderContext, Resources, TargetInit};
use hayro::{RenderCache, RenderSettings};

/// Why opening or drawing a PDF failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trouble {
    Damaged,
    NeedsPassword,
    WrongPassword,
    TooLarge,
}

/// One drawn page: white background, `0xFFRRGGBB` per pixel, row-major.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page {
    pub w: usize,
    pub h: usize,
    pub pixels: Vec<u32>,
}

/// An opened PDF document.
pub struct Document {
    pdf: Pdf,
}

impl Document {
    /// Opens a PDF from raw bytes. An empty password opens unencrypted files and files that set
    /// only an owner password.
    pub fn open(data: Vec<u8>, password: &str) -> Result<Self, Trouble> {
        let pdf = Pdf::new_with_password(data, password).map_err(|err| match err {
            LoadPdfError::Decryption(DecryptionError::PasswordProtected) => {
                if password.is_empty() { Trouble::NeedsPassword } else { Trouble::WrongPassword }
            }
            LoadPdfError::Decryption(_) | LoadPdfError::Invalid => Trouble::Damaged,
        })?;
        if pdf.pages().is_empty() {
            return Err(Trouble::Damaged);
        }
        Ok(Self { pdf })
    }

    /// Number of pages in the document.
    pub fn len(&self) -> usize {
        self.pdf.pages().len()
    }

    /// Always `false`, as [`open`](Self::open) rejects documents with zero pages.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Page size in points, with page rotation applied.
    pub fn size(&self, page: usize) -> Option<(f32, f32)> {
        let (w, h) = self.pdf.pages().get(page)?.render_dimensions();
        (w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0).then_some((w, h))
    }

    /// Draws `page` at `scale` pixels per point on a white background, returning `0xFFRRGGBB`
    /// pixels. Rejects pages whose pixel count exceeds `most_pixels` or whose dimensions do not
    /// fit in `u16`.
    pub fn draw(&self, page: usize, scale: f32, most_pixels: usize) -> Result<Page, Trouble> {
        let pdf_page = self.pdf.pages().get(page).ok_or(Trouble::Damaged)?;
        if !scale.is_finite() || scale <= 0.0 {
            return Err(Trouble::TooLarge);
        }
        let (pw, ph) = pdf_page.render_dimensions();
        if !pw.is_finite() || !ph.is_finite() || pw <= 0.0 || ph <= 0.0 {
            return Err(Trouble::Damaged);
        }
        let wf = pw as f64 * scale as f64;
        let hf = ph as f64 * scale as f64;
        if !wf.is_finite() || !hf.is_finite() || wf <= 0.0 || hf <= 0.0 {
            return Err(Trouble::TooLarge);
        }
        if wf > u16::MAX as f64 || hf > u16::MAX as f64 {
            return Err(Trouble::TooLarge);
        }
        let w = (wf as usize).max(1);
        let h = (hf as usize).max(1);
        let count = w.checked_mul(h).ok_or(Trouble::TooLarge)?;
        if count > most_pixels {
            return Err(Trouble::TooLarge);
        }

        let cache = RenderCache::new();
        let interpreter_settings = InterpreterSettings::default();
        let render_settings = RenderSettings::default();
        let mut ctx = RenderContext::new(w as u16, h as u16);
        let transform = Affine::scale_non_uniform(scale as f64, scale as f64) * pdf_page.initial_transform(true).to_kurbo();
        hayro::render_into(pdf_page, &cache, &interpreter_settings, &render_settings, &mut ctx, transform);
        ctx.flush();

        let mut pixmap = Pixmap::new(ctx.width(), ctx.height());
        ctx.render_with(
            &mut pixmap,
            &mut Resources::default(),
            RasterizerSettings { target_init: TargetInit::Clear(WHITE), ..Default::default() },
        );

        let pixels = pixmap.data().iter().map(|p| 0xFF00_0000 | ((p.r as u32) << 16) | ((p.g as u32) << 8) | p.b as u32).collect();
        Ok(Page { w, h, pixels })
    }
}

#[cfg(test)]
mod tests;
