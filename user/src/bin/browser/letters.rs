//! Letters of web pages, in any size.

use ab_glyph::{Font as _, FontRef, GlyphId, PxScale};
use alloc::collections::BTreeMap;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::cell::RefCell;
use new_os_abi::syscall::fonts as shared;
use rustybuzz::{Face, UnicodeBuffer};
use vayra_user::gfx::{fonts, Canvas, Rect};
use vayra_web::{Font, Measure};

/// Regular, bold, italic, bold italic, fixed width, and one with many more characters.
static FILES: [&[u8]; 6] = [
    include_bytes!("../../../fonts/LiberationSans-Regular.ttf"),
    include_bytes!("../../../fonts/LiberationSans-Bold.ttf"),
    include_bytes!("../../../fonts/LiberationSans-Italic.ttf"),
    include_bytes!("../../../fonts/LiberationSans-BoldItalic.ttf"),
    include_bytes!("../../../fonts/LiberationMono-Regular.ttf"),
    include_bytes!("../../../fonts/DejaVuSans.ttf"),
];
const MONO: usize = 4;
const OTHER: usize = 5;

/// Not in [`FILES`]: all programs share it. Its letters are joined (see `gfx::fonts`).
const DEVANAGARI: usize = 6;
/// Its letters are large, and there are signs above and below them.
const DEVANAGARI_SIZE: f32 = 0.95;

/// Drawn letters that are kept, and words of joined ones.
const MAX_KEPT: usize = 3000;

/// A drawn letter: where it is from its start on the line, and its coverage.
struct Drawn {
    at: Rect,
    coverage: Vec<u8>,
}

/// Joined letters: which ones, and where. Everything in parts of the size.
struct Joined {
    letters: Vec<(GlyphId, f32, f32)>,
    width: f32,
}

pub struct Letters {
    faces: Vec<FontRef<'static>>,
    joining: Option<Face<'static>>,
    /// Face, letter and width of a character, in parts of the size.
    widths: RefCell<BTreeMap<(usize, char), (usize, GlyphId, f32)>>,
    joined: RefCell<BTreeMap<String, Rc<Joined>>>,
    drawn: BTreeMap<(usize, u16, u16, u8), Drawn>,
}

fn face(font: Font) -> usize {
    if font.mono { MONO } else { font.bold as usize + 2 * font.italic as usize }
}

/// Takes no room and shows nothing.
fn is_invisible(c: char) -> bool {
    c.is_control() || matches!(c, '\u{AD}' | '\u{200B}'..='\u{200F}' | '\u{2028}'..='\u{202E}' | '\u{2060}'..='\u{2064}' | '\u{FE00}'..='\u{FE0F}' | '\u{FEFF}')
}

impl Letters {
    /// `None` if the fonts are damaged.
    pub fn new() -> Option<Self> {
        let faces: Option<Vec<_>> = FILES.iter().map(|f| FontRef::try_from_slice(f).ok()).collect();
        let mut faces = faces?;
        // Without it these letters are empty boxes.
        let shared = fonts::file(shared::DEVANAGARI);
        let joining = shared.and_then(|f| Face::from_slice(f, 0)).filter(|_| {
            let face = shared.and_then(|f| FontRef::try_from_slice(f).ok());
            faces.extend(face);
            faces.len() > DEVANAGARI
        });
        Some(Self { faces, joining, widths: RefCell::default(), joined: RefCell::default(), drawn: BTreeMap::new() })
    }

    /// Parts of a text: characters that stand alone, and words of joined ones.
    fn parts<'a>(&'a self, text: &'a str, font: Font) -> impl Iterator<Item = Part> + 'a {
        let wanted = face(font);
        let mut rest = text;
        core::iter::from_fn(move || {
            let c = rest.chars().next()?;
            let len = if self.joining.is_some() { fonts::joined(rest) } else { 0 };
            let (part, after) = rest.split_at(if len > 0 { len } else { c.len_utf8() });
            rest = after;
            Some(match len {
                0 => {
                    let (face, id, width) = self.find(wanted, c);
                    Part::One(c, face, id, width)
                }
                _ => Part::Many(self.join(part)),
            })
        })
    }

    fn join(&self, word: &str) -> Rc<Joined> {
        if let Some(known) = self.joined.borrow().get(word) {
            return known.clone();
        }
        let mut out = Joined { letters: Vec::new(), width: 0.0 };
        if let Some(face) = &self.joining {
            let scale = DEVANAGARI_SIZE / face.units_per_em() as f32;
            let mut text = UnicodeBuffer::new();
            text.push_str(word);
            text.guess_segment_properties();
            let shaped = rustybuzz::shape(face, &[], text);
            for (info, at) in shaped.glyph_infos().iter().zip(shaped.glyph_positions()) {
                out.letters.push((GlyphId(info.glyph_id as u16), out.width + at.x_offset as f32 * scale, at.y_offset as f32 * scale));
                out.width += at.x_advance as f32 * scale;
            }
        }
        let out = Rc::new(out);
        let mut all = self.joined.borrow_mut();
        if all.len() >= MAX_KEPT {
            all.clear();
        }
        all.insert(word.into(), out.clone());
        out
    }

    /// The face that has the character, which letter it is there, and its width.
    fn find(&self, wanted: usize, c: char) -> (usize, GlyphId, f32) {
        if let Some(known) = self.widths.borrow().get(&(wanted, c)) {
            return *known;
        }
        let missing = |face: usize| self.faces[face].glyph_id(c).0 == 0;
        let found = if missing(wanted) && !missing(OTHER) { OTHER } else { wanted };
        let f = &self.faces[found];
        let id = f.glyph_id(c);
        let width = f.h_advance_unscaled(id) / f.units_per_em().unwrap_or(2048.0);
        let width = if is_invisible(c) { 0.0 } else { width };
        self.widths.borrow_mut().insert((wanted, c), (found, id, width));
        (found, id, width)
    }

    fn draw(&self, face: usize, size: u16, id: GlyphId, part: u8) -> Drawn {
        let f = &self.faces[face];
        let size = size as f32 * if face == DEVANAGARI { DEVANAGARI_SIZE } else { 1.0 };
        let scale = size * f.height_unscaled() / f.units_per_em().unwrap_or(2048.0);
        let glyph = id.with_scale_and_position(PxScale::from(scale), ab_glyph::point(part as f32 / 4.0, 0.0));
        let Some(outline) = f.outline_glyph(glyph) else {
            return Drawn { at: Rect::default(), coverage: Vec::new() };
        };
        let b = outline.px_bounds();
        let at = Rect::new(b.min.x as i32, b.min.y as i32, (b.max.x - b.min.x) as i32, (b.max.y - b.min.y) as i32);
        let mut coverage = vec![0; (at.w * at.h).max(0) as usize];
        outline.draw(|x, y, c| {
            if let Some(p) = coverage.get_mut(y as usize * at.w as usize + x as usize) {
                *p = (c.clamp(0.0, 1.0) * 255.0) as u8;
            }
        });
        Drawn { at, coverage }
    }

    /// `y` is where the letters stand.
    pub fn text(&mut self, canvas: &mut Canvas, x: i32, y: i32, text: &str, font: Font, color: u32) {
        let end = canvas.clip().right() as f32;
        let mut x = x as f32;
        let size = font.size as f32;
        for part in self.parts(text, font).collect::<Vec<_>>() {
            if x > end {
                break;
            }
            match part {
                Part::One(c, face, id, width) => {
                    if !is_invisible(c) && c != ' ' && c != '\u{A0}' {
                        self.letter(canvas, x, y, (face, font.size, id), color);
                    }
                    x += width * size;
                }
                Part::Many(word) => {
                    for (id, dx, dy) in &word.letters {
                        let (x, y) = (x + dx * size, y - (dy * size + 0.5) as i32);
                        self.letter(canvas, x, y, (DEVANAGARI, font.size, *id), color);
                        if font.bold {
                            // There is only one weight.
                            self.letter(canvas, x + size / 24.0, y, (DEVANAGARI, font.size, *id), color);
                        }
                    }
                    x += word.width * size;
                }
            }
        }
    }

    fn letter(&mut self, canvas: &mut Canvas, x: f32, y: i32, (face, size, id): (usize, u16, GlyphId), color: u32) {
        if x + 2.0 * size as f32 <= canvas.clip().x as f32 {
            return;
        }
        // Letters may start between pixels, in steps of a quarter.
        let quarters = ((x + 100_000.0) * 4.0) as i32 - 400_000;
        let key = (face, size, id.0, quarters.rem_euclid(4) as u8);
        if !self.drawn.contains_key(&key) {
            if self.drawn.len() >= MAX_KEPT {
                self.drawn.clear();
            }
            self.drawn.insert(key, self.draw(face, size, id, key.3));
        }
        let d = &self.drawn[&key];
        canvas.mask(d.at.moved(quarters.div_euclid(4), y), &d.coverage, color);
    }
}

enum Part {
    /// With its face, letter and width.
    One(char, usize, GlyphId, f32),
    Many(Rc<Joined>),
}

impl Measure for Letters {
    fn width(&self, text: &str, font: Font) -> i32 {
        let width = |p: Part| match p {
            Part::One(_, _, _, width) => width,
            Part::Many(word) => word.width,
        };
        (self.parts(text, font).map(width).sum::<f32>() * font.size as f32 + 0.5) as i32
    }
}
