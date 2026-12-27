//! Activity: what is running and how much memory it uses.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use vayra_user::gfx::{Font, Rect};
use vayra_user::ui::{self, App, Event, Ui};
use vayra_user::windows::{encode, request};
use vayra_user::*;

entry!(main);

const ROW: i32 = 30;
const REFRESH_MS: u64 = 2000;

struct Activity {
    running: Vec<ProcInfo>,
    first: usize,
    selected: Option<u32>,
}

fn main(_: u64) -> u32 {
    let mut app = Activity {
        running: processes().unwrap_or_default(),
        first: 0,
        selected: None,
    };
    ui::run("activity", (520, 440), None, &mut app)
}

impl Activity {
    /// Whether it was started from the desktop, directly or not, so that it can be ended.
    fn is_app(&self, mut pid: u32) -> bool {
        let parent = |pid| self.running.iter().find(|p| p.pid == pid).map(|p| p.parent);
        let Some(desktop) = parent(vayra_user::pid() as u32) else { return false };
        while let Some(p) = parent(pid) {
            if p == desktop {
                return true;
            }
            pid = p;
        }
        false
    }
}

fn name(p: &ProcInfo) -> String {
    let end = p.name.iter().position(|b| *b == 0).unwrap_or(p.name.len());
    let name = String::from_utf8_lossy(&p.name[..end]).into_owned();
    match name.as_str() {
        "kernel" => "Kernel".into(),
        "init" => "System start".into(),
        "fsd" => "File storage".into(),
        "soundd" => "Sound".into(),
        "wm" => "Desktop".into(),
        "sh" => "Shell".into(),
        n => windows::app(n).map_or(name.clone(), |a| a.title.into()),
    }
}

impl App for Activity {
    fn frame(&mut self, ui: &mut Ui) {
        if matches!(ui.event, Event::Tick | Event::Focus) {
            self.running = processes().unwrap_or_default();
        }
        ui.wake_in(REFRESH_MS);
        let t = ui.theme;
        let mut area = ui.area;
        let (free, total) = memory();
        let used = total.saturating_sub(free);
        let top = area.cut_top(74).inset(14);
        ui.text(top.x, top.y, "Memory");
        let amount = format!("{} of {} used", ui::size(used), ui::size(total));
        ui.muted(top.right() - Font::Ui.width(&amount), top.y, &amount);
        let bar = Rect::new(top.x, top.y + 28, top.w, 10);
        ui.canvas.round(bar, 5, t.card);
        let w = (bar.w as u64 * used / total.max(1)) as i32;
        ui.canvas.round(Rect::new(bar.x, bar.y, w.max(10), bar.h), 5, t.accent);

        let mut bottom = area.cut_bottom(50).inset(10);
        bottom = Rect::new(bottom.right() - 110, bottom.y, 110, bottom.h);
        let visible = (area.h / ROW).max(1) as usize;
        ui::scroll(ui, &mut self.first, visible, self.running.len());
        for (row, p) in self.running.iter().skip(self.first).take(visible).enumerate() {
            let r = Rect::new(0, area.y + row as i32 * ROW, area.w, ROW);
            if ui.pressed(r).is_some() {
                self.selected = Some(p.pid);
            }
            if self.selected == Some(p.pid) {
                ui.canvas.round(r.inset(2), 6, t.accent_soft);
            }
            let y = r.y + (ROW - Font::Ui.height()) / 2;
            ui.text(16, y, &name(p));
            if p.active != 0 {
                ui.canvas.circle(area.w - 170, r.y + ROW / 2, 4, t.green);
            }
            let size = ui::size(p.memory_kib as u64 * 1024);
            ui.muted(area.w - 16 - Font::Ui.width(&size), y, &size);
        }
        ui.scrollbar(area, self.first, visible, self.running.len());
        let app = self.selected.filter(|p| self.is_app(*p));
        if ui.button(bottom, "End program", app.is_some()) {
            if let (Some(pid), Some(server)) = (app, env::windows()) {
                let _ = server.send(&encode(request::END, &[pid as i32], &[]));
                self.selected = None;
                sleep_ms(50);
                self.running = processes().unwrap_or_default();
            }
        }
    }
}
