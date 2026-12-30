//! Activity: what is running and how much memory it uses.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use vayra_user::gfx::{mix, Font, Icon, Rect};
use vayra_user::ui::{self, key, App, Event, Field, Ui};
use vayra_user::windows::{encode, request};
use vayra_user::*;

entry!(main);

const ROW: i32 = 32;
const REFRESH_MS: u64 = 2000;
const MAX_HISTORY: usize = 40;
const PAD: i32 = 12;

#[derive(Clone, Copy, PartialEq, Eq)]
enum SortCol {
    Name,
    Memory,
    State,
}

struct Entry {
    info: ProcInfo,
    raw_name: String,
    friendly: String,
    is_app: bool,
    app_icon: Option<Icon>,
}

struct Activity {
    running: Vec<ProcInfo>,
    memory: (u64, u64),
    history: Vec<u8>,
    cpu_cores: u64,
    first: usize,
    selected: Option<u32>,
    sort_col: SortCol,
    sort_asc: bool,
    search: Field,
    search_focused: bool,
    search_rect: Rect,
    confirm_end: Option<(u32, String)>,
}

fn main(_: u64) -> u32 {
    let mut app = Activity {
        running: Vec::new(),
        memory: (0, 0),
        history: Vec::new(),
        cpu_cores: cpu_count().max(1),
        first: 0,
        selected: None,
        sort_col: SortCol::Memory,
        sort_asc: false,
        search: Field::default(),
        search_focused: false,
        search_rect: Rect::default(),
        confirm_end: None,
    };
    app.refresh();
    ui::run("activity", (580, 460), None, &mut app)
}

fn raw_name(p: &ProcInfo) -> String {
    let end = p.name.iter().position(|b| *b == 0).unwrap_or(p.name.len());
    String::from_utf8_lossy(&p.name[..end]).into_owned()
}

fn friendly_name(raw: &str) -> String {
    match raw {
        "kernel" => "Kernel".into(),
        "init" => "System start".into(),
        "fsd" => "File storage".into(),
        "soundd" => "Sound".into(),
        "netd" => "Network".into(),
        "sysd" => "System updates".into(),
        "updated" => "Update service".into(),
        "linkd" => "Device link".into(),
        "wm" => "Desktop".into(),
        "sh" => "Shell".into(),
        "webload" => "Web loader".into(),
        "websock" => "Web socket".into(),
        "websound" => "Web sound".into(),
        "webscript" => "Web script".into(),
        "decoder" => "Media decoder".into(),
        "pdfread" => "PDF reader".into(),
        "unrar" => "Archive helper".into(),
        n => windows::app(n).map_or_else(|| String::from(raw), |a| String::from(a.title)),
    }
}

fn system_symbol(raw: &str) -> &'static str {
    match raw {
        "kernel" => "shield",
        "init" | "sysd" => "control",
        "fsd" => "storage",
        "soundd" | "websound" => "volume",
        "netd" | "websock" => "wifi",
        "updated" => "refresh",
        "linkd" => "phone-link",
        "wm" => "windows",
        "sh" => "terminal",
        "webload" | "webscript" => "globe",
        "decoder" => "film",
        "pdfread" => "document",
        "unrar" => "archive",
        _ => "laptop",
    }
}

impl Activity {
    fn refresh(&mut self) {
        self.running = processes().unwrap_or_default();
        let (free, total) = memory();
        self.memory = (free, total);
        let used = total.saturating_sub(free);
        let pct = (used.saturating_mul(100) / total.max(1)).min(100) as u8;
        if self.history.len() >= MAX_HISTORY {
            self.history.remove(0);
        }
        self.history.push(pct);
        if self.selected.is_some_and(|pid| !self.running.iter().any(|p| p.pid == pid)) {
            self.selected = None;
        }
    }

    /// Whether it was started from the desktop, directly or not, so that it can be ended.
    fn is_app(&self, mut pid: u32) -> bool {
        let parent = |pid| self.running.iter().find(|p| p.pid == pid).map(|p| p.parent);
        let Some(desktop) = parent(vayra_user::pid() as u32) else { return false };
        for _ in 0..self.running.len() {
            match parent(pid) {
                Some(p) if p == desktop => return true,
                Some(p) => pid = p,
                None => return false,
            }
        }
        false
    }

    fn entries(&self) -> Vec<Entry> {
        let query = self.search.text.trim().to_lowercase();
        let mut out: Vec<Entry> = self
            .running
            .iter()
            .filter_map(|&info| {
                let raw = raw_name(&info);
                let friendly = friendly_name(&raw);
                if !query.is_empty()
                    && !friendly.to_lowercase().contains(&query)
                    && !raw.to_lowercase().contains(&query)
                {
                    return None;
                }
                let app_icon = windows::app(&raw).map(|a| a.icon);
                let is_app = self.is_app(info.pid);
                Some(Entry { info, raw_name: raw, friendly, is_app, app_icon })
            })
            .collect();
        let asc = self.sort_asc;
        out.sort_by(|a, b| {
            let ord = match self.sort_col {
                SortCol::Name => a.friendly.to_lowercase().cmp(&b.friendly.to_lowercase()),
                SortCol::Memory => a.info.memory_kib.cmp(&b.info.memory_kib),
                SortCol::State => (a.info.active != 0).cmp(&(b.info.active != 0)),
            };
            let ord = if asc { ord } else { ord.reverse() };
            ord.then_with(|| a.friendly.to_lowercase().cmp(&b.friendly.to_lowercase()))
                .then_with(|| a.info.pid.cmp(&b.info.pid))
        });
        out
    }

    fn meter(&self, ui: &mut Ui, r: Rect, pct: i32) {
        let t = ui.theme;
        let pct = pct.clamp(0, 100);
        let radius = r.h / 2;
        ui.canvas.round(r, radius, t.line);
        let fill_w = (r.w as i64 * pct as i64 / 100) as i32;
        if fill_w > 0 {
            let w = fill_w.max(r.h).min(r.w);
            let full = Rect { w, ..r };
            if pct > 90 {
                ui.canvas.round(full, radius, 0xF4_3F5E);
            } else {
                ui.canvas.round_across(full, radius, t.button, mix(t.accent, t.button, 96));
            }
        }
    }

    fn sparkline(&self, ui: &mut Ui, r: Rect, high: bool) {
        if r.w < 8 || r.h < 6 || self.history.is_empty() {
            return;
        }
        let t = ui.theme;
        let color = if high { 0xF4_3F5E } else { t.accent };
        ui.canvas.fill(Rect::new(r.x, r.bottom() - 1, r.w, 1), t.line);
        let n = self.history.len();
        let slots = (MAX_HISTORY - 1) as i32;
        let start_slot = slots - (n as i32 - 1).min(slots);
        let point = |idx: usize| {
            let slot = start_slot + idx as i32;
            let x = r.x + r.w.saturating_sub(1) * slot / slots;
            let pct = self.history[idx].min(100) as i32;
            let y = r.bottom() - 2 - (r.h - 4).max(1) * pct / 100;
            (x, y)
        };
        if n == 1 {
            let (x, y) = point(0);
            ui.canvas.circle(x, y, 2, color);
            return;
        }
        for i in 1..n {
            let (x0, y0) = point(i - 1);
            let (x1, y1) = point(i);
            ui.canvas.line_width(x0, y0, x1, y1, 1.5, color);
        }
    }

    fn draw_cards(&self, area: &mut Rect, ui: &mut Ui) {
        let t = ui.theme;
        let (free, total) = self.memory;
        let used = total.saturating_sub(free);
        let pct = (used.saturating_mul(100) / total.max(1)).min(100) as i32;

        if area.h < 280 || area.w < 400 {
            let strip = area.cut_top(40);
            ui.canvas.fill(strip, t.sidebar);
            ui.canvas.fill(Rect::new(strip.x, strip.bottom() - 1, strip.w, 1), t.line);
            let summary = format!("Memory {pct}%");
            let text_w = Font::Small.width(&summary);
            ui.canvas.label(
                Rect::new(strip.x + PAD, strip.y, text_w, strip.h),
                &summary,
                Font::Small,
                t.text,
            );
            let meter_x = strip.x + PAD + text_w + 12;
            let meter_w = (strip.right() - PAD - meter_x).max(0);
            if meter_w >= 24 {
                self.meter(ui, Rect::new(meter_x, strip.y + (strip.h - 6) / 2, meter_w, 6), pct);
            }
            return;
        }

        let band = area.cut_top(132).inset(PAD);
        let gap = 12;
        let cw = (band.w - gap) / 2;
        let cpu_card = Rect::new(band.x, band.y, cw, band.h);
        let mem_card = Rect::new(band.x + cw + gap, band.y, band.right() - (band.x + cw + gap), band.h);
        ui.canvas.round(cpu_card, 12, t.card);
        ui.canvas.round(mem_card, 12, t.card);

        // The kernel does not count how busy the processor is, so only what is known.
        let ci = cpu_card.inset(12);
        let ch = Font::Strong.height();
        ui.canvas.label(Rect::new(ci.x, ci.y, ci.w, ch), "Processor", Font::Strong, t.text);
        let cores = if self.cpu_cores == 1 { "1 core".into() } else { format!("{} cores", self.cpu_cores) };
        ui.canvas.label(Rect::new(ci.x, ci.y + ch + 8, ci.w, Font::Title.height()), &cores, Font::Title, t.text);
        let active = self.running.iter().filter(|p| p.active != 0).count();
        let sub_h = Font::Small.height();
        ui.canvas.label(Rect::new(ci.x, ci.bottom() - sub_h, ci.w, sub_h), &format!("{active} programs running now"), Font::Small, t.muted);

        // Memory card: percentage, thin meter, live history sparkline while open, and used/total.
        let mi = mem_card.inset(12);
        let pct_text = format!("{pct}%");
        let pct_w = Font::Strong.width(&pct_text);
        ui.canvas.label(Rect::new(mi.x, mi.y, (mi.w - pct_w - 8).max(0), ch), "Memory", Font::Strong, t.text);
        ui.canvas.label(Rect::new(mi.right() - pct_w, mi.y, pct_w, ch), &pct_text, Font::Strong, t.text);
        let meter_r = Rect::new(mi.x, mi.y + ch + 6, mi.w, 6);
        self.meter(ui, meter_r, pct);
        let sub_h = Font::Small.height();
        let spark_y = meter_r.bottom() + 6;
        let spark_h = (mi.bottom() - sub_h - 4 - spark_y).max(0);
        if spark_h >= 8 {
            self.sparkline(ui, Rect::new(mi.x, spark_y, mi.w, spark_h), pct > 90);
        }
        let amount = format!("{} of {}", ui::size(used), ui::size(total));
        ui.canvas.label(Rect::new(mi.x, mi.bottom() - sub_h, mi.w, sub_h), &amount, Font::Small, t.muted);
    }

    fn draw_search_bar(&mut self, area: &mut Rect, ui: &mut Ui) -> Rect {
        let bar = area.cut_top(40);
        let sw = (bar.w - 2 * PAD).clamp(80, 240);
        let search_r = Rect::new(bar.x + PAD, bar.y + 4, sw, 32);

        // Mirror ui.search focus because ui.search leaves key events in place.
        if self.search_rect != search_r {
            self.search_focused = false;
            self.search_rect = search_r;
        }
        match ui.event {
            Event::Down { x, y, .. } => self.search_focused = search_r.contains(x, y),
            Event::Key(k) if self.search_focused && k.code == key::ESC && self.search.text.is_empty() => {
                self.search_focused = false;
            }
            _ => {}
        }
        let was_focused = self.search_focused;
        if ui.search(search_r, &mut self.search, "Search programs") {
            self.first = 0;
        }
        if was_focused && ui.key().is_some() {
            ui.event = Event::None;
        }
        bar
    }

    fn heading(&mut self, ui: &mut Ui, r: Rect, label: &str, col: SortCol, align_right: bool) {
        let t = ui.theme;
        let over = ui.is_over(r);
        if over {
            ui.canvas.round(r.inset(2), 6, t.hover);
        }
        let active = self.sort_col == col;
        let color = if active || over { t.text } else { t.muted };
        let icon_w = if active { 14 } else { 0 };
        let tw = Font::Small.width(label);
        if align_right {
            let right = r.right() - 6;
            let text_x = (right - icon_w - tw).max(r.x + 4);
            ui.canvas.label(Rect::new(text_x, r.y, tw.min((right - icon_w - text_x).max(0)), r.h), label, Font::Small, color);
            if active {
                let icon = if self.sort_asc { "chevron-up" } else { "chevron-down" };
                ui.canvas.symbol(Rect::new(right - 12, r.y + (r.h - 12) / 2, 12, 12), icon, color, color);
            }
        } else {
            let x = r.x + 8;
            let shown_w = tw.min((r.w - 16 - icon_w).max(0));
            ui.canvas.label(Rect::new(x, r.y, shown_w, r.h), label, Font::Small, color);
            if active && x + shown_w + 14 <= r.right() {
                let icon = if self.sort_asc { "chevron-up" } else { "chevron-down" };
                ui.canvas.symbol(Rect::new(x + shown_w + 4, r.y + (r.h - 12) / 2, 12, 12), icon, color, color);
            }
        }
        if ui.pressed(r).is_some() {
            if self.sort_col == col {
                self.sort_asc = !self.sort_asc;
            } else {
                self.sort_col = col;
                self.sort_asc = col == SortCol::Name;
            }
            self.first = 0;
        }
    }

    fn answer_dialog(&mut self, ui: &mut Ui) {
        let Some((pid, target_name)) = self.confirm_end.take() else { return };
        let question = format!("End {target_name} now? Unsaved changes may be lost.");
        match ui.ask("End program?", &question, &["Cancel", "End program"], true) {
            None => self.confirm_end = Some((pid, target_name)),
            Some(0) => {}
            Some(_) => {
                // Re-verify the process is still an app started from the desktop.
                if self.is_app(pid) {
                    if let Some(server) = env::windows() {
                        let _ = server.send(&encode(request::END, &[pid as i32], &[]));
                        self.selected = None;
                        sleep_ms(50);
                        self.refresh();
                    }
                }
            }
        }
    }

    fn request_end(&mut self, pid: u32) {
        if let Some(p) = self.running.iter().find(|p| p.pid == pid && self.is_app(p.pid)) {
            let label = friendly_name(&raw_name(p));
            self.confirm_end = Some((pid, label));
        }
    }
}

impl App for Activity {
    fn frame(&mut self, ui: &mut Ui) {
        if ui.event == Event::Focus {
            self.refresh();
        } else if ui.event == Event::Tick {
            if !ui.focused() {
                ui.is_unchanged();
                return;
            }
            self.refresh();
        }
        if ui.focused() {
            ui.wake_in(REFRESH_MS);
        }

        let t = ui.theme;
        let held = self.confirm_end.is_some().then(|| ui.hold_event());
        let mut area = ui.area;
        self.draw_cards(&mut area, ui);
        let total_n = self.running.len();
        let search_bar = self.draw_search_bar(&mut area, ui);
        let entries = self.entries();
        if search_bar.w >= 420 {
            let count = if self.search.text.trim().is_empty() {
                format!("{total_n} programs")
            } else {
                format!("{} of {total_n}", entries.len())
            };
            let cw = Font::Small.width(&count);
            let min_x = search_bar.x + PAD + (search_bar.w - 2 * PAD).clamp(80, 240) + 12;
            let rx = (search_bar.right() - PAD - cw).max(min_x);
            ui.canvas.label(
                Rect::new(rx, search_bar.y, (search_bar.right() - PAD - rx).max(0), search_bar.h),
                &count,
                Font::Small,
                t.muted,
            );
        }

        // Bottom action bar with safe horizontal margin away from rounded lower corners.
        let bottom = area.cut_bottom(48);
        ui.canvas.fill(bottom, t.sidebar);
        ui.canvas.fill(Rect::new(bottom.x, bottom.y, bottom.w, 1), t.line);

        let head = area.cut_top(28);
        ui.canvas.fill(Rect::new(head.x, head.bottom() - 1, head.w, 1), t.line);
        let show_state = head.w >= 360;
        let state_w = if show_state { 84 } else { 0 };
        let mem_w = 88;
        let name_x = head.x + PAD;
        let right_edge = head.right() - PAD;
        let state_x = right_edge - state_w;
        let mem_x = state_x - mem_w;
        let name_w = (mem_x - name_x).max(60);

        self.heading(ui, Rect::new(name_x, head.y, name_w, head.h), "Name", SortCol::Name, false);
        self.heading(ui, Rect::new(mem_x, head.y, mem_w, head.h), "Memory", SortCol::Memory, true);
        if show_state {
            self.heading(ui, Rect::new(state_x, head.y, state_w, head.h), "State", SortCol::State, true);
        }

        let visible = (area.h / ROW).max(1) as usize;
        if entries.is_empty() {
            if ui.empty(
                area,
                "search",
                "No matching programs",
                "Try a different search word.",
                Some("Clear search"),
            ) {
                self.search = Field::default();
                self.first = 0;
            }
        } else {
            ui::scroll(ui, &mut self.first, visible, entries.len());
            if !self.search_focused {
                if let Some(k) = ui.key() {
                    let cur = self.selected.and_then(|pid| entries.iter().position(|e| e.info.pid == pid));
                    let next = match k.code {
                        key::DOWN => Some(cur.map_or(0, |i| (i + 1).min(entries.len() - 1))),
                        key::UP => Some(cur.map_or(0, |i| i.saturating_sub(1))),
                        key::HOME => Some(0),
                        key::END => Some(entries.len() - 1),
                        key::DELETE => {
                            if let Some(pid) = self.selected.filter(|&p| self.is_app(p)) {
                                self.request_end(pid);
                            }
                            None
                        }
                        _ => None,
                    };
                    if let Some(i) = next {
                        self.selected = Some(entries[i].info.pid);
                        self.first = ui::scroll_to(self.first, visible, i);
                    }
                }
            }

            let clip = ui.canvas.clip();
            ui.canvas.set_clip(area.intersect(clip));
            for (row, entry) in entries.iter().skip(self.first).take(visible).enumerate() {
                let r = Rect::new(area.x, area.y + row as i32 * ROW, area.w, ROW);
                let is_selected = self.selected == Some(entry.info.pid);
                ui.row(r, is_selected);
                if ui.pressed(r).is_some() {
                    self.selected = Some(entry.info.pid);
                }

                let ix = name_x + 4;
                if let Some(icon) = entry.app_icon {
                    ui.canvas.icon(Rect::new(ix, r.y + (ROW - 20) / 2, 20, 20), icon, t);
                } else {
                    let sym = system_symbol(&entry.raw_name);
                    let sc = if entry.is_app { t.text } else { t.muted };
                    ui.canvas.symbol(Rect::new(ix + 2, r.y + (ROW - 16) / 2, 16, 16), sym, sc, sc);
                }
                let text_x = ix + 28;
                let text_color = if entry.is_app || is_selected { t.text } else { t.muted };
                ui.canvas.label(
                    Rect::new(text_x, r.y, (mem_x - text_x - 8).max(0), ROW),
                    &entry.friendly,
                    Font::Ui,
                    text_color,
                );
                let mem_text = ui::size(entry.info.memory_kib as u64 * 1024);
                let mw = Font::Ui.width(&mem_text).min((mem_w - 6).max(0));
                ui.canvas.label(
                    Rect::new(mem_x + mem_w - 6 - mw, r.y, mw, ROW),
                    &mem_text,
                    Font::Ui,
                    if is_selected { t.text } else { t.muted },
                );
                if show_state {
                    let active = entry.info.active != 0;
                    let label = if active { "Running" } else { "Waiting" };
                    let lw = Font::Small.width(label);
                    let sx = (state_x + state_w - 6 - lw).max(state_x);
                    if active {
                        ui.canvas.circle(sx - 8, r.y + ROW / 2, 3, t.green);
                    }
                    ui.canvas.label(
                        Rect::new(sx, r.y, (state_x + state_w - 6 - sx).max(0), ROW),
                        label,
                        Font::Small,
                        if active && (entry.is_app || is_selected) { t.text } else { t.muted },
                    );
                }
            }
            ui.canvas.set_clip(clip);
            ui.scrollbar(area, self.first, visible, entries.len());
        }

        // Bottom bar status & primary danger button.
        let selected_app = self.selected.filter(|&pid| self.is_app(pid));
        let btn_w = 118.min((bottom.w - 32).max(96));
        let btn = Rect::new(bottom.right() - 16 - btn_w, bottom.y + (bottom.h - 32) / 2, btn_w, 32);
        if bottom.w >= 340 {
            if let Some(pid) = self.selected {
                if let Some(p) = self.running.iter().find(|p| p.pid == pid) {
                    let note = if selected_app.is_some() {
                        format!("{} (PID {pid})", friendly_name(&raw_name(p)))
                    } else {
                        "System program (cannot be ended)".into()
                    };
                    let nw = (btn.x - (bottom.x + 16) - 12).max(0);
                    ui.canvas.label(Rect::new(bottom.x + 16, bottom.y, nw, bottom.h), &note, Font::Small, t.muted);
                }
            }
        }
        let clicked = match selected_app {
            Some(_) => ui.main_button(btn, "End program", 0xDC_2626),
            None => ui.button(btn, "End program", false),
        };
        if clicked {
            if let Some(pid) = selected_app {
                self.request_end(pid);
            }
        }

        if let Some(held) = held {
            ui.event = held;
        }
        if held.is_some() || ui.event == Event::None {
            self.answer_dialog(ui);
        }
    }
}
