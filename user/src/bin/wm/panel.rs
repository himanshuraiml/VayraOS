//! The notification and clipboard panel below the bar (with a calendar of the current
//! month), plus frosted pop-up notices at the upper right.

use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use vayra_user::gfx::{Canvas, Font, Rect};
use vayra_user::ui::key;
use vayra_user::windows::{encode, event, APPS, CTRL};
use vayra_user::*;

use crate::draw::{self, Motion};
use crate::{keys, title, Desktop, BAR};

const MAX_NOTICES: usize = 50;
const MAX_CLIPS: usize = 20;
/// Longer texts are on the clipboard, but not remembered.
const LONGEST_CLIP: usize = 1 << 20;
const ALL_CLIPS: usize = 4 << 20;
const HEAD: i32 = 46;
const CAL_H: i32 = 192;
const ROW: i32 = 60;
const TOAST_H: i32 = 72;
const SLIDE_PX: i32 = 10;
const SHADOW_SPREAD: i32 = 16;
const SHADOW_Y: i32 = 5;
/// How Files starts its paths on the clipboard.
const FILES: [&str; 2] = ["copy ", "move "];
const MONTH_NAMES: [&str; 12] = [
    "January", "February", "March", "April", "May", "June",
    "July", "August", "September", "October", "November", "December",
];
const WEEKDAYS: [&str; 7] = ["M", "T", "W", "T", "F", "S", "S"];

pub struct Notice {
    /// The app that sent it; empty if it is from the desktop.
    from: String,
    pid: u64,
    text: String,
    time: u64,
}

/// Pop-up banner shown briefly at the upper right.
pub struct Toast {
    pub from: String,
    pub pid: u64,
    pub text: String,
    pub until: u64,
    pub motion: Motion,
}

struct Clip {
    text: Vec<u8>,
    /// The start, on one line.
    preview: String,
    /// Paths, which mean nothing on another device.
    is_files: bool,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Tab {
    Notices,
    Clips,
}

pub struct Open {
    tab: Tab,
    selected: usize,
    first: usize,
}

#[derive(Default)]
pub struct Panel {
    pub open: Option<Open>,
    pub motion: Motion,
    notices: VecDeque<Notice>,
    /// Those that nobody has looked at.
    pub unseen: usize,
    clips: VecDeque<Clip>,
    hover_row: Option<usize>,
    hover_btn: Option<i32>,
}

impl Panel {
    fn count(&self) -> usize {
        match &self.open {
            Some(Open { tab: Tab::Clips, .. }) => self.clips.len(),
            _ => self.notices.len(),
        }
    }

    /// The newest is the first. An app that says one thing after the other has one place.
    pub fn remember(&mut self, from: String, pid: u64, text: String) {
        let time = unix_time();
        let same = |n: &Notice| n.pid == pid && pid != 0 && time.saturating_sub(n.time) < 2;
        if self.notices.front().is_some_and(same) {
            self.notices.pop_front();
        } else if self.open.as_ref().is_none_or(|o| o.tab != Tab::Notices) {
            self.unseen += 1;
        }
        self.notices.push_front(Notice { from, pid, text, time });
        self.notices.truncate(MAX_NOTICES);
        self.unseen = self.unseen.min(MAX_NOTICES);
    }

    /// The newest is the first, and nothing is there twice.
    pub fn remember_clip(&mut self, text: Vec<u8>, is_files: bool) {
        if text.is_empty() || text.len() > LONGEST_CLIP {
            return;
        }
        self.clips.retain(|c| c.text != text);
        let shown = String::from_utf8_lossy(&text[..text.len().min(1000)]).into_owned();
        let preview = match FILES.iter().find_map(|f| shown.strip_prefix(f)).filter(|_| is_files) {
            Some(paths) => {
                let names: Vec<&str> = paths.lines().map(files::file_name).collect();
                format!("Files: {}", names.join(", "))
            }
            None => shown.split_whitespace().collect::<Vec<_>>().join(" "),
        };
        let preview = if preview.is_empty() { "(spaces)".into() } else { title(preview.as_bytes()) };
        self.clips.push_front(Clip { text, preview, is_files });
        self.clips.truncate(MAX_CLIPS);
        while self.clips.iter().map(|c| c.text.len()).sum::<usize>() > ALL_CLIPS {
            self.clips.pop_back();
        }
    }
}

/// Breaks a local Unix timestamp into `(year, month_0_based, day_1_based, weekday_mon_0)`.
fn calendar_date(local_unix: u64) -> (i64, usize, u32, usize) {
    let days = (local_unix / 86_400) as i64;
    // Howard Hinnant's civil-from-days formula (same basis as `time::date`).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let of_era = z.rem_euclid(146_097);
    let yoe = (of_era - of_era / 1460 + of_era / 36_524 - of_era / 146_096) / 365;
    let doy = of_era - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    // 1970-01-01 (day 0) was a Thursday (index 3 when Monday = 0).
    let weekday = (days + 3).rem_euclid(7) as usize;
    (year, (month - 1) as usize, day, weekday)
}

fn is_leap(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

fn days_in_month(year: i64, month_0: usize) -> u32 {
    match month_0 {
        0 | 2 | 4 | 6 | 7 | 9 | 11 => 31,
        3 | 5 | 8 | 10 => 30,
        1 if is_leap(year) => 29,
        _ => 28,
    }
}

fn draw_app_icon(c: &mut Canvas, r: Rect, from: &str, t: &gfx::theme::Theme) {
    if let Some(info) = APPS.iter().find(|a| a.title == from || a.name == from) {
        c.icon(r, info.icon, t);
    } else {
        c.mark(r, t);
    }
}

impl Desktop {
    /// The bell button in the bar. Stays at `(1042..1076)` on a 1280 px desktop.
    pub fn bell(&self) -> Rect {
        let right = if self.phone {
            let cw = self.clock_button().x - 2;
            (self.screen.area.w - 58).min(cw)
        } else {
            self.screen.area.w - 204
        };
        Rect::new(right - 34, 4, 34, BAR - 8)
    }

    pub fn toast_area(&self) -> Rect {
        let work = self.work_area();
        let w = if self.phone { (work.w - 16).max(200) } else { 340.min(work.w - 16) };
        Rect::new(work.right() - w - 8, work.y + 8, w, TOAST_H)
    }

    pub fn toast_damage_rect(&self) -> Rect {
        let base = self.toast_area();
        let moved = base.moved(0, -SLIDE_PX);
        draw::shadow_bounds(base, SHADOW_SPREAD, SHADOW_Y)
            .union(draw::shadow_bounds(moved, SHADOW_SPREAD, SHADOW_Y))
    }

    pub fn toast_press(&mut self, x: i32, y: i32) -> bool {
        if self.panel.open.is_some() || self.control.open {
            return false;
        }
        let Some(toast) = self.notice.as_ref() else { return false };
        if !self.toast_area().contains(x, y) {
            return false;
        }
        let pid = toast.pid;
        self.damage_notice();
        self.notice = None;
        if pid != 0 {
            if let Some(i) = self.find(pid) {
                self.raise(i);
            }
        }
        true
    }

    fn panel_area(&self) -> Rect {
        let work = self.work_area();
        let w = if self.phone { (work.w - 16).max(200) } else { 364.min(work.w - 16) };
        let h = match self.panel.open.as_ref().map(|o| o.tab) {
            Some(Tab::Clips) => (HEAD + 8 * ROW + 12).min(work.h - 16),
            _ => (HEAD + CAL_H + 8 + 5 * ROW + 12).min(work.h - 16),
        };
        Rect::new(work.right() - w - 8, work.y + 8, w, h)
    }

    pub fn panel_damage_rect(&self) -> Rect {
        let base = self.panel_area();
        let moved = base.moved(0, -SLIDE_PX);
        draw::shadow_bounds(base, SHADOW_SPREAD, SHADOW_Y)
            .union(draw::shadow_bounds(moved, SHADOW_SPREAD, SHADOW_Y))
    }

    fn panel_list_top(&self) -> i32 {
        let r = self.panel_area();
        match self.panel.open.as_ref().map(|o| o.tab) {
            Some(Tab::Clips) => r.y + HEAD,
            _ => r.y + HEAD + CAL_H + 8,
        }
    }

    fn panel_calendar(&self) -> Rect {
        let r = self.panel_area();
        Rect::new(r.x + 10, r.y + HEAD, r.w - 20, CAL_H)
    }

    pub fn panel_covers(&self, x: i32, y: i32) -> bool {
        self.panel.open.is_some() && self.panel_area().contains(x, y)
    }

    fn panel_button(&self, i: i32) -> Rect {
        let r = self.panel_area();
        match i {
            0 => Rect::new(r.x + 10, r.y + 9, 108, 28),
            1 => Rect::new(r.x + 122, r.y + 9, 92, 28),
            _ => Rect::new(r.right() - 72, r.y + 9, 60, 28),
        }
    }

    fn panel_row(&self, i: usize) -> Rect {
        let r = self.panel_area();
        let top = self.panel_list_top();
        Rect::new(r.x + 10, top + i as i32 * ROW, r.w - 20, ROW - 6)
    }

    fn panel_rows(&self) -> usize {
        let avail = self.panel_area().bottom() - self.panel_list_top() - 6;
        (avail / ROW).max(1) as usize
    }

    pub fn set_panel(&mut self, tab: Option<Tab>) {
        if self.panel.open.as_ref().map(|o| o.tab) == tab {
            return;
        }
        let was_open = self.panel.open.is_some();
        if tab.is_some() {
            self.set_launcher(None);
            self.set_control(false);
            self.set_menu(false);
            if !was_open {
                self.panel.motion.start(time_ms());
            }
        } else {
            self.panel.motion.stop();
        }
        // Damage old panel size too when switching tabs or closing.
        if was_open {
            self.screen.add_damage(self.panel_damage_rect());
        }
        if tab == Some(Tab::Notices) {
            self.panel.unseen = 0;
        }
        self.panel.hover_row = None;
        self.panel.hover_btn = None;
        self.panel.open = tab.map(|tab| Open { tab, selected: 0, first: 0 });
        self.damage_panel();
    }

    pub fn toggle_panel(&mut self, tab: Tab) {
        let is_open = self.panel.open.as_ref().is_some_and(|o| o.tab == tab);
        self.set_panel((!is_open).then_some(tab));
    }

    pub fn damage_panel(&mut self) {
        self.screen.add_damage(self.panel_damage_rect());
        self.damage_bar();
    }

    pub fn panel_tick(&mut self, now: u64) {
        if self.panel.open.is_some() && self.panel.motion.is_active() {
            self.panel.motion.tick(now);
            self.damage_panel();
        }
    }

    pub fn panel_hover(&mut self, x: i32, y: i32) {
        if self.panel.open.is_none() {
            return;
        }
        let btn = if self.panel_area().contains(x, y) {
            (0..3).find(|i| self.panel_button(*i).contains(x, y))
        } else {
            None
        };
        let row = if self.panel_area().contains(x, y) && btn.is_none() {
            (0..self.panel_rows()).find(|i| self.panel_row(*i).contains(x, y))
        } else {
            None
        };
        if btn != self.panel.hover_btn || row != self.panel.hover_row {
            self.panel.hover_btn = btn;
            self.panel.hover_row = row;
            self.damage_panel();
        }
    }

    fn select(&mut self, to: usize) {
        let (count, visible) = (self.panel.count(), self.panel_rows());
        if let Some(open) = &mut self.panel.open {
            open.selected = to.min(count.saturating_sub(1));
            open.first = ui::scroll_to(open.first, visible, open.selected);
        }
        self.damage_panel();
    }

    pub fn panel_wheel(&mut self, steps: i32) {
        let most = self.panel.count().saturating_sub(self.panel_rows());
        if let Some(open) = &mut self.panel.open {
            open.first = open.first.saturating_add_signed(steps as isize).min(most);
        }
        self.damage_panel();
    }

    /// `true` if the click was for the panel or its bar buttons. One outside closes it.
    pub fn panel_press(&mut self, x: i32, y: i32) -> bool {
        if self.bell().contains(x, y) || self.clock_button().contains(x, y) {
            let is_open = self.panel.open.is_some();
            self.set_panel((!is_open).then_some(Tab::Notices));
            return true;
        }
        let Some(first) = self.panel.open.as_ref().map(|o| o.first) else { return false };
        if !self.panel_area().contains(x, y) {
            self.set_panel(None);
            return false;
        }
        match (0..3).find(|i| self.panel_button(*i).contains(x, y)) {
            Some(0) => {
                self.set_panel(Some(Tab::Notices));
                return true;
            }
            Some(1) => {
                self.set_panel(Some(Tab::Clips));
                return true;
            }
            Some(_) if self.panel.count() > 0 => {
                self.clear();
                return true;
            }
            _ => {}
        }
        if let Some(row) = (0..self.panel_rows()).find(|i| self.panel_row(*i).contains(x, y)) {
            self.choose(first + row);
        }
        true
    }

    pub fn panel_key(&mut self, code: i32) {
        let Some(&Open { tab, selected, .. }) = self.panel.open.as_ref() else { return };
        match code {
            key::ESC => self.set_panel(None),
            key::UP => self.select(selected.saturating_sub(1)),
            key::DOWN => self.select(selected + 1),
            key::HOME => self.select(0),
            key::END => self.select(usize::MAX),
            key::LEFT => self.set_panel(Some(Tab::Notices)),
            key::RIGHT => self.set_panel(Some(Tab::Clips)),
            key::ENTER => self.choose(selected),
            key::DELETE => {
                match tab {
                    Tab::Notices => drop(self.panel.notices.remove(selected)),
                    Tab::Clips => drop(self.panel.clips.remove(selected)),
                }
                self.select(selected);
            }
            _ => {}
        }
    }

    fn clear(&mut self) {
        match self.panel.open.as_ref().map(|o| o.tab) {
            // What is on the clipboard now stays there.
            Some(Tab::Clips) => self.panel.clips.clear(),
            _ => self.panel.notices.clear(),
        }
        self.select(0);
    }

    /// Shows the app that sent a notification, or pastes an old text.
    fn choose(&mut self, i: usize) {
        match self.panel.open.as_ref().map(|o| o.tab) {
            Some(Tab::Notices) => {
                let window = self.panel.notices.get(i).and_then(|n| self.find(n.pid));
                self.set_panel(None);
                if let Some(window) = window {
                    self.raise(window);
                }
            }
            Some(Tab::Clips) => {
                let Some(clip) = self.panel.clips.get(i) else { return };
                let (Ok(memory), len) = (share(&clip.text), clip.text.len() as i32) else {
                    return self.show_briefly("Not enough memory".into());
                };
                let is_files = clip.is_files;
                self.set_panel(None);
                self.set_clipboard(memory, len, is_files);
                if let Some(link) = &mut self.link {
                    link.unshared = !is_files;
                }
                // The app may only paste while it has the keyboard.
                self.update_focus();
                let last = self.windows.len().wrapping_sub(1);
                if self.top().is_some() {
                    self.windows[last].send(encode(event::KEY, &[keys::V, b'v' as i32, CTRL], &[]));
                }
            }
            None => {}
        }
    }
}

pub fn paint_toast(d: &Desktop, tile: &mut [u32], part: Rect) {
    if d.panel.open.is_some() || d.control.open {
        return;
    }
    let Some(toast) = d.notice.as_ref() else { return };
    let t = d.theme;
    let progress = toast.motion.progress(time_ms());
    let dy = -(((255 - progress) * SLIDE_PX as u32 / 255) as i32);
    let clip = part.intersect(Rect::new(0, BAR, d.screen.area.w, d.screen.area.h - BAR));
    if clip.is_empty() {
        return;
    }

    let area = d.toast_area().moved(0, dy);
    let peak = if t.is_light() { 48 * progress / 255 } else { 88 * progress / 255 };
    draw::shadow(tile, part, clip, area, 14, SHADOW_SPREAD, SHADOW_Y, peak);
    draw::frost_round(&d.screen.blur, tile, part, clip, area, 14, t.bar, 206, 255);
    let mut canvas = unsafe { Canvas::new(tile.as_mut_ptr(), part) };
    canvas.set_clip(clip);
    let c = &mut canvas;
    c.outline(area, 14, draw::line_color(t));

    let icon_r = Rect::new(area.x + 12, area.y + (area.h - 36) / 2, 36, 36);
    draw_app_icon(c, icon_r, &toast.from, t);

    let tx = icon_r.right() + 10;
    let tw = (area.right() - tx - 12).max(0);
    let heading = if toast.from.is_empty() { "VayraOS" } else { toast.from.as_str() };
    draw::strong_label(c, Rect::new(tx, area.y + 10, tw, 18), heading, t.text);
    let (line1, line2) = draw::wrap_two_lines(&toast.text, tw);
    if line2.is_empty() {
        c.label(Rect::new(tx, area.y + 30, tw, 22), &line1, Font::Ui, t.muted);
    } else {
        c.label(Rect::new(tx, area.y + 28, tw, 19), &line1, Font::Ui, t.muted);
        c.label(Rect::new(tx, area.y + 46, tw, 19), &line2, Font::Ui, t.muted);
    }
}

fn paint_calendar(d: &Desktop, c: &mut Canvas, card: Rect) {
    let t = d.theme;
    let (card_col, card_alpha) = draw::glass_card(t);
    c.round_alpha(card, 12, card_col, card_alpha);
    c.outline(card, 12, draw::line_color(t));

    let (year, month, today, weekday) = calendar_date(time::local(d.zone));
    let heading = format!("{} {year}", MONTH_NAMES[month]);
    draw::strong_label(c, Rect::new(card.x + 14, card.y + 8, card.w - 28, 22), &heading, t.text);

    let grid_x = card.x + 10;
    let col_w = (card.w - 20) / 7;
    let wd_y = card.y + 34;
    for (i, label) in WEEKDAYS.into_iter().enumerate() {
        draw::small_centered(c, Rect::new(grid_x + i as i32 * col_w, wd_y, col_w, 18), label, t.muted);
    }

    let first_wd = (weekday as i32 - (today as i32 - 1)).rem_euclid(7);
    let total_days = days_in_month(year, month);
    let rows_y = wd_y + 20;
    let row_h = 22;
    for day in 1..=total_days {
        let slot = first_wd + day as i32 - 1;
        let col = slot % 7;
        let row = slot / 7;
        if row >= 6 {
            break;
        }
        let cell = Rect::new(grid_x + col * col_w, rows_y + row * row_h, col_w, row_h);
        let text = format!("{day}");
        if day == today {
            c.circle(cell.x + cell.w / 2, cell.y + cell.h / 2, 10, t.accent);
            draw::small_centered(c, cell, &text, draw::on_accent(t));
        } else {
            draw::small_centered(c, cell, &text, t.text);
        }
    }
}

pub fn paint_bell(d: &Desktop, c: &mut Canvas, hovered: bool) {
    let (t, r) = (d.theme, d.bell());
    let (x, y) = (r.x + r.w / 2, r.y + r.h / 2);
    if d.panel.open.is_some() {
        c.round(r, 6, t.accent_soft);
    } else if hovered {
        c.round(r, 6, draw::hover_fill(t, t.bar));
    }
    c.symbol(Rect::new(x - 9, y - 9, 18, 18), "bell", t.text, t.accent);
    if d.panel.unseen > 0 {
        c.circle(x + 7, y - 6, 3, 0xFF_5F57);
    }
}

pub fn paint(d: &Desktop, tile: &mut [u32], part: Rect) {
    let Some(open) = &d.panel.open else { return };
    let t = d.theme;
    let progress = d.panel.motion.progress(time_ms());
    let dy = -(((255 - progress) * SLIDE_PX as u32 / 255) as i32);
    let clip = part.intersect(Rect::new(0, BAR, d.screen.area.w, d.screen.area.h - BAR));
    if clip.is_empty() {
        return;
    }

    let area = d.panel_area().moved(0, dy);
    let peak = if t.is_light() { 48 * progress / 255 } else { 88 * progress / 255 };
    draw::shadow(tile, part, clip, area, 18, SHADOW_SPREAD, SHADOW_Y, peak);
    draw::frost_round(&d.screen.blur, tile, part, clip, area, 18, t.bar, 198, 255);
    let mut canvas = unsafe { Canvas::new(tile.as_mut_ptr(), part) };
    canvas.set_clip(clip);
    let c = &mut canvas;
    let line = draw::line_color(t);
    c.outline(area, 18, line);

    let (card_col, card_alpha) = draw::glass_card(t);
    for (i, label) in ["Notifications", "Clipboard"].into_iter().enumerate() {
        let r = d.panel_button(i as i32).moved(0, dy);
        let active = (open.tab == Tab::Clips) == (i == 1);
        if active {
            c.round(r, 8, t.accent_soft);
        } else if d.panel.hover_btn == Some(i as i32) {
            c.round(r, 8, draw::hover_fill(t, t.bar));
        }
        c.centered(r, label, Font::Ui, if active { t.text } else { t.muted });
    }
    if d.panel.count() > 0 {
        let r = d.panel_button(2).moved(0, dy);
        let bg = if d.panel.hover_btn == Some(2) { draw::hover_fill(t, card_col) } else { card_col };
        c.round_alpha(r, 8, bg, card_alpha);
        c.outline(r, 8, line);
        c.centered(r, "Clear", Font::Ui, t.text);
    }

    if open.tab == Tab::Notices {
        paint_calendar(d, c, d.panel_calendar().moved(0, dy));
    }

    if d.panel.count() == 0 {
        let top = d.panel_list_top() + dy;
        let empty = Rect::new(area.x + 20, top, area.w - 40, (area.bottom() - top).max(0));
        let cx = empty.x + empty.w / 2;
        let cy = empty.y + empty.h / 2 - 36;
        let (icon, heading, hint) = if open.tab == Tab::Clips {
            ("copy", "Clipboard is empty", "Texts you copy will appear here.")
        } else {
            ("bell", "No notifications", "New notices will appear here.")
        };
        c.symbol(Rect::new(cx - 18, cy, 36, 36), icon, t.muted, t.muted);
        draw::strong_centered(c, Rect::new(empty.x, cy + 44, empty.w, 22), heading, t.text);
        draw::small_centered(c, Rect::new(empty.x, cy + 68, empty.w, 18), hint, t.muted);
        return;
    }

    for row in 0..d.panel_rows() {
        let i = open.first + row;
        if i >= d.panel.count() {
            break;
        }
        let r = d.panel_row(row).moved(0, dy);
        let is_sel = i == open.selected;
        let is_hover = d.panel.hover_row == Some(row);
        if is_sel {
            c.round(r, 10, t.accent_soft);
        } else if is_hover {
            c.round_alpha(r, 10, draw::hover_fill(t, card_col), card_alpha);
        } else {
            c.round_alpha(r, 10, card_col, card_alpha);
        }
        c.outline(r, 10, line);
        let mut text = r.inset(8);
        match open.tab {
            Tab::Notices => {
                let Some(n) = d.panel.notices.get(i) else { break };
                let ic = Rect::new(text.x, text.y + (text.h - 28) / 2, 28, 28);
                draw_app_icon(c, ic, &n.from, t);
                text = Rect::new(ic.right() + 10, text.y, (text.right() - ic.right() - 10).max(0), text.h);
                let head = text.cut_top(18);
                let from = if n.from.is_empty() { "VayraOS" } else { &n.from };
                let clock = time::clock(n.time.saturating_add_signed(d.zone as i64 * 60));
                let tw = draw::small_width(&clock);
                draw::strong_label(c, Rect::new(head.x, head.y, (head.w - tw - 8).max(0), head.h), from, t.text);
                draw::small_label(c, Rect::new(head.right() - tw, head.y, tw + 2, head.h), &clock, t.muted);
                c.label(Rect::new(text.x, text.y + 1, text.w, 20), &n.text, Font::Ui, t.text);
            }
            Tab::Clips => {
                let Some(clip) = d.panel.clips.get(i) else { break };
                c.label(text.cut_top(20), &clip.preview, Font::Ui, t.text);
                let size = ui::size(clip.text.len() as u64);
                draw::small_label(c, Rect::new(text.x, text.y + 2, text.w, 16), &size, t.muted);
            }
        }
    }
}
