//! The panel below the bar: notifications that were shown, and what was on the clipboard.

use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use vayra_user::gfx::{Canvas, Font, Rect, WHITE};
use vayra_user::ui::key;
use vayra_user::windows::{encode, event, CTRL};
use vayra_user::*;

use crate::{keys, title, Desktop, BAR};

const MAX_NOTICES: usize = 50;
const MAX_CLIPS: usize = 20;
/// Longer texts are on the clipboard, but not remembered.
const LONGEST_CLIP: usize = 1 << 20;
const ALL_CLIPS: usize = 4 << 20;
const HEAD: i32 = 46;
const ROW: i32 = 58;
/// How Files starts its paths on the clipboard.
const FILES: [&str; 2] = ["copy ", "move "];

pub struct Notice {
    /// The app that sent it; empty if it is from the desktop.
    from: String,
    pid: u64,
    text: String,
    time: u64,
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
    notices: VecDeque<Notice>,
    /// Those that nobody has looked at.
    unseen: usize,
    clips: VecDeque<Clip>,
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

impl Desktop {
    /// The button in the bar.
    pub fn bell(&self) -> Rect {
        let right = self.screen.area.w - if self.phone { 58 } else { 204 };
        Rect::new(right - 34, 4, 34, BAR - 8)
    }

    fn panel_area(&self) -> Rect {
        let work = self.work_area();
        let w = 380.min(work.w - 16);
        let h = (HEAD + 8 * ROW + 8).min(work.h - 16);
        Rect::new(work.right() - w - 8, work.y + 8, w, h)
    }

    pub fn panel_covers(&self, x: i32, y: i32) -> bool {
        self.panel.open.is_some() && self.panel_area().contains(x, y)
    }

    fn panel_button(&self, i: i32) -> Rect {
        let r = self.panel_area();
        match i {
            0 | 1 => Rect::new(r.x + 10 + i * 116, r.y + 9, 110, 28),
            _ => Rect::new(r.right() - 70, r.y + 9, 60, 28),
        }
    }

    fn panel_row(&self, i: usize) -> Rect {
        let r = self.panel_area();
        Rect::new(r.x + 8, r.y + HEAD + i as i32 * ROW, r.w - 16, ROW - 4)
    }

    fn panel_rows(&self) -> usize {
        ((self.panel_area().h - HEAD - 4) / ROW).max(1) as usize
    }

    pub fn set_panel(&mut self, tab: Option<Tab>) {
        if self.panel.open.as_ref().map(|o| o.tab) == tab {
            return;
        }
        if tab.is_some() {
            self.set_launcher(None);
        }
        if tab == Some(Tab::Notices) {
            self.panel.unseen = 0;
        }
        self.panel.open = tab.map(|tab| Open { tab, selected: 0, first: 0 });
        self.damage_panel();
    }

    pub fn toggle_panel(&mut self, tab: Tab) {
        let is_open = self.panel.open.as_ref().is_some_and(|o| o.tab == tab);
        self.set_panel((!is_open).then_some(tab));
    }

    pub fn damage_panel(&mut self) {
        self.screen.add_damage(self.panel_area());
        self.damage_bar();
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

    /// `true` if the click was for the panel. One outside closes it.
    pub fn panel_press(&mut self, x: i32, y: i32) -> bool {
        if self.bell().contains(x, y) {
            let is_open = self.panel.open.is_some();
            self.set_panel((!is_open).then_some(Tab::Notices));
            return true;
        }
        let Some(first) = self.panel.open.as_ref().map(|o| o.first) else { return false };
        if !self.panel_area().contains(x, y) {
            self.set_panel(None);
            return true;
        }
        match (0..3).find(|i| self.panel_button(*i).contains(x, y)) {
            Some(0) => return self.set_panel(Some(Tab::Notices)) == (),
            Some(1) => return self.set_panel(Some(Tab::Clips)) == (),
            Some(_) => return self.clear() == (),
            None => {}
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
                    return self.show_notice("Not enough memory".into());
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

pub fn paint_bell(d: &Desktop, c: &mut Canvas) {
    let (t, r) = (d.theme, d.bell());
    let (x, y) = (r.x + r.w / 2, r.y + r.h / 2);
    if d.panel.open.is_some() {
        c.round(r, 8, t.accent_soft);
    }
    c.symbol(Rect::new(x - 9, y - 9, 18, 18), "alerts", t.text, t.accent);
    if d.panel.unseen > 0 {
        c.circle(x + 7, y - 6, 4, 0xFF_5F57);
    }
}

pub fn paint(d: &Desktop, c: &mut Canvas) {
    let Some(open) = &d.panel.open else { return };
    let t = d.theme;
    let area = d.panel_area();
    c.round(area, 14, t.bar);
    c.outline(area, 14, t.border);
    for (i, label) in ["Notifications", "Clipboard"].into_iter().enumerate() {
        let r = d.panel_button(i as i32);
        let active = (open.tab == Tab::Clips) == (i == 1);
        if active {
            c.round(r, 8, t.accent_soft);
        }
        c.centered(r, label, Font::Ui, if active { t.text } else { t.muted });
    }
    if d.panel.count() == 0 {
        let text = if open.tab == Tab::Clips { "Nothing was copied yet" } else { "No notifications" };
        return c.centered(area, text, Font::Ui, t.muted);
    }
    let r = d.panel_button(2);
    c.round(r, 8, t.card);
    c.centered(r, "Clear", Font::Ui, t.text);
    for row in 0..d.panel_rows() {
        let i = open.first + row;
        let r = d.panel_row(row);
        let mut text = r.inset(6);
        text = Rect::new(text.x + 4, text.y, text.w - 8, text.h);
        if i < d.panel.count() {
            c.round(r, 8, if i == open.selected { t.accent_soft } else { t.card });
        }
        match open.tab {
            Tab::Notices => {
                let Some(n) = d.panel.notices.get(i) else { return };
                let head = text.cut_top(18);
                let from = if n.from.is_empty() { "VayraOS" } else { &n.from };
                let time = time::clock(n.time.saturating_add_signed(d.zone as i64 * 60));
                let time_w = Font::Ui.width(&time);
                c.label(Rect::new(head.x, head.y, head.w - time_w - 10, head.h), from, Font::Ui, t.accent);
                c.label(Rect::new(head.right() - time_w, head.y, time_w + 2, head.h), &time, Font::Ui, t.muted);
                c.label(Rect::new(text.x, text.y + 3, text.w, 20), &n.text, Font::Ui, t.text);
            }
            Tab::Clips => {
                let Some(clip) = d.panel.clips.get(i) else { return };
                c.label(text.cut_top(20), &clip.preview, Font::Ui, t.text);
                let size = ui::size(clip.text.len() as u64);
                c.label(text, &size, Font::Ui, if i == open.selected { WHITE } else { t.muted });
            }
        }
    }
}
