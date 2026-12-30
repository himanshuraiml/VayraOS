//! Puts the picture on the screen together, one damaged part at a time.

use alloc::vec::Vec;

use vayra_user::gfx::{kit, Canvas, Font, Icon, Rect, WHITE};
use vayra_user::windows::{app, APPS, DOCK_APPS};
use vayra_user::*;

use crate::draw::{self, BlurWall};
use crate::{control, keys, launcher, menu, panel, BarItem, Desktop, Lock, Window, BAR, INSTALL, RADIUS, SHADOW, TITLE};

/// Rows put together at a time.
const TILE_ROWS: i32 = 64;
/// Most pixels of a wallpaper.
const MOST: usize = 1 << 21;

pub struct Screen {
    device: Cap,
    pixels: *mut u32,
    pub area: Rect,
    tile: Vec<u32>,
    /// As large as the screen, or empty if there is no memory for that.
    wallpaper: Vec<u32>,
    /// Small blurred copy of the wallpaper for frosted glass surfaces.
    pub blur: BlurWall,
    /// Lookup tables for software brightness and night light.
    luts_identity: bool,
    lut_r: [u8; 256],
    lut_g: [u8; 256],
    lut_b: [u8; 256],
    damage: Vec<Rect>,
}

impl Screen {
    pub fn open() -> Option<Self> {
        let (device, framebuffer) = env::screen()?;
        let (w, h) = device.screen_size().ok()?;
        let (pixels, bytes) = framebuffer.map_raw(true).ok()?;
        let count = w as usize * h as usize;
        let (luts_identity, lut_r, lut_g, lut_b) = draw::build_luts(100, false);
        (count > 0 && bytes >= count * 4).then(|| Self {
            device,
            pixels: pixels as *mut u32,
            area: Rect::new(0, 0, w as i32, h as i32),
            tile: alloc::vec![0; w as usize * TILE_ROWS as usize],
            wallpaper: Vec::new(),
            blur: BlurWall::default(),
            luts_identity,
            lut_r,
            lut_g,
            lut_b,
            damage: Vec::new(),
        })
    }

    pub fn set_wallpaper(&mut self, name: &str) {
        let (w, h) = (self.area.w as usize, self.area.h as usize);
        self.wallpaper = Vec::new(); // First, to have its memory for the new one.
        self.blur = BlurWall::default();
        let needed = (w * h + MOST) as u64 * 8;
        if free_memory() / 2 > needed {
            let picture = kit::picture(&alloc::format!("wall/{name}"), MOST);
            self.wallpaper = picture.map_or(Vec::new(), |p| p.covering(w, h));
            self.blur = BlurWall::build(&self.wallpaper, self.area.w, self.area.h);
        }
        self.add_damage(self.area);
    }

    pub fn set_color_adjust(&mut self, brightness: i32, night_light: bool) {
        let (id, lr, lg, lb) = draw::build_luts(brightness, night_light);
        if id == self.luts_identity && lr == self.lut_r && lg == self.lut_g && lb == self.lut_b {
            return;
        }
        self.luts_identity = id;
        self.lut_r = lr;
        self.lut_g = lg;
        self.lut_b = lb;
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
            compose(d, &mut tile, part);
            for row in 0..part.h {
                let to = (part.y + row) as usize * d.screen.area.w as usize + part.x as usize;
                let from = &tile[(row * part.w) as usize..][..part.w as usize];
                if d.screen.luts_identity {
                    unsafe { d.screen.pixels.add(to).copy_from_nonoverlapping(from.as_ptr(), from.len()) };
                } else {
                    let lr = &d.screen.lut_r;
                    let lg = &d.screen.lut_g;
                    let lb = &d.screen.lut_b;
                    let dst = unsafe { core::slice::from_raw_parts_mut(d.screen.pixels.add(to), part.w as usize) };
                    for (out, &px) in dst.iter_mut().zip(from.iter()) {
                        let r = lr[((px >> 16) & 0xFF) as usize] as u32;
                        let g = lg[((px >> 8) & 0xFF) as usize] as u32;
                        let b = lb[(px & 0xFF) as usize] as u32;
                        *out = (r << 16) | (g << 8) | b;
                    }
                }
            }
            y += part.h;
        }
        d.screen.tile = tile;
        let [x, y, w, h] = [area.x, area.y, area.w, area.h].map(|v| v as u32);
        let _ = d.screen.device.screen_flush(x, y, w, h);
    }
}

fn with_canvas<R>(tile: &mut [u32], part: Rect, f: impl FnOnce(&mut Canvas) -> R) -> R {
    let mut canvas = unsafe { Canvas::new(tile.as_mut_ptr(), part) };
    f(&mut canvas)
}

fn compose(d: &Desktop, tile: &mut [u32], part: Rect) {
    // Nothing below a window that covers this part can be seen.
    let windows = match d.lock.is_some() || d.phone && d.launcher.is_some() {
        true => &[][..], // The home screen, or locked
        false => &d.windows,
    };
    let covering = |w: &Window| {
        let solid = if d.phone || w.maximized || w.full { 0 } else { RADIUS };
        // All four corners are rounded, so subtract both top and bottom radii.
        w.shown() && Rect::new(w.frame.x, w.frame.y + solid, w.frame.w, w.frame.h - 2 * solid).covers(part)
    };
    let lowest = windows.iter().rposition(covering);
    if lowest.is_none() {
        let (wall, stride) = (&d.screen.wallpaper, d.screen.area.w as usize);
        with_canvas(tile, part, |c| match wall.is_empty() {
            true => c.fill(part, d.theme.ground),
            false => c.copy(part, |x, y, len| &wall[(part.y + y) as usize * stride + (part.x + x) as usize..][..len]),
        });
    }
    for (i, w) in windows.iter().enumerate().skip(lowest.unwrap_or(0)) {
        if w.shown() && !w.frame.inset(-SHADOW).intersect(part).is_empty() {
            window(d, tile, part, w, i + 1 == windows.len());
        }
    }
    if let Some(lock) = &d.lock {
        lock_screen(d, tile, part, lock);
        with_canvas(tile, part, |c| {
            keys::paint(d, c);
            cursor(d, c);
        });
        return;
    }
    if !d.is_full() {
        if d.launcher.is_some() {
            launcher::paint(d, tile, part);
        }
        bar(d, tile, part);
        match d.phone {
            true => with_canvas(tile, part, |c| navigation(d, c)),
            false => dock(d, tile, part),
        }
        panel::paint(d, tile, part);
        control::paint(d, tile, part);
        menu::paint(d, tile, part);
    }
    with_canvas(tile, part, |c| keys::paint(d, c));
    panel::paint_toast(d, tile, part);
    with_canvas(tile, part, |c| cursor(d, c));
}

fn lock_screen(d: &Desktop, tile: &mut [u32], part: Rect, lock: &Lock) {
    let t = d.theme;
    let s = d.screen.area;
    let (tint, alpha) = if t.is_light() { (t.bar, 132) } else { (t.ground, 118) };
    draw::frost_rect(&d.screen.blur, tile, part, part, s, tint, alpha);
    let mut c = unsafe { Canvas::new(tile.as_mut_ptr(), part) };
    let now = time::local(d.zone);
    let bottom = if d.keys.shown { d.keys_area().y } else { s.h };
    let top_y = (bottom / 8).clamp(32, 92);
    let date_r = Rect::new(0, top_y, s.w, 24);
    let clock_h = (bottom / 9).clamp(48, 72);
    let clock_r = Rect::new(0, top_y + 24, s.w, clock_h);
    let text_col = t.text;
    let muted_col = if d.screen.blur.is_empty() { t.muted } else { draw::hover_fill(t, t.text) };
    draw::strong_centered(&mut c, date_r, &time::date(now), muted_col);
    c.centered(clock_r, &time::clock(now), Font::Huge, text_col);

    // Round avatar, user name, and rounded password pill below the middle.
    let card = d.lock_card();
    let av_size = 72;
    let av = Rect::new(s.w / 2 - av_size / 2, card.y, av_size, av_size);
    draw::shadow(tile, part, part, av, av_size / 2, 12, 4, if t.is_light() { 40 } else { 80 });
    let mut c = unsafe { Canvas::new(tile.as_mut_ptr(), part) };
    c.circle(av.x + av_size / 2, av.y + av_size / 2, av_size / 2, t.button);
    c.outline(av, av_size / 2, draw::line_color(t));
    if let Some(ch) = d.user.chars().next() {
        let letter: alloc::string::String = ch.to_uppercase().collect();
        c.centered(av, &letter, Font::Title, WHITE);
    } else {
        let fg = WHITE;
        c.symbol(Rect::new(av.x + 18, av.y + 18, 36, 36), "user", fg, fg);
    }

    let uname = if d.user.is_empty() { "VayraOS" } else { d.user.as_str() };
    draw::strong_centered(&mut c, Rect::new(card.x, av.bottom() + 12, card.w, 24), uname, text_col);

    let field = d.lock_field();
    let (card_col, card_alpha) = draw::glass_card(t);
    c.round_alpha(field, field.h / 2, card_col, card_alpha);
    c.outline(field, field.h / 2, draw::focused_line(t));
    match lock.typed.len() {
        0 => c.centered(field, "Enter Password", Font::Ui, t.muted),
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
    c.centered(Rect::new(card.x, field.bottom() + 10, card.w, 26), text, Font::Ui, color);
}

fn cursor(d: &Desktop, c: &mut Canvas) {
    let name = alloc::format!("cursor/{}/{}", if d.theme.is_light() { "light" } else { "dark" }, d.cursor.name());
    c.emblem(d.cursor_area(), &name, kit::CURSOR);
}

fn draw_traffic_lights(d: &Desktop, c: &mut Canvas, f: Rect, focused: bool, hovered: bool) {
    let t = d.theme;
    let active = focused || hovered;
    let colors = [0xF4_3F5E, 0xF5_9E0B, 0x10_B981];
    let inks = [0x5B_0D1B, 0x5C_3800, 0x05_3B29];
    let inactive = if t.is_light() { 0xCB_D5E1 } else { 0x33_4155 };
    let cy = f.y + TITLE / 2;
    for (i, color) in colors.into_iter().enumerate() {
        let cx = f.x + 20 + 22 * i as i32;
        c.circle(cx, cy, 7, if active { color } else { inactive });
        if hovered {
            let ink = inks[i];
            match i {
                0 => {
                    for k in -3..=3 {
                        c.fill(Rect::new(cx + k, cy + k, 1, 1), ink);
                        c.fill(Rect::new(cx + k, cy - k, 1, 1), ink);
                    }
                }
                1 => c.fill(Rect::new(cx - 3, cy, 7, 1), ink),
                _ => {
                    c.fill(Rect::new(cx - 3, cy, 7, 1), ink);
                    c.fill(Rect::new(cx, cy - 3, 1, 7), ink);
                }
            }
        }
    }
}

fn window(d: &Desktop, tile: &mut [u32], part: Rect, w: &Window, focused: bool) {
    let t = d.theme;
    let f = w.frame;
    let rounded = !d.phone && !w.full && !w.maximized;
    let line = if focused { draw::focused_line(t) } else { draw::line_color(t) };
    let area = w.content_area(d.phone);
    let (cw, ch) = w.drawn;
    let pixels = w.pixels as *const u32;

    if rounded {
        let (spread, offset_y, peak) = match (focused, t.is_light()) {
            (true, true) => (18, 6, 58),
            (true, false) => (18, 6, 108),
            (false, true) => (12, 4, 34),
            (false, false) => (12, 4, 62),
        };
        draw::shadow(tile, part, part, f, RADIUS, spread, offset_y, peak);
        with_canvas(tile, part, |c| {
            let clip = c.clip();
            c.set_clip(Rect::new(f.x, f.y, f.w, TITLE).intersect(clip));
            let tall = Rect::new(f.x, f.y, f.w, f.h + 2 * RADIUS);
            // Title bar shares one tone with the window body below it.
            c.round(tall, RADIUS, t.window);
            c.outline(tall, RADIUS, line);
            c.set_clip(clip);

            draw_traffic_lights(d, c, f, focused, d.traffic_hover == Some(w.pid));
            let title = Rect::new(f.x + 84, f.y, (f.w - 2 * 84).max(0), TITLE);
            if focused {
                draw::strong_centered(c, title, &w.title, t.text);
            } else {
                c.centered(title, &w.title, Font::Ui, t.muted);
            }

            let side_h = (f.h - TITLE - RADIUS).max(0);
            c.fill(Rect::new(f.x, f.y + TITLE, 1, side_h), line);
            c.fill(Rect::new(f.right() - 1, f.y + TITLE, 1, side_h), line);

            let upper_h = (f.bottom() - RADIUS - area.y).max(0);
            let upper = Rect::new(area.x, area.y, area.w, upper_h);
            if !upper.is_empty() {
                if cw < upper.w || ch < upper.h {
                    c.fill(upper, t.window);
                }
                if !pixels.is_null() && cw > 0 && ch > 0 {
                    c.copy(Rect::new(upper.x, upper.y, cw.min(upper.w), ch.min(upper.h)), |x, y, len| {
                        unsafe { core::slice::from_raw_parts(pixels.add(y as usize * cw as usize + x as usize), len) }
                    });
                }
            }
        });
        draw::mask_lower_corners(tile, part, part, f, area, RADIUS, pixels, w.drawn, t.window, line);
        return;
    }

    with_canvas(tile, part, |c| {
        if !d.phone && !w.full {
            c.fill(Rect::new(f.x, f.y, f.w, TITLE), t.window);
            c.fill(Rect::new(f.x, f.y + TITLE - 1, f.w, 1), line);
            draw_traffic_lights(d, c, f, focused, d.traffic_hover == Some(w.pid));
            let title = Rect::new(f.x + 84, f.y, (f.w - 2 * 84).max(0), TITLE);
            if focused {
                draw::strong_centered(c, title, &w.title, t.text);
            } else {
                c.centered(title, &w.title, Font::Ui, t.muted);
            }
        }
        if cw < area.w || ch < area.h {
            c.fill(area, t.window);
        }
        if !pixels.is_null() && cw > 0 && ch > 0 {
            c.copy(Rect::new(area.x, area.y, cw.min(area.w), ch.min(area.h)), |x, y, len| {
                unsafe { core::slice::from_raw_parts(pixels.add(y as usize * cw as usize + x as usize), len) }
            });
        }
    });
}

fn bar(d: &Desktop, tile: &mut [u32], part: Rect) {
    let t = d.theme;
    let r = Rect::new(0, 0, d.screen.area.w, BAR);
    if part.intersect(r).is_empty() {
        return;
    }
    let tint_alpha = if t.is_light() { 200 } else { 190 };
    draw::frost_rect(&d.screen.blur, tile, part, part, r, t.bar, tint_alpha);
    with_canvas(tile, part, |c| {
        c.fill(Rect::new(0, BAR - 1, r.w, 1), draw::line_color(t));
        let y = (BAR - Font::Ui.height()) / 2;

        // Logo menu trigger and active app name.
        let logo = d.logo_button();
        if d.menu.open {
            c.round(logo, 6, t.accent_soft);
        } else if d.bar_hover == Some(BarItem::Logo) {
            c.round(logo, 6, draw::hover_fill(t, t.bar));
        }
        c.mark(Rect::new(8, (BAR - 22) / 2, 22, 22), t);

        let (app_name, win_title) = match d.top() {
            Some(w) => {
                let name = if w.app == "setup" {
                    "Setup"
                } else if w.app == "print" {
                    "Print"
                } else {
                    app(&w.app).map_or(w.app.as_str(), |a| a.title)
                };
                let extra = if w.title != name && !w.title.is_empty() { Some(w.title.as_str()) } else { None };
                (name, extra)
            }
            None => ("VayraOS", None),
        };
        let x = draw::strong_text(c, 38, y, app_name, t.text);

        // Right-side icons and date/time.
        let hover = d.bar_hover;
        let icon_pill = |c: &mut Canvas, item: BarItem, rect: Rect, active: bool| {
            if active {
                c.round(rect, 6, t.accent_soft);
            } else if hover == Some(item) {
                c.round(rect, 6, draw::hover_fill(t, t.bar));
            }
        };

        let clock_rect = d.clock_button();
        icon_pill(c, BarItem::Clock, clock_rect, d.panel.open.is_some());
        let now = time::local(d.zone);
        let clock = match d.phone {
            true => time::clock(now),
            false => alloc::format!("{}  {}", time::date(now), time::clock(now)),
        };
        if d.phone {
            c.centered(clock_rect, &clock, Font::Ui, t.text);
        } else {
            let tx = (r.w - 14 - Font::Ui.width(&clock)).max(clock_rect.x + 4);
            c.text(tx, y, &clock, Font::Ui, t.text);
        }

        panel::paint_bell(d, c, hover == Some(BarItem::Bell));

        let ctrl_r = d.control_button();
        icon_pill(c, BarItem::Control, ctrl_r, d.control.open);
        c.symbol(Rect::new(ctrl_r.x + (ctrl_r.w - 18) / 2, ctrl_r.y + (ctrl_r.h - 18) / 2, 18, 18), "control", t.text, t.accent);

        if let Some(sr) = d.search_button() {
            icon_pill(c, BarItem::Search, sr, d.launcher.is_some());
            c.symbol(Rect::new(sr.x + (sr.w - 17) / 2, sr.y + (sr.h - 17) / 2, 17, 17), "search", t.text, t.text);
        }

        if let Some(vr) = d.volume_button() {
            icon_pill(c, BarItem::Volume, vr, false);
            let icon = if d.muted || d.volume == 0 {
                "volume-off"
            } else if d.volume < 50 {
                "volume-low"
            } else {
                "volume"
            };
            let fg = if d.muted || d.volume == 0 { t.muted } else { t.text };
            c.symbol(Rect::new(vr.x + (vr.w - 18) / 2, vr.y + (vr.h - 18) / 2, 18, 18), icon, fg, t.accent);
        }

        let nr = d.network_button();
        icon_pill(c, BarItem::Network, nr, false);
        let (nicon, nfg) = if d.control.net.is_connected() {
            ("ethernet", t.text)
        } else {
            ("wifi-off", t.muted)
        };
        c.symbol(Rect::new(nr.x + (nr.w - 18) / 2, nr.y + (nr.h - 18) / 2, 18, 18), nicon, nfg, t.accent);

        if let Some(fr) = d.focus_button() {
            icon_pill(c, BarItem::Focus, fr, false);
            c.symbol(Rect::new(fr.x + (fr.w - 16) / 2, fr.y + (fr.h - 16) / 2, 16, 16), "moon", t.accent, t.accent);
        }

        keys::paint_sign(d, c);

        let mut end = d.bar_left_icon_edge() - 8;
        if let Some(kc) = d.keyboard_chip() {
            end = end.min(kc.x - 8);
        }
        if let Some((chip, text)) = d.link_chip() {
            c.round(chip, 9, t.card);
            c.outline(chip, 9, draw::line_color(t));
            c.circle(chip.x + 14, BAR / 2, 4, 0x28_C840);
            c.text(chip.x + 24, y, &text, Font::Ui, t.text);
            end = end.min(chip.x - 10);
        }
        if let Some(chip) = d.install_chip() {
            c.round_across(chip, 9, 0x1D_4ED8, 0x08_91B2);
            c.centered(chip, INSTALL, Font::Ui, WHITE);
            end = end.min(chip.x - 10);
        }
        if let Some(title) = win_title {
            let room = Rect::new(x + 14, 0, (end - x - 14).max(0), BAR);
            if !room.is_empty() {
                c.label(room, title, Font::Ui, t.muted);
            }
        }
    });
}

fn dock(d: &Desktop, tile: &mut [u32], part: Rect) {
    let t = d.theme;
    let area = d.dock_area();
    if part.intersect(Rect::new(0, area.y - 38, d.screen.area.w, d.screen.area.h - (area.y - 38))).is_empty() {
        return;
    }
    let peak = if t.is_light() { 44 } else { 80 };
    draw::shadow(tile, part, part, area, 18, 14, 4, peak);
    let tint_alpha = if t.is_light() { 196 } else { 188 };
    draw::frost_round(&d.screen.blur, tile, part, part, area, 18, t.bar, tint_alpha, 255);
    let mut c = unsafe { Canvas::new(tile.as_mut_ptr(), part) };
    let line = draw::line_color(t);
    c.outline(area, 18, line);

    let show_hover = d.launcher.is_none() && d.panel.open.is_none() && !d.control.open && !d.menu.open;
    let hovered = if show_hover { d.dock_hover } else { None };
    let top_app = d.top().map(|w| w.app.as_str());

    let launcher_r = d.dock_icon(0);
    let draw_r = if hovered == Some(0) { launcher_r.inset(-2).moved(0, -4) } else { launcher_r };
    c.icon(draw_r, Icon::Launcher, t);

    let shown = DOCK_APPS.min(APPS.len());
    for (i, app) in APPS[..shown].iter().enumerate() {
        let base_r = d.dock_icon(i + 1);
        let r = if hovered == Some(i + 1) { base_r.inset(-2).moved(0, -4) } else { base_r };
        c.icon(r, app.icon, t);
        if d.windows.iter().any(|w| w.app == app.name) {
            let dot_col = if top_app == Some(app.name) { t.accent } else { t.muted };
            c.circle(base_r.x + base_r.w / 2, base_r.bottom() + 6, 2, dot_col);
        }
    }

    // Small label pill above the hovered dock icon.
    if let Some(idx) = hovered {
        let name = if idx == 0 {
            "Launcher"
        } else if let Some(app) = APPS.get(idx - 1) {
            app.title
        } else {
            return;
        };
        let icon_r = d.dock_icon(idx);
        let pw = Font::Ui.width(name) + 20;
        let px = (icon_r.x + (icon_r.w - pw) / 2).clamp(8, d.screen.area.w - pw - 8);
        let pill = Rect::new(px, area.y - 32, pw, 24);
        let (card_col, card_alpha) = draw::glass_card(t);
        c.round_alpha(pill, 8, card_col, card_alpha.max(220));
        c.outline(pill, 8, line);
        c.centered(pill, name, Font::Ui, t.text);
    }
}

fn navigation(d: &Desktop, c: &mut Canvas) {
    let t = d.theme;
    let bar_r = d.navigation_button(0).union(d.navigation_button(2));
    c.fill(bar_r, t.bar);
    c.fill(Rect::new(bar_r.x, bar_r.y, bar_r.w, 1), draw::line_color(t));
    let enabled = [true, d.windows.len() > 1, d.top().is_some()];
    for (i, label) in ["Home", "Switch", "Close"].into_iter().enumerate() {
        let color = if enabled[i] { t.text } else { t.muted };
        c.centered(d.navigation_button(i), label, Font::Ui, color);
    }
}
