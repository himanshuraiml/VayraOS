//! Personal pages: Appearance, Wallpaper, Display, Sound and Focus.

use alloc::format;
use alloc::string::String;

use vayra_user::form::{self, Page};
use vayra_user::gfx::theme::THEMES;
use vayra_user::gfx::{Font, Rect};
use vayra_user::settings::WALLPAPERS;
use vayra_user::ui::key;
use vayra_user::windows::request;
use vayra_user::*;

use crate::{tell_desktop, Place, Settings};

impl Settings {
    pub(crate) fn appearance(&mut self, p: &mut Page) {
        p.caption("Theme");
        if let Some(i) = p.themes(&mut self.samples) {
            self.keep(settings::save_theme(i));
            tell_desktop(request::THEME, i as i32);
        }
        p.group(1);
        let name = self.wallpaper.map_or("Goes with the theme", |n| WALLPAPERS[n].1);
        let (_, icon, colors, _) = Place::Wallpaper.info();
        if p.link(|ui, r| ui.canvas.tile(r, icon, colors), "Wallpaper", name) {
            self.go(Place::Wallpaper);
        }
    }

    pub(crate) fn wallpapers(&mut self, p: &mut Page) {
        let t = p.theme();
        let own = settings::wallpaper_of(THEMES.iter().position(|x| core::ptr::eq(x, t)).unwrap_or(0));
        let mut to = self.wallpaper;
        p.group(1);
        if p.toggle("Use the wallpaper of the theme", self.wallpaper.is_none()) {
            to = if self.wallpaper.is_none() { Some(own) } else { None };
        }
        p.caption("Wallpapers");
        let columns = if p.width() < 340 { 1 } else { 2 };
        let gap = 16;
        let inner_w = (p.width() - 28).max(80);
        let cell_w = ((inner_w - gap * (columns - 1)) / columns).max(60);
        let sample_h = cell_w * 9 / 16;
        let step = sample_h + 36;
        let lines = (WALLPAPERS.len() as i32 + columns - 1) / columns;
        let inside = p.card(lines * step + 16);
        for (i, (_, name)) in WALLPAPERS.iter().enumerate() {
            let (col, row) = (i as i32 % columns, i as i32 / columns);
            let sample = Rect::new(inside.x + col * (cell_w + gap), inside.y + row * step, cell_w, sample_h);
            let hit = Rect { h: step - 6, ..sample };
            let over = p.ui.is_over(hit);
            self.samples.draw(p.ui, sample, i);
            p.ui.canvas.round_corners(sample, 10, form::grounds(t).1);
            let shown = self.wallpaper.unwrap_or(own) == i;
            form::frame_sample_r(p.ui, sample, 10, shown);
            if over && !shown {
                p.ui.canvas.outline(sample.inset(-1), 11, t.border);
            }
            let color = if shown { t.accent } else { t.text };
            let font = if shown { Font::Strong } else { Font::Ui };
            p.ui.canvas.centered(Rect::new(sample.x, sample.bottom() + 6, sample.w, 22), name, font, color);
            if p.ui.pressed(hit).is_some() {
                to = Some(i);
            }
        }
        if to != self.wallpaper {
            self.wallpaper = to;
            self.keep(settings::save_wallpaper(to));
            tell_desktop(request::WALLPAPER, 0);
        }
    }

    pub(crate) fn display(&mut self, p: &mut Page) {
        let t = p.theme();
        let before = self.brightness;
        let step = match p.ui.key().filter(|_| !self.search_focused).map(|k| k.code) {
            Some(key::LEFT) => -5,
            Some(key::RIGHT) => 5,
            _ => 0,
        };
        p.caption("Display");
        p.group(2);
        let (r, _) = p.row();
        p.ui.canvas.label(Rect::new(r.x, r.y, 76, r.h), "Brightness", Font::Ui, t.text);
        let text = format!("{} %", self.brightness);
        let text_w = Font::Ui.width(&text).max(38);
        let left_icon_x = r.x + 84;
        let right_icon_x = r.right() - text_w - 28;
        p.ui.canvas.symbol(Rect::new(left_icon_x, r.y + (r.h - 16) / 2, 16, 16), "sun-low", t.muted, t.muted);
        p.ui.canvas.symbol(Rect::new(right_icon_x, r.y + (r.h - 16) / 2, 16, 16), "sun", t.muted, t.muted);
        let slider_r = Rect::new(left_icon_x + 20, r.y, (right_icon_x - left_icon_x - 24).max(24), r.h);

        let mut pct = ((self.brightness - 30) * 100 + 35) / 70;
        let old_pct = pct;
        let done = p.ui.slider(slider_r, &mut pct, &mut self.brightness_sliding);
        let mut brightness = self.brightness;
        if pct != old_pct {
            brightness = (30 + (pct * 70 + 50) / 100).clamp(30, 100);
        }
        if step != 0 {
            brightness = (brightness + step).clamp(30, 100);
        }
        self.brightness = brightness;
        if brightness != before {
            tell_desktop(request::BRIGHTNESS, brightness);
        }
        if done || step != 0 {
            self.keep(settings::save_brightness(brightness));
        }
        let text = format!("{brightness} %");
        p.ui.canvas.label(Rect::new(r.right() - text_w, r.y, text_w, r.h), &text, Font::Ui, t.muted);

        if p.toggle("Night light", self.night_light) {
            self.night_light = !self.night_light;
            self.keep(settings::save_night_light(self.night_light));
            tell_desktop(request::NIGHT_LIGHT, self.night_light as i32);
        }
        p.note("Brightness dims the picture, not the backlight.");

        p.group(1);
        let res = match self.screen_size {
            Some((w, h)) => format!("{w} x {h}"),
            None => "Unknown".into(),
        };
        p.value("Resolution", &res);
    }

    pub(crate) fn sound(&mut self, p: &mut Page) {
        if env::sound().is_none() {
            p.group(1);
            p.value("Output", "No sound device");
            return;
        }
        let t = p.theme();
        let before = self.volume;
        let step = match p.ui.key().filter(|_| !self.search_focused).map(|k| k.code) {
            Some(key::LEFT) => -5,
            Some(key::RIGHT) => 5,
            _ => 0,
        };
        p.caption("Output");
        p.group(1);
        let (r, _) = p.row();
        p.ui.canvas.label(Rect::new(r.x, r.y, 64, r.h), "Volume", Font::Ui, t.text);
        let is_silent = self.muted || self.volume == 0;
        let status = if is_silent { String::from("Muted") } else { format!("{} %", self.volume) };
        let status_w = Font::Ui.width("Muted").max(Font::Ui.width(&status)).max(42);
        let mute_r = Rect::new(r.x + 68, r.y + (r.h - 32) / 2, 32, 32);
        let right_icon_x = r.right() - status_w - 28;
        let mute_icon = if is_silent { "volume-off" } else { "volume-low" };
        let mute_tip = if is_silent { "Unmute" } else { "Mute" };
        if p.ui.icon_button(mute_r, mute_icon, mute_tip, true, self.muted) {
            if is_silent {
                // The keyboard and the Control Centre mute without changing the volume.
                let before = self.volume_before_mute.take().unwrap_or(50);
                let restored = if self.volume > 0 { self.volume } else { before.clamp(1, 100) };
                self.volume = restored;
                self.muted = false;
                tell_desktop(request::VOLUME, restored);
                self.keep(settings::save_volume(restored));
            } else {
                self.volume_before_mute = Some(self.volume);
                self.volume = 0;
                self.muted = false;
                tell_desktop(request::VOLUME, 0);
                self.keep(settings::save_volume(0));
            }
        }
        p.ui.canvas.symbol(Rect::new(right_icon_x, r.y + (r.h - 16) / 2, 16, 16), "volume", t.muted, t.muted);
        let slider_r = Rect::new(mute_r.right() + 2, r.y, (right_icon_x - mute_r.right() - 6).max(24), r.h);
        let mut volume = (self.volume + step).clamp(0, 100);
        let done = p.ui.slider(slider_r, &mut volume, &mut self.sliding);
        self.volume = volume;
        if volume != before {
            self.muted = false;
            if volume > 0 {
                self.volume_before_mute = None;
            }
            tell_desktop(request::VOLUME, volume);
        }
        if done || step != 0 {
            self.keep(settings::save_volume(volume));
        }
        let status = if self.muted || volume == 0 { String::from("Muted") } else { format!("{volume} %") };
        p.ui.canvas.label(Rect::new(r.right() - status_w, r.y, status_w, r.h), &status, Font::Ui, t.muted);
        p.note("The volume keys of the keyboard change it, too.");
    }

    pub(crate) fn focus_page(&mut self, p: &mut Page) {
        let t = p.theme();
        let r = p.card(68);
        let (dot, state_text, colors) = if self.focus {
            (t.accent, "On", Place::Focus.info().2)
        } else {
            (t.muted, "Off", (0x94_A3B8, 0x47_5569))
        };
        p.ui.canvas.tile(Rect::new(r.x, r.y, 40, 40), "moon", colors);
        p.ui.canvas.label(Rect::new(r.x + 54, r.y, (r.w - 54).max(0), 20), "Focus", Font::Strong, t.text);
        p.ui.canvas.circle(r.x + 59, r.y + 30, 4, dot);
        p.ui.canvas.label(Rect::new(r.x + 69, r.y + 20, (r.w - 69).max(0), 20), state_text, Font::Small, t.muted);

        p.group(1);
        if p.toggle("Focus", self.focus) {
            self.focus = !self.focus;
            self.keep(settings::save_focus(self.focus));
            tell_desktop(request::FOCUS, self.focus as i32);
        }
        p.note("When Focus is on, pop-ups are held back. Notices stay behind the bell in the bar.");
    }
}
