//! Draws the system font from Liberation Sans (SIL Open Font License, see `user/fonts/`):
//! `cd scripts/bake_font && cargo run --release > ../../user/src/gfx/aa_font.rs`
//! or pass an output path as the first argument.

use std::fmt::Write as _;

use ab_glyph::{point, Font, FontRef, PxScale};

/// Name, file, size of the letters, height of a line, where letters stand in it, and gamma.
const FONTS: [(&str, &[u8], f32, usize, f32, f32); 5] = [
    ("SM", include_bytes!("../../../user/fonts/LiberationSans-Regular.ttf"), 12.0, 16, 12.0, 0.8),
    ("UI", include_bytes!("../../../user/fonts/LiberationSans-Regular.ttf"), 15.0, 19, 14.0, 0.8),
    ("SB", include_bytes!("../../../user/fonts/LiberationSans-Bold.ttf"), 15.0, 19, 14.0, 0.8),
    ("HD", include_bytes!("../../../user/fonts/LiberationSans-Bold.ttf"), 22.0, 29, 22.0, 0.8),
    ("HG", include_bytes!("../../../user/fonts/LiberationSans-Regular.ttf"), 40.0, 50, 38.0, 1.0),
];

fn main() {
    let mut out = String::new();
    writeln!(
        out,
        "//! The letters of windows and menus: ASCII 32..=126, one byte of coverage per pixel.\n\
         //! Made by `scripts/bake_font` from Liberation Sans, which is free to use, also in products\n\
         //! (SIL Open Font License, `user/fonts/LICENSE-Liberation.txt`). Do not edit.\n\n\
         #[derive(Clone, Copy)]\npub struct AaGlyph {{\n    pub offset: usize,\n    pub w: u32,\n    pub h: u32,\n    pub adv: u32,\n}}"
    )
    .unwrap();
    for (name, file, size, height, stand, gamma) in FONTS {
        let font = FontRef::try_from_slice(file).unwrap();
        let em = font.units_per_em().unwrap();
        let scale = PxScale::from(size * font.height_unscaled() / em);
        let mut atlas: Vec<u8> = Vec::new();
        let mut table = String::new();
        let mut clipped = 0usize;
        for c in ' '..='~' {
            let id = font.glyph_id(c);
            let exact = font.h_advance_unscaled(id) / em * size;
            // Round to the nearest pixel without adding extra width (matched in `gfx/fonts.rs`).
            let advance = exact.round() as usize;
            // What rounding adds or takes is shared by both sides of the letter.
            let middle = (advance as f32 - exact) / 2.0;
            // Letters that reach to the left of their place move inside.
            let outline = |x| font.outline_glyph(id.with_scale_and_position(scale, point(x, stand)));
            let left = outline(middle).map_or(middle, |o| middle - o.px_bounds().min.x.min(0.0));
            let w = outline(left).map_or(advance + 2, |o| (o.px_bounds().max.x.ceil() as usize).max(advance + 2));
            let mut cell = vec![0u8; w * height];
            if let Some(o) = outline(left) {
                let b = o.px_bounds();
                o.draw(|x, y, coverage| {
                    let (x, y) = (x as i32 + b.min.x as i32, y as i32 + b.min.y as i32);
                    if (0..w as i32).contains(&x) && (0..height as i32).contains(&y) {
                        // Small sizes get a little stronger: thin lines on dark ground look weak.
                        let strong = coverage.clamp(0.0, 1.0).powf(gamma);
                        cell[y as usize * w + x as usize] = (strong * 255.0) as u8;
                    } else if coverage > 0.05 {
                        clipped += 1;
                    }
                });
            }
            table += &format!("    AaGlyph {{ offset: {}, w: {w}, h: {height}, adv: {advance} }},\n", atlas.len());
            atlas.extend(cell);
        }
        if clipped > 0 {
            eprintln!("warning: {name} clipped {clipped} pixels");
        }
        writeln!(out, "pub const {name}_LINE_H: u32 = {height};\npub static {name}_GLYPHS: [AaGlyph; 95] = [\n{table}];").unwrap();
        writeln!(out, "pub static {name}_ATLAS: [u8; {}] = [", atlas.len()).unwrap();
        for row in atlas.chunks(32) {
            writeln!(out, "    {},", row.iter().map(u8::to_string).collect::<Vec<_>>().join(",")).unwrap();
        }
        writeln!(out, "];").unwrap();
    }
    if let Some(path) = std::env::args().nth(1) {
        std::fs::write(path, out).unwrap();
    } else {
        print!("{out}");
    }
}
