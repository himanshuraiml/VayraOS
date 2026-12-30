//! Reads PDF files and turns pages into pixels (`0xFFRRGGBB`, as `Canvas::picture` expects) using
//! the `hayro` crates (Apache-2.0 OR MIT), vendored here only where `no_std` required changes.
//! Everything that comes from a PDF is hostile: on VayraOS this runs in an isolated program with a
//! time limit.
#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;
use hayro::hayro_interpret::{InterpreterSettings, TransformExt};
use hayro::hayro_syntax::{DecryptionError, LoadPdfError, Pdf};
use hayro::kurbo::Affine;
use hayro::vello_cpu::color::palette::css::WHITE;
use hayro::vello_cpu::{Pixmap, RasterizerSettings, RenderContext, Resources, TargetInit};
use hayro::{RenderCache, RenderSettings};

mod forms;
mod links;
mod text;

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

/// One character of a page: `text[i]` is at `places[i]`. Where a space or a new line was added, the place has no width.
#[derive(Debug, Clone, PartialEq)]
pub struct Look {
    pub text: Vec<char>,
    pub places: Vec<Place>,
    pub links: Vec<Link>,
    pub fields: Vec<Field>,
}

/// In points from the top left corner of the page as `size()` and `draw()` show it (crop box and page rotation applied), x0<=x1, y0<=y1.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Place {
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
}

/// A link annotation on a page.
#[derive(Debug, Clone, PartialEq)]
pub struct Link {
    pub place: Place,
    pub to: Target,
}

/// Where a link leads.
#[derive(Debug, Clone, PartialEq)]
pub enum Target {
    Page { page: usize, y: Option<f32> },
    Web(String),
}

/// A form widget shown on a page.
#[derive(Debug, Clone, PartialEq)]
pub struct Field {
    pub id: u32,
    pub place: Place,
    pub kind: Kind,
    pub name: String,
    pub read_only: bool,
}

/// What a form field holds.
#[derive(Debug, Clone, PartialEq)]
pub enum Kind {
    Text { value: String, lines: bool, secret: bool, most: Option<usize> },
    Check { on: bool },
    /// One of a group: choosing it takes the others of its group back.
    Radio { on: bool },
    Choice { options: Vec<String>, chosen: Option<usize>, value: String, free: bool },
}

/// A new value to write into a form field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Entry {
    Text(String),
    On(bool),
    Choose(usize),
}

/// Why filling a form failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoFill {
    Locked,
    Signed,
    Damaged,
    ReadOnly,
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

    /// Reads the text, links and form fields of `page`.
    pub fn look(&self, page: usize) -> Result<Look, Trouble> {
        let pdf_page = self.pdf.pages().get(page).ok_or(Trouble::Damaged)?;
        let (pw, ph) = pdf_page.render_dimensions();
        if !pw.is_finite() || !ph.is_finite() || pw <= 0.0 || ph <= 0.0 {
            return Err(Trouble::Damaged);
        }
        let (text, places) = text::extract_text(pdf_page);
        let links = links::extract_links(&self.pdf, pdf_page);
        let fields = forms::extract_fields(&self.pdf, pdf_page);
        Ok(Look { text, places, links, fields })
    }

    /// Bytes to be added to the end of the file (an incremental update) so that the fields have these entries and every reader shows them.
    pub fn fill(&self, entries: &[(u32, Entry)]) -> Result<Vec<u8>, NoFill> {
        forms::fill_form(&self.pdf, entries)
    }

    /// Reports whether forms in this document cannot be filled (locked, signed, or damaged xref).
    pub fn form_lock(&self) -> Option<NoFill> {
        forms::form_lock(&self.pdf)
    }
}

#[cfg(test)]
mod tests;
