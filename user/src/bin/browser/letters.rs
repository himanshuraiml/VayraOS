//! Letters of web pages, in any size.

use ab_glyph::{Font as _, FontRef, PxScale};
use alloc::collections::BTreeMap;
use alloc::vec;
use alloc::vec::Vec;
use core::cell::RefCell;
use vayra_user::gfx::{Canvas, Rect};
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

/// Drawn letters that are kept.
const MAX_KEPT: usize = 3000;

/// A drawn letter: where it is from its start on the line, and its coverage.
struct Drawn {
    at: Rect,
    coverage: Vec<u8>,
}

pub struct Letters {
    faces: Vec<FontRef<'static>>,
    /// Face and width of a character, in parts of the size.
    widths: RefCell<BTreeMap<(usize, char), (usize, f32)>>,
    drawn: BTreeMap<(usize, u16, char, u8), Drawn>,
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
        Some(Self { faces: faces?, widths: RefCell::default(), drawn: BTreeMap::new() })
    }

    /// The face that has the character, and its width.
    fn find(&self, wanted: usize, c: char) -> (usize, f32) {
        if let Some(known) = self.widths.borrow().get(&(wanted, c)) {
            return *known;
        }
        let missing = |face: usize| self.faces[face].glyph_id(c).0 == 0;
        let found = if missing(wanted) && !missing(OTHER) { OTHER } else { wanted };
        let f = &self.faces[found];
        let width = f.h_advance_unscaled(f.glyph_id(c)) / f.units_per_em().unwrap_or(2048.0);
        let width = if is_invisible(c) { 0.0 } else { width };
        self.widths.borrow_mut().insert((wanted, c), (found, width));
        (found, width)
    }

    fn draw(&self, face: usize, size: u16, c: char, part: u8) -> Drawn {
        let f = &self.faces[face];
        let scale = size as f32 * f.height_unscaled() / f.units_per_em().unwrap_or(2048.0);
        let glyph = f.glyph_id(c).with_scale_and_position(PxScale::from(scale), ab_glyph::point(part as f32 / 4.0, 0.0));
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
        let clip = canvas.clip();
        let mut x = x as f32;
        for c in text.chars() {
            let (face, width) = self.find(face(font), c);
            if x > clip.right() as f32 {
                break;
            }
            if !is_invisible(c) && c != ' ' && c != '\u{A0}' && x + 2.0 * font.size as f32 > clip.x as f32 {
                // Letters may start between pixels, in steps of a quarter.
                let quarters = ((x + 100_000.0) * 4.0) as i32 - 400_000;
                let key = (face, font.size, c, quarters.rem_euclid(4) as u8);
                if !self.drawn.contains_key(&key) {
                    if self.drawn.len() >= MAX_KEPT {
                        self.drawn.clear();
                    }
                    self.drawn.insert(key, self.draw(face, font.size, c, key.3));
                }
                let d = &self.drawn[&key];
                canvas.mask(d.at.moved(quarters.div_euclid(4), y), &d.coverage, color);
            }
            x += width * font.size as f32;
        }
    }
}

impl Measure for Letters {
    fn width(&self, text: &str, font: Font) -> i32 {
        let face = face(font);
        (text.chars().map(|c| self.find(face, c).1).sum::<f32>() * font.size as f32 + 0.5) as i32
    }
}
