//! The forms of letters, for texts on pictures that scripts draw.

use ab_glyph::{Font as _, FontRef, GlyphId, OutlineCurve};
use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::rc::Rc;
use alloc::vec::Vec;
use new_os_abi::syscall::fonts::{DEVANAGARI, FALLBACK, MONO, SANS, SANS_BOLD};
use rustybuzz::{Face, UnicodeBuffer};
use vayra_picture::canvas::{Font, Letters, Piece};
use vayra_user::gfx::fonts;
use vayra_user::thread;

/// Forms that are kept.
const MAX_KEPT: usize = 2000;
/// As on the page around.
const DEVANAGARI_SIZE: f32 = 0.95;
/// How far slanted letters lean for each step up.
const SLANT: f32 = 0.21;

/// The fonts that all programs share; there is no other memory for them.
#[derive(Default)]
pub struct Shared {
    /// Loaded when they are first needed.
    files: Option<Box<Files>>,
    kept: BTreeMap<(usize, u16), Rc<Vec<Piece>>>,
}

struct Files {
    faces: [Option<FontRef<'static>>; 5],
    joining: Option<Face<'static>>,
}

impl Files {
    fn read() -> Box<Self> {
        let faces = core::array::from_fn(|i| FontRef::try_from_slice(fonts::file(i)?).ok());
        Box::new(Self { faces, joining: fonts::file(DEVANAGARI).and_then(|f| Face::from_slice(f, 0)) })
    }

    /// The font that has a character, which letter it is, and its width.
    fn find(&self, wanted: usize, c: char) -> Option<(usize, GlyphId, f32)> {
        let has = |i: &usize| self.faces[*i].as_ref().is_some_and(|f| f.glyph_id(c).0 != 0);
        let found = [wanted, FALLBACK].into_iter().find(has).unwrap_or(wanted);
        let face = self.faces[found].as_ref()?;
        let id = face.glyph_id(c);
        Some((found, id, face.h_advance_unscaled(id) / face.units_per_em()?))
    }

    /// With places in parts of the size, down is positive.
    fn form(&self, face: usize, id: GlyphId) -> Option<Vec<Piece>> {
        let face = self.faces[face].as_ref()?;
        let unit = face.units_per_em()?;
        let mut out = Vec::new();
        let mut last = None;
        for curve in face.outline(id)?.curves {
            let p = |p: ab_glyph::Point| (p.x / unit, -p.y / unit);
            let (from, to) = match curve {
                OutlineCurve::Line(a, b) => (a, b),
                OutlineCurve::Quad(a, _, b) | OutlineCurve::Cubic(a, _, _, b) => (a, b),
            };
            if last != Some(from) {
                out.push(Piece::Start(p(from).0, p(from).1));
            }
            last = Some(to);
            let (x, y) = p(to);
            out.push(match curve {
                OutlineCurve::Line(..) => Piece::Line(x, y),
                OutlineCurve::Quad(_, c, _) => Piece::Simple(p(c).0, p(c).1, x, y),
                OutlineCurve::Cubic(_, c, d, _) => Piece::Curve(p(c).0, p(c).1, p(d).0, p(d).1, x, y),
            });
        }
        Some(out)
    }
}

impl Letters for Shared {
    fn text(&mut self, text: &str, font: &Font, put: &mut dyn FnMut(Piece)) -> f32 {
        // Scripts may have used up most of the stack.
        let files = self.files.get_or_insert_with(|| thread::spawn(Files::read).map_or_else(|_| Files::read(), |t| t.join()));
        let wanted = if font.mono { MONO } else if font.bold { SANS_BOLD } else { SANS };
        let mut at = 0.0;
        let mut letters: Vec<(usize, GlyphId, f32, f32, f32)> = Vec::new();
        let mut rest = text;
        while let Some(c) = rest.chars().next() {
            let len = if files.joining.is_some() { fonts::joined(rest) } else { 0 };
            let (part, after) = rest.split_at(if len > 0 { len } else { c.len_utf8() });
            rest = after;
            match &files.joining {
                Some(face) if len > 0 => {
                    let scale = DEVANAGARI_SIZE / face.units_per_em() as f32;
                    let mut buffer = UnicodeBuffer::new();
                    buffer.push_str(part);
                    buffer.guess_segment_properties();
                    let shaped = rustybuzz::shape(face, &[], buffer);
                    for (info, p) in shaped.glyph_infos().iter().zip(shaped.glyph_positions()) {
                        letters.push((DEVANAGARI, GlyphId(info.glyph_id as u16), at + p.x_offset as f32 * scale, -p.y_offset as f32 * scale, DEVANAGARI_SIZE));
                        at += p.x_advance as f32 * scale;
                    }
                }
                _ if c.is_control() || matches!(c, '\u{200B}'..='\u{200F}' | '\u{2060}' | '\u{FE00}'..='\u{FE0F}' | '\u{FEFF}') => {}
                _ => {
                    if let Some((face, id, width)) = files.find(wanted, c) {
                        letters.push((face, id, at, 0.0, 1.0));
                        at += width;
                    }
                }
            }
        }
        for (face, id, x, y, size) in letters {
            if self.kept.len() >= MAX_KEPT {
                self.kept.clear();
            }
            let form = self.kept.entry((face, id.0)).or_insert_with(|| Rc::new(files.form(face, id).unwrap_or_default())).clone();
            let slant = if font.italic { SLANT } else { 0.0 };
            let place = |px: f32, py: f32| (x + (px - py * slant) * size, y + py * size);
            for piece in form.iter() {
                put(match *piece {
                    Piece::Start(px, py) => {
                        let p = place(px, py);
                        Piece::Start(p.0, p.1)
                    }
                    Piece::Line(px, py) => {
                        let p = place(px, py);
                        Piece::Line(p.0, p.1)
                    }
                    Piece::Simple(cx, cy, px, py) => {
                        let (c, p) = (place(cx, cy), place(px, py));
                        Piece::Simple(c.0, c.1, p.0, p.1)
                    }
                    Piece::Curve(ax, ay, bx, by, px, py) => {
                        let (a, b, p) = (place(ax, ay), place(bx, by), place(px, py));
                        Piece::Curve(a.0, a.1, b.0, b.1, p.0, p.1)
                    }
                });
            }
        }
        at
    }
}
