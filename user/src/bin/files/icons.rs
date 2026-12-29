//! Crisp vector-style Canvas icons for folders, file types, and chrome buttons.

use vayra_user::gfx::theme::Theme;
use vayra_user::gfx::{mix, Canvas, Rect};

use crate::tab::{FileKind, ViewMode};

/// The icon of the brand kit for a kind of file.
fn symbol(kind: FileKind) -> &'static str {
    match kind {
        FileKind::Dir => "files",
        FileKind::Audio => "music",
        FileKind::Film => "pictures",
        FileKind::Image => "pictures",
        FileKind::Archive => "archive",
        FileKind::Code => "terminal",
        FileKind::Config => "settings",
        FileKind::Text | FileKind::Data => "document",
    }
}

/// Draws the icon in the middle of `r`, `size` high and wide. Folders stand out.
pub fn draw_entry_icon(c: &mut Canvas, r: Rect, kind: FileKind, size: i32, t: &Theme) {
    let r = Rect::new(r.x + (r.w - size) / 2, r.y + (r.h - size) / 2, size, size);
    let color = kind.color();
    if kind == FileKind::Dir {
        // The body of the folder, inside of its lines.
        let at = |v: i32| v * size / 24;
        let body = Rect::new(r.x + at(3), r.y + at(6), size - 2 * at(3), at(13));
        c.round_alpha(body, at(2), color, 90);
        return c.symbol(r, symbol(kind), color, color);
    }
    // Lighter colors would hardly be seen on white.
    let accent = if t.is_light() { mix(0, color, 60) } else { color };
    if kind == FileKind::Film {
        return c.film(r, t.muted, accent);
    }
    c.symbol(r, symbol(kind), t.muted, accent);
}

/// The icon of a place in the sidebar.
pub fn draw_place(c: &mut Canvas, r: Rect, path: &str, main: u32, accent: u32) {
    let name = match path {
        "/" => "storage",
        "/Documents" => "home",
        "/System" => "settings",
        crate::tab::TRASH_DIR => "trash",
        _ => "files",
    };
    c.symbol(r, name, main, accent);
}

/// Which way a [`chevron`] points.
#[derive(Clone, Copy, PartialEq)]
pub enum Way {
    Left,
    Right,
    Up,
    Down,
}

/// An angle in the middle of `r`, `size` high from its tip to its ends.
pub fn chevron(c: &mut Canvas, r: Rect, way: Way, size: i32, color: u32) {
    let (x, y) = (r.x + r.w / 2, r.y + r.h / 2);
    for i in -size..=size {
        let depth = i.abs() - size / 2;
        c.fill(
            match way {
                Way::Left => Rect::new(x + depth - 1, y + i, 2, 1),
                Way::Right => Rect::new(x - depth - 1, y + i, 2, 1),
                Way::Up => Rect::new(x + i, y + depth - 1, 1, 2),
                Way::Down => Rect::new(x + i, y - depth - 1, 1, 2),
            },
            color,
        );
    }
}

/// An arrow that goes around.
pub fn reload(c: &mut Canvas, r: Rect, ground: u32, color: u32) {
    let ring = Rect::new(r.x + r.w / 2 - 6, r.y + r.h / 2 - 6, 13, 13);
    c.outline(ring, 6, color);
    c.outline(ring.inset(1), 5, color);
    c.fill(Rect::new(ring.x + 7, ring.y - 1, 7, 6), ground);
    for i in 0..5 {
        c.fill(Rect::new(ring.x + 7 + i, ring.y - 2 + i, 1, 9 - 2 * i), color);
    }
}

/// Three lines: opens the places.
pub fn menu(c: &mut Canvas, r: Rect, color: u32) {
    (0..3).for_each(|n| c.fill(Rect::new(r.x + r.w / 2 - 7, r.y + r.h / 2 - 5 + n * 5, 14, 2), color));
}

/// How a view arranges files.
pub fn view(c: &mut Canvas, r: Rect, mode: ViewMode, color: u32) {
    let (x, y) = (r.x + r.w / 2 - 7, r.y + r.h / 2 - 6);
    match mode {
        ViewMode::List => (0..3).for_each(|n| {
            c.fill(Rect::new(x, y + n * 5, 2, 2), color);
            c.fill(Rect::new(x + 4, y + n * 5, 10, 2), color);
        }),
        ViewMode::Grid => (0..4).for_each(|n| c.round(Rect::new(x + n % 2 * 8, y + n / 2 * 7, 6, 5), 1, color)),
        ViewMode::Columns => (0..3).for_each(|n| c.fill(Rect::new(x + n * 5, y, 3, 12), color)),
    }
}
