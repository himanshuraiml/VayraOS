//! The logo menu at the top left of the bar.

use vayra_user::gfx::{Canvas, Font, Rect};
use vayra_user::ui::key;
use vayra_user::time_ms;

use crate::draw::{self, Motion};
use crate::{Desktop, BAR};

const MENU_W: i32 = 224;
const ROW_H: i32 = 30;
const SEP_H: i32 = 9;
const PAD: i32 = 6;
const SLIDE_PX: i32 = 6;
const SHADOW_SPREAD: i32 = 14;
const SHADOW_Y: i32 = 4;

const ITEMS: [(&str, &str); 6] = [
    ("info", "About this computer"),
    ("settings", "Settings"),
    ("refresh", "Software Update"),
    ("lock", "Lock"),
    ("restart", "Restart"),
    ("power", "Shut down"),
];

#[derive(Default)]
pub struct LogoMenu {
    pub open: bool,
    pub selected: usize,
    pub motion: Motion,
}

impl Desktop {
    pub fn logo_button(&self) -> Rect {
        Rect::new(4, 4, 30, BAR - 8)
    }

    pub fn menu_area(&self) -> Rect {
        let h = PAD * 2 + ITEMS.len() as i32 * ROW_H + 2 * SEP_H;
        Rect::new(6, BAR + 4, MENU_W, h)
    }

    fn menu_row(&self, i: usize) -> Rect {
        let area = self.menu_area();
        let seps = match i {
            0 => 0,
            1 | 2 => 1,
            _ => 2,
        };
        Rect::new(area.x + 6, area.y + PAD + i as i32 * ROW_H + seps * SEP_H, area.w - 12, ROW_H)
    }

    pub fn menu_damage_rect(&self) -> Rect {
        let base = self.menu_area();
        let moved = base.moved(0, -SLIDE_PX);
        draw::shadow_bounds(base, SHADOW_SPREAD, SHADOW_Y)
            .union(draw::shadow_bounds(moved, SHADOW_SPREAD, SHADOW_Y))
    }

    pub fn damage_menu(&mut self) {
        self.screen.add_damage(self.menu_damage_rect());
        self.damage_bar();
    }

    pub fn menu_covers(&self, x: i32, y: i32) -> bool {
        self.menu.open && self.menu_area().contains(x, y)
    }

    pub fn set_menu(&mut self, open: bool) {
        if self.menu.open == open {
            return;
        }
        if open {
            self.set_launcher(None);
            self.set_panel(None);
            self.set_control(false);
            self.menu.selected = 0;
            self.menu.motion.start(time_ms());
        } else {
            self.menu.motion.stop();
        }
        self.menu.open = open;
        self.damage_menu();
    }

    pub fn menu_tick(&mut self, now: u64) {
        if self.menu.open && self.menu.motion.is_active() {
            self.menu.motion.tick(now);
            self.damage_menu();
        }
    }

    pub fn menu_hover(&mut self, x: i32, y: i32) {
        if !self.menu.open {
            return;
        }
        if let Some(i) = (0..ITEMS.len()).find(|i| self.menu_row(*i).contains(x, y)) {
            if i != self.menu.selected {
                self.menu.selected = i;
                self.damage_menu();
            }
        }
    }

    pub fn menu_press(&mut self, x: i32, y: i32) -> bool {
        if self.logo_button().contains(x, y) {
            self.set_menu(!self.menu.open);
            return true;
        }
        if !self.menu.open {
            return false;
        }
        if !self.menu_area().contains(x, y) {
            self.set_menu(false);
            return false;
        }
        if let Some(i) = (0..ITEMS.len()).find(|i| self.menu_row(*i).contains(x, y)) {
            self.menu_choose(i);
        }
        true
    }

    pub fn menu_key(&mut self, code: i32) {
        match code {
            key::ESC => self.set_menu(false),
            key::UP => {
                self.menu.selected = (self.menu.selected + ITEMS.len() - 1) % ITEMS.len();
                self.damage_menu();
            }
            key::DOWN => {
                self.menu.selected = (self.menu.selected + 1) % ITEMS.len();
                self.damage_menu();
            }
            key::HOME => {
                self.menu.selected = 0;
                self.damage_menu();
            }
            key::END => {
                self.menu.selected = ITEMS.len() - 1;
                self.damage_menu();
            }
            key::ENTER | 57 /* Space */ => self.menu_choose(self.menu.selected),
            _ => {}
        }
    }

    fn menu_choose(&mut self, i: usize) {
        self.set_menu(false);
        match i {
            0 => self.launch("settings", &["about".into()], &[]),
            1 => self.launch("settings", &[], &[]),
            2 => self.launch("settings", &["update".into()], &[]),
            3 => self.leave(0),
            4 => self.leave(1),
            5 => self.leave(2),
            _ => {}
        }
    }
}

pub fn paint(d: &Desktop, tile: &mut [u32], part: Rect) {
    if !d.menu.open {
        return;
    }
    let t = d.theme;
    let progress = d.menu.motion.progress(time_ms());
    let dy = -(((255 - progress) * SLIDE_PX as u32 / 255) as i32);
    let clip = part.intersect(Rect::new(0, BAR, d.screen.area.w, d.screen.area.h - BAR));
    if clip.is_empty() {
        return;
    }

    let area = d.menu_area().moved(0, dy);
    let peak = if t.is_light() { 48 * progress / 255 } else { 88 * progress / 255 };
    draw::shadow(tile, part, clip, area, 12, SHADOW_SPREAD, SHADOW_Y, peak);
    draw::frost_round(&d.screen.blur, tile, part, clip, area, 12, t.bar, 206, 255);
    let mut canvas = unsafe { Canvas::new(tile.as_mut_ptr(), part) };
    canvas.set_clip(clip);
    let c = &mut canvas;
    let line = draw::line_color(t);
    c.outline(area, 12, line);

    for (i, (icon, label)) in ITEMS.into_iter().enumerate() {
        let r = d.menu_row(i).moved(0, dy);
        let selected = i == d.menu.selected;
        if selected {
            c.round(r, 7, t.accent_soft);
        }
        let fg = t.text;
        c.symbol(Rect::new(r.x + 8, r.y + (r.h - 16) / 2, 16, 16), icon, fg, if selected { t.accent } else { fg });
        c.label(Rect::new(r.x + 32, r.y, r.w - 40, r.h), label, Font::Ui, fg);
        if i == 0 || i == 2 {
            let sy = r.bottom() + SEP_H / 2;
            c.fill(Rect::new(area.x + 12, sy, area.w - 24, 1), line);
        }
    }
}
