//! Settings: the theme, and facts about this machine.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::string::String;

use vayra_user::gfx::theme::THEMES;
use vayra_user::gfx::{Font, Rect};
use vayra_user::ui::{self, App, Ui};
use vayra_user::windows::{encode, request};
use vayra_user::*;

entry!(main);

struct Settings {
    problem: Option<String>,
}

fn main(_: u64) -> u32 {
    ui::run("settings", (560, 440), None, &mut Settings { problem: None })
}

impl App for Settings {
    fn frame(&mut self, ui: &mut Ui) {
        let t = ui.theme;
        let mut area = ui.area.inset(18);
        let title = area.cut_top(36);
        ui.canvas.label(title, "Theme", Font::Title, t.text);
        let columns = if area.w < 420 { 2 } else { 4 };
        let w = area.w / columns;
        let rows = area.cut_top(104 * (4 / columns) + 8);
        for (i, theme) in THEMES.iter().enumerate() {
            let (x, y) = (i as i32 % columns * w, i as i32 / columns * 104);
            let r = Rect::new(rows.x + x, rows.y + y, w - 8, 96);
            ui.canvas.round(r, 10, t.card);
            let chosen = core::ptr::eq(theme, t);
            ui.canvas.outline(r, 10, if chosen { t.accent } else { t.border });
            let sample = Rect::new(r.x + 8, r.y + 8, r.w - 16, 48);
            ui.canvas.round_gradient(sample, 6, theme.wall_top, theme.wall_bottom);
            ui.canvas.round(sample.inset(12), 4, theme.window);
            ui.canvas.circle(sample.x + 24, sample.y + 24, 5, theme.accent);
            let label = Rect::new(r.x, r.y + 60, r.w, 30);
            ui.canvas.centered(label, theme.name, Font::Ui, t.text);
            if ui.pressed(r).is_some() && !chosen {
                self.problem = settings::save_theme(i).err();
                if let Some(server) = env::windows() {
                    let _ = server.send(&encode(request::THEME, &[i as i32], &[]));
                }
            }
        }
        if let Some(problem) = &self.problem {
            let line = area.cut_top(26);
            let text = format!("The theme is not kept: {problem}");
            ui.canvas.label(line, &text, Font::Ui, t.amber);
        }
        let title = area.cut_top(36);
        ui.canvas.label(title, "About", Font::Title, t.text);
        let (free, total) = memory();
        let storage = files::usage().map_or("none".into(), |u| {
            let [free, total] = [u.free_blocks, u.total_blocks].map(|b| ui::size(b * 4096));
            format!("{free} free of {total}")
        });
        let facts = [
            ("System", format!("VayraOS {}", env!("CARGO_PKG_VERSION"))),
            ("Processor", format!("{} cores", cpu_count())),
            ("Memory", format!("{} free of {}", ui::size(free), ui::size(total))),
            ("Storage", storage),
            ("Date", time::date(unix_time())),
        ];
        for (name, value) in facts {
            let line = area.cut_top(26);
            ui.canvas.label(Rect::new(line.x, line.y, 100, line.h), name, Font::Ui, t.muted);
            let room = Rect::new(line.x + 110, line.y, line.w - 110, line.h);
            ui.canvas.label(room, &value, Font::Ui, t.text);
        }
    }
}
