//! Brand-kit icons for file kinds and sidebar places.

use vayra_user::gfx::theme::Theme;
use vayra_user::gfx::{mix, Canvas, Rect};

use crate::tab::FileKind;

/// The icon of the brand kit for a kind of file.
pub fn symbol(kind: FileKind) -> &'static str {
    match kind {
        FileKind::Dir => "files",
        FileKind::Audio => "music",
        FileKind::Film => "film",
        FileKind::Image => "pictures",
        FileKind::Archive => "archive",
        FileKind::Code => "terminal",
        FileKind::Config => "settings",
        FileKind::Pdf | FileKind::Text | FileKind::Data => "document",
    }
}

/// Colour tone of a file kind, readable on both dark and light themes.
pub fn kind_tone(kind: FileKind, t: &Theme) -> u32 {
    if kind == FileKind::Dir {
        return t.accent;
    }
    let raw = kind.color();
    if t.is_light() { mix(0, raw, 58) } else { raw }
}

/// Draws the icon centered in `r` at `size` x `size`. Folders get a soft filled body
/// in the theme accent colour matching `files.svg`.
pub fn draw_entry_icon(c: &mut Canvas, r: Rect, kind: FileKind, size: i32, t: &Theme) {
    let icon_r = Rect::new(r.x + (r.w - size) / 2, r.y + (r.h - size) / 2, size, size);
    let tone = kind_tone(kind, t);
    if kind == FileKind::Dir {
        // Fill the tab and body inside the `files.svg` outline (24x24 viewBox).
        let at = |v: i32| v * size / 24;
        let tab = Rect::new(icon_r.x + at(3), icon_r.y + at(5), at(8), at(4));
        let body = Rect::new(icon_r.x + at(3), icon_r.y + at(7), size - 2 * at(3), at(12));
        let alpha = if t.is_light() { 64 } else { 88 };
        c.round_alpha(tab, at(2).max(1), tone, alpha);
        c.round_alpha(body, at(2).max(1), tone, alpha);
        c.symbol(icon_r, "files", tone, tone);
        return;
    }
    c.symbol(icon_r, symbol(kind), tone, tone);
}

/// Draws the sidebar symbol for a place or pinned folder.
pub fn draw_place(c: &mut Canvas, r: Rect, path: &str, pinned: bool, main: u32, accent: u32) {
    let name = if pinned {
        "pin"
    } else {
        match path {
            "/" => "storage",
            "/Documents" => "home",
            "/System" => "settings",
            crate::tab::TRASH_DIR => "trash",
            _ => "files",
        }
    };
    c.symbol(r, name, main, accent);
}
