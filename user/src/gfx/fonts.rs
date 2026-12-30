//! Letters beyond ASCII. They are drawn from the font files, which all programs share in
//! memory, when they are first needed.

use ab_glyph::{point, Font as _, FontRef, GlyphId, PxScale};
use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use new_os_abi::syscall::fonts::{COUNT, DEVANAGARI, FALLBACK, MONO, SANS, SANS_BOLD};
use new_os_hal::text::{char_width, syllable, text_width};
use rustybuzz::{Face, UnicodeBuffer};

use super::{Font, Glyph, MONO_W};
use crate::env;
use crate::sync::Mutex;
use crate::thread;

/// Parts of text that stay drawn.
const MAX_KEPT: usize = 2000;

pub struct Drawn {
    coverage: Vec<u8>,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    advance: i32,
}

impl Drawn {
    pub(super) fn as_glyph(&self) -> Glyph<'_> {
        let Self { x, y, w, h, advance, .. } = *self;
        Glyph { coverage: &self.coverage, x, y, w, h, advance }
    }
}

/// One of the files that all programs share (see `new_os_abi::syscall::fonts`).
pub fn file(i: usize) -> Option<&'static [u8]> {
    static ALL: Mutex<Option<&'static [u8]>> = Mutex::new(None);
    let mut mapped = ALL.lock();
    if mapped.is_none() {
        let (memory, len) = env::fonts()?.map_raw(false).ok()?;
        // Nobody can change it, and it stays mapped.
        *mapped = Some(unsafe { core::slice::from_raw_parts(memory, len) });
    }
    let all = (*mapped)?;
    let number = |i: usize| Some(u32::from_le_bytes(*all.get(i * 4..)?.first_chunk()?) as usize);
    all.get(number(2 * i)?..)?.get(..number(2 * i + 1)?)
}

struct Fonts {
    files: [Option<FontRef<'static>>; COUNT],
    /// Knows how letters are joined.
    devanagari: Option<Face<'static>>,
    /// `None` for what no font has.
    kept: BTreeMap<(usize, String), Option<Arc<Drawn>>>,
}

static FONTS: Mutex<Option<Box<Fonts>>> = Mutex::new(None);

/// Letters that are joined, so that a text cannot be drawn one by one.
pub fn is_devanagari(c: char) -> bool {
    matches!(c, '\u{900}'..='\u{97F}' | '\u{A8E0}'..='\u{A8FF}' | '\u{1CD0}'..='\u{1CFF}')
}

/// How many bytes at the start of `text` belong together. Where letters may have any
/// width, these are whole words of Devanagari.
pub fn part(font: Font, text: &str) -> usize {
    if font == Font::Mono || !text.starts_with(is_devanagari) {
        return syllable(text).max(1);
    }
    joined(text)
}

/// How many bytes at the start of `text` are words of Devanagari; 0 if it begins otherwise.
pub fn joined(text: &str) -> usize {
    if !text.starts_with(is_devanagari) {
        return 0;
    }
    let other = |c: char| !is_devanagari(c) && !matches!(c, '\u{200C}' | '\u{200D}');
    text.find(other).unwrap_or(text.len())
}

pub fn draw(font: Font, part: &str) -> Option<Arc<Drawn>> {
    let mut fonts = FONTS.lock();
    let fonts = fonts.get_or_insert_with(Fonts::load);
    let key = (font as usize, String::from(part));
    if let Some(drawn) = fonts.kept.get(&key) {
        return drawn.clone();
    }
    let drawn = fonts.draw(font, part).map(Arc::new);
    if fonts.kept.len() >= MAX_KEPT {
        fonts.kept.clear();
    }
    fonts.kept.insert(key, drawn.clone());
    drawn
}

/// Something to put on the picture: which letter, and where it starts.
struct Placed {
    id: GlyphId,
    x: f32,
    y: f32,
}

impl Fonts {
    /// Needs more stack than an app may have left.
    fn load() -> Box<Self> {
        let loaded = thread::spawn(|| Box::new(Self::read())).ok().map(|t| t.join());
        loaded.unwrap_or_else(|| Box::new(Self { files: [const { None }; COUNT], devanagari: None, kept: BTreeMap::new() }))
    }

    fn read() -> Self {
        let files: [Option<&'static [u8]>; COUNT] = core::array::from_fn(file);
        Self {
            files: files.map(|f| FontRef::try_from_slice(f?).ok()),
            devanagari: files[DEVANAGARI].and_then(|f| Face::from_slice(f, 0)),
            kept: BTreeMap::new(),
        }
    }

    fn draw(&self, font: Font, part: &str) -> Option<Drawn> {
        // As in `scripts/bake_font`, so that all letters stand on the same line.
        let (own, size, stand, stronger) = match font {
            Font::Small => (SANS, 12.0, 12.0, true),
            Font::Ui => (SANS, 15.0, 14.0, true),
            Font::Strong => (SANS_BOLD, 15.0, 14.0, true),
            Font::Title => (SANS_BOLD, 22.0, 22.0, true),
            Font::Huge => (SANS, 40.0, 38.0, false),
            Font::Mono => (MONO, 15.0, 14.0, true),
        };
        let first = part.chars().next()?;
        let mut letters = Vec::new();
        let mut width = 0.0;
        let (file, size) = if is_devanagari(first) {
            let face = self.devanagari.as_ref()?;
            // Its letters are large, and there are signs above and below them.
            let size = size * 0.95;
            let scale = size / face.units_per_em() as f32;
            let mut text = UnicodeBuffer::new();
            text.push_str(part);
            text.guess_segment_properties();
            let shaped = rustybuzz::shape(face, &[], text);
            for (info, at) in shaped.glyph_infos().iter().zip(shaped.glyph_positions()) {
                letters.push(Placed {
                    id: GlyphId(info.glyph_id as u16),
                    x: width + at.x_offset as f32 * scale,
                    y: -at.y_offset as f32 * scale,
                });
                width += at.x_advance as f32 * scale;
            }
            (DEVANAGARI, size)
        } else {
            let has = |i: &usize| {
                self.files[*i].as_ref().is_some_and(|f| f.glyph_id(first).0 != 0)
            };
            let i = [own, FALLBACK].into_iter().find(has)?;
            let file = self.files[i].as_ref()?;
            let scale = size / file.units_per_em()?;
            for c in part.chars() {
                let id = file.glyph_id(c);
                let advance = file.h_advance_unscaled(id) * scale;
                let is_sign = char_width(c) == 0;
                if id.0 == 0 {
                    continue;
                }
                // Signs stand to the left of where they start, unless all are equally wide.
                let x = if is_sign && advance > 0.0 { width - advance } else { width };
                letters.push(Placed { id, x, y: 0.0 });
                width += if is_sign { 0.0 } else { advance };
            }
            (i, size)
        };
        let file = self.files[file].as_ref()?;
        // In a line of cells, everything has to fit into its own.
        let (mut squeeze, mut start) = (1.0, 0.0);
        // Match `scripts/bake_font`: nearest integer advance without extra spacing bias.
        let mut advance = if width > 0.0 && width < 4000.0 { (width + 0.5) as i32 } else { 0 };
        if font == Font::Mono {
            advance = text_width(part) as i32 * MONO_W;
            squeeze = if width > advance as f32 { advance as f32 / width } else { 1.0 };
            start = (advance as f32 - width * squeeze) / 2.0;
        }
        let tall = size * file.height_unscaled() / file.units_per_em()?;
        let scale = PxScale { x: tall * squeeze, y: tall };
        let outlines: Vec<_> = letters
            .iter()
            .filter_map(|l| {
                let at = point(start + l.x * squeeze, stand + l.y);
                file.outline_glyph(l.id.with_scale_and_position(scale, at))
            })
            .collect();
        let bounds = outlines.iter().map(|o| o.px_bounds());
        let all = bounds.reduce(|a, b| ab_glyph::Rect {
            min: point(a.min.x.min(b.min.x), a.min.y.min(b.min.y)),
            max: point(a.max.x.max(b.max.x), a.max.y.max(b.max.y)),
        });
        let Some(all) = all else {
            return Some(Drawn { coverage: Vec::new(), x: 0, y: 0, w: 0, h: 0, advance });
        };
        let (x, y) = (all.min.x as i32, all.min.y as i32);
        let (w, h) = (all.width() as i32, all.height() as i32);
        // Far more than any letter needs, in case a font is damaged.
        if w <= 0 || h <= 0 || w > 4000 || h > 200 {
            return None;
        }
        let mut coverage = alloc::vec![0u8; (w * h) as usize];
        for o in outlines {
            let b = o.px_bounds();
            let (left, top) = (b.min.x as i32 - x, b.min.y as i32 - y);
            o.draw(|i, j, c| {
                let (i, j) = (i as i32 + left, j as i32 + top);
                if (0..w).contains(&i) && (0..h).contains(&j) {
                    let c = c.clamp(0.0, 1.0);
                    // Match the bake_font curve: smaller sizes are slightly stronger on dark ground.
                    let strong = if stronger { c * (1.35 - 0.35 * c) } else { c };
                    let pixel = &mut coverage[(j * w + i) as usize];
                    *pixel = pixel.saturating_add((strong * 255.0) as u8);
                }
            });
        }
        Some(Drawn { coverage, x, y, w, h, advance })
    }
}
