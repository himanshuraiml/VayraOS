//! Puts the picture on the screen together, one damaged part at a time.

use alloc::vec::Vec;

use vayra_user::gfx::theme::Theme;
use vayra_user::gfx::{mix, Canvas, Font, Icon, Rect, WHITE};
use vayra_user::windows::APPS;
use vayra_user::*;

use crate::{Desktop, Lock, Window, BAR, RADIUS, SHADOW, TITLE};

/// Rows put together at a time.
const TILE_ROWS: i32 = 64;
const CURSOR: [&[u8]; 17] = [
    b"X",
    b"XX",
    b"X.X",
    b"X..X",
    b"X...X",
    b"X....X",
    b"X.....X",
    b"X......X",
    b"X.......X",
    b"X........X",
    b"X.....XXXXX",
    b"X..X..X",
    b"X.X X..X",
    b"XX  X..X",
    b"X    X..X",
    b"     X..X",
    b"      XX",
];
pub const CURSOR_SIZE: (i32, i32) = (11, 17);

pub struct Screen {
    device: Cap,
    pixels: *mut u32,
    pub area: Rect,
    tile: Vec<u32>,
    /// The background at half size.
    wallpaper: Vec<u32>,
    damage: Vec<Rect>,
}

impl Screen {
    pub fn open() -> Option<Self> {
        let (device, framebuffer) = env::screen()?;
        let (w, h) = device.screen_size().ok()?;
        let (pixels, bytes) = framebuffer.map_raw(true).ok()?;
        let count = w as usize * h as usize;
        (count > 0 && bytes >= count * 4).then(|| Self {
            device,
            pixels: pixels as *mut u32,
            area: Rect::new(0, 0, w as i32, h as i32),
            tile: alloc::vec![0; w as usize * TILE_ROWS as usize],
            wallpaper: Vec::new(),
            damage: Vec::new(),
        })
    }

    pub fn set_theme(&mut self, t: &Theme) {
        let (w, h) = ((self.area.w + 1) / 2, (self.area.h + 1) / 2);
        self.wallpaper.clear();
        self.wallpaper.reserve_exact((w * h) as usize);
        let glows = [(w / 4, h / 3, t.glow1), (w * 4 / 5, h * 3 / 4, t.glow2)];
        let reach = (w.max(h) as i64 / 2).pow(2);
        for y in 0..h {
            let row = mix(t.wall_bottom, t.wall_top, (y * 255 / h) as u32);
            for x in 0..w {
                let mut color = row;
                for (gx, gy, glow) in glows {
                    let distance = ((x - gx) as i64).pow(2) + ((y - gy) as i64).pow(2);
                    if distance < reach {
                        let near = (reach - distance) * 255 / reach;
                        color = mix(glow, color, (near * near / 255 * 90 / 255) as u32);
                    }
                }
                self.wallpaper.push(color);
            }
        }
        self.add_damage(self.area);
    }

    pub fn add_damage(&mut self, r: Rect) {
        let mut r = r.intersect(self.area);
        if r.is_empty() {
            return;
        }
        // Parts that overlap become one, so nothing is drawn twice.
        while let Some(i) = self.damage.iter().position(|d| !d.intersect(r).is_empty()) {
            r = r.union(self.damage.swap_remove(i));
        }
        self.damage.push(r);
        if self.damage.len() > 8 {
            let all = self.damage.drain(..).fold(Rect::default(), Rect::union);
            self.damage.push(all);
        }
    }
}

pub fn paint(d: &mut Desktop) {
    for area in core::mem::take(&mut d.screen.damage) {
        let mut tile = core::mem::take(&mut d.screen.tile);
        let mut y = area.y;
        while y < area.bottom() {
            let part = Rect::new(area.x, y, area.w, TILE_ROWS.min(area.bottom() - y));
            let mut canvas = unsafe { Canvas::new(tile.as_mut_ptr(), part) };
            compose(d, &mut canvas, part);
            for row in 0..part.h {
                let to = (part.y + row) as usize * d.screen.area.w as usize + part.x as usize;
                let from = &tile[(row * part.w) as usize..][..part.w as usize];
                unsafe { d.screen.pixels.add(to).copy_from_nonoverlapping(from.as_ptr(), from.len()) };
            }
            y += part.h;
        }
        d.screen.tile = tile;
        let [x, y, w, h] = [area.x, area.y, area.w, area.h].map(|v| v as u32);
        let _ = d.screen.device.screen_flush(x, y, w, h);
    }
}

fn compose(d: &Desktop, c: &mut Canvas, part: Rect) {
    // Nothing below a window that covers this part can be seen.
    let windows = match d.lock.is_some() || d.phone && d.launcher.is_some() {
        true => &[][..], // The home screen, or locked
        false => &d.windows,
    };
    let covering = |w: &Window| {
        let solid = if d.phone || w.maximized { 0 } else { RADIUS };
        w.shown() && Rect::new(w.frame.x, w.frame.y + solid, w.frame.w, w.frame.h - solid).covers(part)
    };
    let lowest = windows.iter().rposition(covering);
    if lowest.is_none() {
        let half = (d.screen.area.w as usize + 1) / 2;
        let wall = &d.screen.wallpaper;
        for y in part.y..part.bottom() {
            let row = &wall[(y as usize / 2) * half..][..half];
            let mut line = [0; 256];
            let mut x = part.x;
            while x < part.right() {
                let n = (part.right() - x).min(256);
                (0..n).for_each(|i| line[i as usize] = row[(x + i) as usize / 2]);
                c.copy(Rect::new(x, y, n, 1), |dx, _, len| &line[dx as usize..][..len]);
                x += n;
            }
        }
    }
    for (i, w) in windows.iter().enumerate().skip(lowest.unwrap_or(0)) {
        if w.shown() && !w.frame.inset(-SHADOW).intersect(part).is_empty() {
            window(d, c, w, i + 1 == windows.len());
        }
    }
    if let Some(lock) = &d.lock {
        lock_screen(d, c, lock);
        return cursor(d, c);
    }
    if d.launcher.is_some() {
        launcher(d, c);
    }
    bar(d, c);
    match d.phone {
        true => navigation(d, c),
        false => dock(d, c),
    }
    if let Some((text, _)) = &d.notice {
        let r = d.notice_area(text);
        c.round(r, 10, d.theme.card);
        c.outline(r, 10, d.theme.amber);
        c.centered(r.inset(10), text, Font::Ui, d.theme.text);
    }
    cursor(d, c);
}

fn lock_screen(d: &Desktop, c: &mut Canvas, lock: &Lock) {
    let t = d.theme;
    let card = d.lock_card();
    c.round(card, 16, t.window);
    c.outline(card, 16, t.border);
    let mut r = card.inset(24);
    let now = time::local(d.zone);
    c.centered(r.cut_top(34), &time::clock(now), Font::Title, t.text);
    c.centered(r.cut_top(30), &time::date(now), Font::Ui, t.muted);
    r.cut_top(12);
    let field = r.cut_top(38);
    c.round(field, 8, t.sidebar);
    c.outline(field, 8, t.accent);
    match lock.typed.len() {
        0 => c.centered(field, "Password", Font::Ui, t.muted),
        n => {
            let shown = n.min(24) as i32;
            let left = field.x + (field.w - shown * 12) / 2 + 6;
            (0..shown).for_each(|i| c.circle(left + i * 12, field.y + field.h / 2, 4, t.text));
        }
    }
    let (text, color) = match lock.checking {
        true => ("Checking ...", t.muted),
        false => (lock.message, t.amber),
    };
    r.cut_top(8);
    c.centered(r.cut_top(30), text, Font::Ui, color);
}

fn cursor(d: &Desktop, c: &mut Canvas) {
    for (y, row) in CURSOR.iter().enumerate() {
        for (x, dot) in row.iter().enumerate().filter(|(_, dot)| **dot != b' ') {
            let at = Rect::new(d.mouse.0 + x as i32, d.mouse.1 + y as i32, 1, 1);
            c.fill(at, if *dot == b'X' { 0x10_1010 } else { WHITE });
        }
    }
}

fn window(d: &Desktop, c: &mut Canvas, w: &Window, focused: bool) {
    let t = d.theme;
    let f = w.frame;
    if !d.phone {
        if !w.maximized {
            let clip = c.clip();
            let outside = [
                Rect::new(f.x - SHADOW, f.y - SHADOW, f.w + 2 * SHADOW, SHADOW),
                Rect::new(f.x - SHADOW, f.bottom(), f.w + 2 * SHADOW, SHADOW),
                Rect::new(f.x - SHADOW, f.y, SHADOW, f.h),
                Rect::new(f.right(), f.y, SHADOW, f.h),
            ];
            for side in outside {
                c.set_clip(side.intersect(clip));
                for (grow, alpha) in [(SHADOW, 18), (SHADOW * 2 / 3, 24), (SHADOW / 3, 34)] {
                    c.round_alpha(f.inset(-grow), RADIUS + grow, 0, alpha);
                }
            }
            c.set_clip(clip);
        }
        // Round only at the top: the content below has square corners.
        let radius = if w.maximized { 0 } else { RADIUS };
        let clip = c.clip();
        c.set_clip(f.intersect(clip));
        let tall = Rect::new(f.x, f.y, f.w, f.h + 2 * RADIUS);
        let edge = if focused { t.accent } else { t.border };
        c.round(tall, radius, t.sidebar);
        c.outline(tall, radius, edge);
        c.fill(Rect::new(f.x, f.bottom() - 1, f.w, 1), edge);
        c.set_clip(clip);
        for (i, color) in [0xFF_5F57, 0xFE_BC2E, 0x28_C840].into_iter().enumerate() {
            let color = if focused { color } else { t.border };
            c.circle(f.x + 20 + 22 * i as i32, f.y + TITLE / 2, 7, color);
        }
        let color = if focused { t.text } else { t.muted };
        let title = Rect::new(f.x + 84, f.y, f.w - 2 * 84, TITLE);
        c.centered(title, &w.title, Font::Ui, color);
    }
    let area = w.content_area(d.phone);
    let (cw, ch) = w.drawn;
    if cw < area.w || ch < area.h {
        c.fill(area, t.window);
    }
    let pixels = w.pixels as *const u32;
    c.copy(Rect::new(area.x, area.y, cw.min(area.w), ch.min(area.h)), |x, y, len| {
        // The app shares at least `cw * ch` pixels (checked when it sent them).
        unsafe { core::slice::from_raw_parts(pixels.add(y as usize * cw as usize + x as usize), len) }
    });
}

fn bar(d: &Desktop, c: &mut Canvas) {
    let t = d.theme;
    let r = Rect::new(0, 0, d.screen.area.w, BAR);
    c.fill(r, t.bar);
    c.fill(Rect::new(0, BAR - 1, r.w, 1), t.border);
    let y = (BAR - Font::Ui.height()) / 2;
    let now = time::local(d.zone);
    let clock = match d.phone {
        true => time::clock(now),
        false => alloc::format!("{}   {}", time::date(now), time::clock(now)),
    };
    c.text(r.w - 14 - Font::Ui.width(&clock), y, &clock, Font::Ui, t.text);
    c.circle(20, BAR / 2, 5, t.accent);
    let x = c.text(34, y, "VayraOS", Font::Ui, t.text);
    let mut end = r.w / 2 + 18;
    if let Some((chip, text)) = d.link_chip() {
        c.round(chip, 9, t.card);
        c.outline(chip, 9, t.border);
        c.circle(chip.x + 14, BAR / 2, 4, 0x28_C840);
        c.text(chip.x + 24, y, &text, Font::Ui, t.text);
        end = end.min(chip.x - 10);
    }
    if let Some(w) = d.top() {
        let room = Rect::new(x + 18, 0, (end - x - 18).max(0), BAR);
        c.label(room, &w.title, Font::Ui, t.muted);
    }
}

fn dock(d: &Desktop, c: &mut Canvas) {
    let area = d.dock_area();
    c.round_alpha(area, 18, d.theme.bar, 225);
    c.outline(area, 18, d.theme.border);
    c.icon(d.dock_icon(0), Icon::Launcher);
    for (i, app) in APPS.iter().enumerate() {
        let r = d.dock_icon(i + 1);
        c.icon(r, app.icon);
        if d.windows.iter().any(|w| w.app == app.name) {
            c.circle(r.x + r.w / 2, r.bottom() + 5, 2, d.theme.accent);
        }
    }
}

fn navigation(d: &Desktop, c: &mut Canvas) {
    let t = d.theme;
    c.fill(d.navigation_button(0).union(d.navigation_button(2)), t.bar);
    let enabled = [true, d.windows.len() > 1, d.top().is_some()];
    for (i, label) in ["Home", "Switch", "Close"].into_iter().enumerate() {
        let color = if enabled[i] { t.text } else { t.border };
        c.centered(d.navigation_button(i), label, Font::Ui, color);
    }
}

fn launcher(d: &Desktop, c: &mut Canvas) {
    let t = d.theme;
    let area = d.launcher_area();
    if !d.phone {
        c.round(area, 18, t.bar);
        c.outline(area, 18, t.border);
    }
    for (i, app) in APPS.iter().enumerate() {
        let cell = d.launcher_cell(i);
        if d.launcher == Some(i) && !d.phone {
            c.round(cell.inset(4), 12, t.accent_soft);
        }
        c.icon(Rect::new(cell.x + (cell.w - 56) / 2, cell.y + 14, 56, 56), app.icon);
        let label = Rect::new(cell.x, cell.y + 76, cell.w, 24);
        let color = if d.phone { WHITE } else { t.text };
        c.centered(label, app.title, Font::Ui, color);
    }
}
