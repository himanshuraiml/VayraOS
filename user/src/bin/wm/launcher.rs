//! The launcher: Spotlight search combined with a Launchpad grid on desktop,
//! and the home screen on phones.

use alloc::string::String;
use alloc::vec::Vec;

use vayra_user::gfx::{Canvas, Font, Rect, WHITE};
use vayra_user::ui::key;
use vayra_user::windows::{APPS, DOCK_APPS, SETTINGS_PAGES};
use vayra_user::time_ms;

use crate::draw::{self, Motion};
use crate::{Desktop, EXITS};

const LAUNCHER_W: i32 = 560;
const PAD: i32 = 16;
const SEARCH_H: i32 = 44;
const CELL_H: i32 = 96;
const PHONE_CELL_H: i32 = 112;
const EXIT_H: i32 = 36;
const MAX_SHOWN: usize = 12;
const MAX_QUERY: usize = 64;
const SLIDE_PX: i32 = 10;
const SHADOW_SPREAD: i32 = 20;
const SHADOW_Y: i32 = 6;

#[derive(Clone, Copy)]
pub enum Entry {
    App(usize),
    Setting(usize),
}

#[derive(Default)]
pub struct Launcher {
    pub query: String,
    pub motion: Motion,
}

fn contains_ci(haystack: &str, needle: &str) -> bool {
    let n = needle.to_ascii_lowercase();
    haystack.to_ascii_lowercase().contains(&n)
}

pub fn results(query: &str, phone: bool) -> Vec<Entry> {
    let shown = DOCK_APPS.min(APPS.len());
    let q = query.trim();
    if phone || q.is_empty() {
        return (0..shown).map(Entry::App).collect();
    }
    let mut out = Vec::new();
    for i in 0..shown {
        if contains_ci(APPS[i].title, q) || contains_ci(APPS[i].name, q) {
            out.push(Entry::App(i));
        }
    }
    for (i, (id, title, _, _, words)) in SETTINGS_PAGES.iter().enumerate() {
        if contains_ci(title, q) || contains_ci(id, q) || contains_ci(words, q) {
            out.push(Entry::Setting(i));
        }
    }
    out.truncate(MAX_SHOWN);
    out
}

impl Desktop {
    pub fn launcher_area(&self) -> Rect {
        if self.phone {
            return self.work_area();
        }
        let work = self.work_area();
        let w = LAUNCHER_W.min(work.w - 24);
        let h = (PAD + SEARCH_H + 12 + 3 * CELL_H + 12 + 1 + 11 + EXIT_H + PAD).min(work.h - 16);
        Rect::new(work.x + (work.w - w) / 2, work.y + (work.h - h) / 2, w, h)
    }

    pub fn launcher_damage_rect(&self) -> Rect {
        let base = self.launcher_area();
        if self.phone {
            return base;
        }
        let moved = base.moved(0, SLIDE_PX);
        draw::shadow_bounds(base, SHADOW_SPREAD, SHADOW_Y)
            .union(draw::shadow_bounds(moved, SHADOW_SPREAD, SHADOW_Y))
    }

    fn launcher_search(&self) -> Rect {
        let r = self.launcher_area();
        Rect::new(r.x + PAD, r.y + PAD, r.w - 2 * PAD, SEARCH_H)
    }

    pub fn launcher_cell(&self, i: usize) -> Rect {
        if self.phone {
            // Keeps the 3-column home grid geometry used by existing phone tests.
            let r = self.launcher_area().inset(14);
            let w = r.w / 3;
            return Rect::new(r.x + i as i32 % 3 * w, r.y + i as i32 / 3 * PHONE_CELL_H, w, PHONE_CELL_H);
        }
        let r = self.launcher_area();
        let gx = r.x + PAD;
        let gy = r.y + PAD + SEARCH_H + 12;
        let w = (r.w - 2 * PAD) / 4;
        Rect::new(gx + i as i32 % 4 * w, gy + i as i32 / 4 * CELL_H, w, CELL_H)
    }

    pub fn launcher_exit(&self, i: usize) -> Rect {
        if self.phone {
            let r = self.launcher_area().inset(14);
            let w = (r.w - 16) / 3;
            return Rect::new(r.x + i as i32 * (w + 8), r.bottom() - EXIT_H, w, EXIT_H);
        }
        let r = self.launcher_area();
        let rx = r.x + PAD;
        let rw = r.w - 2 * PAD;
        let w = (rw - 16) / 3;
        Rect::new(rx + i as i32 * (w + 8), r.bottom() - PAD - EXIT_H, w, EXIT_H)
    }

    pub fn set_launcher(&mut self, selected: Option<usize>) {
        let was_open = self.launcher.is_some();
        let now_open = selected.is_some();
        if now_open {
            self.set_panel(None);
            self.set_control(false);
            self.set_menu(false);
            if !was_open {
                self.launcher_state.query.clear();
                if !self.phone {
                    self.launcher_state.motion.start(time_ms());
                }
            }
        } else {
            self.launcher_state.motion.stop();
            self.launcher_state.query.clear();
        }
        if self.launcher != selected || was_open != now_open {
            self.launcher = selected;
            self.screen.add_damage(self.launcher_damage_rect());
            self.damage_bar();
        }
    }

    pub fn toggle_launcher(&mut self) {
        self.set_launcher(if self.launcher.is_some() { None } else { Some(0) });
    }

    pub fn launcher_tick(&mut self, now: u64) {
        if self.launcher.is_some() && self.launcher_state.motion.is_active() {
            self.launcher_state.motion.tick(now);
            self.screen.add_damage(self.launcher_damage_rect());
        }
    }

    pub fn launcher_hover(&mut self, x: i32, y: i32) {
        if self.launcher.is_none() || self.phone {
            return;
        }
        let items = results(&self.launcher_state.query, false);
        let n = items.len();
        let hit = (0..n)
            .find(|i| self.launcher_cell(*i).contains(x, y))
            .or_else(|| (0..EXITS.len()).find(|i| self.launcher_exit(*i).contains(x, y)).map(|i| n + i));
        if let Some(sel) = hit {
            if self.launcher != Some(sel) {
                self.launcher = Some(sel);
                self.screen.add_damage(self.launcher_damage_rect());
            }
        }
    }

    pub fn launcher_press(&mut self, x: i32, y: i32) -> bool {
        if self.launcher.is_none() {
            return false;
        }
        let items = results(&self.launcher_state.query, self.phone);
        if let Some(i) = (0..items.len()).find(|i| self.launcher_cell(*i).contains(x, y)) {
            self.open_entry(items[i]);
            return true;
        }
        if let Some(i) = (0..EXITS.len()).find(|i| self.launcher_exit(*i).contains(x, y)) {
            self.leave(i);
            return true;
        }
        if !self.phone && !self.launcher_area().contains(x, y) {
            self.set_launcher(None);
        }
        true
    }

    pub fn launcher_key(&mut self, code: i32, text: &str, selected: usize) {
        let items = results(&self.launcher_state.query, self.phone);
        let n = items.len();
        let cols = if self.phone { 3 } else { 4 };
        match code {
            key::ESC if !self.phone => self.set_launcher(None),
            key::ENTER => {
                if selected >= n {
                    if n > 0 || selected > 0 {
                        self.leave(selected - n);
                    }
                } else if let Some(entry) = items.get(selected).copied() {
                    self.open_entry(entry);
                }
            }
            key::BACKSPACE if !self.phone => {
                if self.launcher_state.query.pop().is_some() {
                    self.launcher = Some(0);
                    self.screen.add_damage(self.launcher_damage_rect());
                }
            }
            key::LEFT => self.set_launcher(Some(selected.saturating_sub(1))),
            key::RIGHT => self.set_launcher(Some((selected + 1).min(n + EXITS.len() - 1))),
            key::UP => {
                let to = if selected >= n {
                    if n == 0 {
                        selected
                    } else {
                        let col = selected - n;
                        let last_row = (n - 1) / cols * cols;
                        (last_row + col).min(n - 1)
                    }
                } else if selected >= cols {
                    selected - cols
                } else {
                    selected
                };
                self.set_launcher(Some(to));
            }
            key::DOWN => {
                let to = if n == 0 {
                    selected
                } else if selected + cols < n {
                    selected + cols
                } else if selected < n {
                    let col = (selected % cols).min(EXITS.len() - 1);
                    n + col
                } else {
                    selected
                };
                self.set_launcher(Some(to));
            }
            _ if !self.phone && !text.is_empty() => {
                let mut added = false;
                for c in text.chars() {
                    if !c.is_control() && self.launcher_state.query.chars().count() < MAX_QUERY {
                        self.launcher_state.query.push(c);
                        added = true;
                    }
                }
                if added {
                    self.launcher = Some(0);
                    self.screen.add_damage(self.launcher_damage_rect());
                }
            }
            _ => {}
        }
    }

    fn open_entry(&mut self, entry: Entry) {
        match entry {
            Entry::App(i) => self.launch(APPS[i].name, &[], &[]),
            Entry::Setting(i) => {
                let arg = SETTINGS_PAGES[i].0;
                self.launch("settings", &[arg.into()], &[]);
            }
        }
    }
}

pub fn paint(d: &Desktop, tile: &mut [u32], part: Rect) {
    let Some(selected) = d.launcher else { return };
    let t = d.theme;
    let items = results(&d.launcher_state.query, d.phone);
    let n = items.len();
    let exit_icons = ["lock", "restart", "power"];

    if d.phone {
        // Frosted home screen over the wallpaper keeps the grid readable in every theme.
        let area = d.launcher_area();
        let tint = if t.is_light() { t.bar } else { t.ground };
        draw::frost_round(&d.screen.blur, tile, part, part, area, 0, tint, 110, 255);
        for i in 0..EXITS.len() {
            let r = d.launcher_exit(i);
            let bg = if selected == n + i { t.accent_soft } else { t.bar };
            draw::frost_round(&d.screen.blur, tile, part, part, r, 10, bg, 195, 255);
        }
        let mut canvas = unsafe { Canvas::new(tile.as_mut_ptr(), part) };
        let c = &mut canvas;
        for (i, entry) in items.iter().enumerate() {
            if let Entry::App(idx) = *entry {
                let cell = d.launcher_cell(i);
                let app = &APPS[idx];
                c.icon(Rect::new(cell.x + (cell.w - 56) / 2, cell.y + 14, 56, 56), app.icon, t);
                let label = Rect::new(cell.x, cell.y + 76, cell.w, 24);
                c.centered(label, app.title, Font::Ui, if t.is_light() { t.text } else { WHITE });
            }
        }
        let line = draw::line_color(t);
        for (i, name) in EXITS.iter().enumerate() {
            let r = d.launcher_exit(i);
            c.outline(r, 10, line);
            c.centered(r, name, Font::Ui, t.text);
        }
        return;
    }

    let progress = d.launcher_state.motion.progress(time_ms());
    let dy = ((255 - progress) * SLIDE_PX as u32 / 255) as i32;
    let area = d.launcher_area().moved(0, dy);
    let peak = if t.is_light() { 56 * progress / 255 } else { 96 * progress / 255 };
    draw::shadow(tile, part, part, area, 18, SHADOW_SPREAD, SHADOW_Y, peak);
    draw::frost_round(&d.screen.blur, tile, part, part, area, 18, t.bar, 206, 255);
    let mut canvas = unsafe { Canvas::new(tile.as_mut_ptr(), part) };
    let c = &mut canvas;
    let line = draw::line_color(t);
    c.outline(area, 18, line);

    // Search field at the top.
    let search = d.launcher_search().moved(0, dy);
    let (card_col, card_alpha) = draw::glass_card(t);
    c.round_alpha(search, 10, card_col, card_alpha);
    c.outline(search, 10, line);
    c.symbol(Rect::new(search.x + 12, search.y + (search.h - 18) / 2, 18, 18), "search", t.muted, t.muted);
    let tx = search.x + 38;
    let text_room = (search.right() - tx - 12).max(0);
    if d.launcher_state.query.is_empty() {
        c.label(Rect::new(tx, search.y, text_room, search.h), "Search apps and settings", Font::Ui, t.muted);
        c.fill(Rect::new(tx, search.y + 12, 1, search.h - 24), t.accent);
    } else {
        let q = &d.launcher_state.query;
        let qw = Font::Ui.width(q);
        let text_y = search.y + (search.h - Font::Ui.height()) / 2;
        if qw <= text_room {
            let end_x = c.text(tx, text_y, q, Font::Ui, t.text);
            c.fill(Rect::new(end_x + 1, search.y + 12, 1, search.h - 24), t.accent);
        } else {
            c.label(Rect::new(tx, search.y, text_room, search.h), q, Font::Ui, t.text);
        }
    }

    // 4-column grid of apps and matching Settings pages.
    if items.is_empty() {
        let empty = Rect::new(area.x + PAD, search.bottom() + 12, area.w - 2 * PAD, 3 * CELL_H);
        let cx = empty.x + empty.w / 2;
        let cy = empty.y + empty.h / 2 - 28;
        c.symbol(Rect::new(cx - 18, cy, 36, 36), "search", t.muted, t.muted);
        draw::strong_centered(c, Rect::new(empty.x, cy + 44, empty.w, 22), "Nothing found", t.text);
        draw::small_centered(c, Rect::new(empty.x, cy + 68, empty.w, 18), "Try another app or setting name.", t.muted);
    } else {
        for (i, entry) in items.iter().enumerate() {
            let cell = d.launcher_cell(i).moved(0, dy);
            if selected == i {
                c.round(cell.inset(4), 12, t.accent_soft);
            }
            let icon_r = Rect::new(cell.x + (cell.w - 50) / 2, cell.y + 10, 50, 50);
            match *entry {
                Entry::App(idx) => {
                    let app = &APPS[idx];
                    c.icon(icon_r, app.icon, t);
                    c.centered(Rect::new(cell.x + 4, cell.y + 66, cell.w - 8, 22), app.title, Font::Ui, t.text);
                }
                Entry::Setting(idx) => {
                    let (_, title, icon, colors, _) = SETTINGS_PAGES[idx];
                    c.tile(icon_r, icon, colors);
                    c.centered(Rect::new(cell.x + 4, cell.y + 62, cell.w - 8, 20), title, Font::Ui, t.text);
                    draw::small_centered(c, Rect::new(cell.x + 4, cell.y + 79, cell.w - 8, 14), "Settings", t.muted);
                }
            }
        }
    }

    // Divider and Lock / Restart / Shut down buttons.
    let div_y = area.bottom() - PAD - EXIT_H - 12;
    c.fill(Rect::new(area.x + PAD, div_y, area.w - 2 * PAD, 1), line);
    for (i, name) in EXITS.iter().enumerate() {
        let r = d.launcher_exit(i).moved(0, dy);
        let is_sel = selected == n + i;
        if is_sel {
            c.round(r, 9, t.accent_soft);
        } else {
            c.round_alpha(r, 9, card_col, card_alpha);
            c.outline(r, 9, line);
        }
        let icon_w = 16;
        let gap = 6;
        let total = icon_w + gap + Font::Ui.width(name);
        let sx = r.x + (r.w - total) / 2;
        c.symbol(Rect::new(sx, r.y + (r.h - icon_w) / 2, icon_w, icon_w), exit_icons[i], t.text, t.text);
        let ty = r.y + (r.h - Font::Ui.height()) / 2;
        c.text(sx + icon_w + gap, ty, name, Font::Ui, t.text);
    }
}
