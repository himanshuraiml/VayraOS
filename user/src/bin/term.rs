//! The Terminal: consoles in a window, each in a tab with a shell running in it.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;

use new_os_abi::syscall::console;
use new_os_hal::console::{
    Backend, Input, Place, Reading, Screen, BACKSPACE, CTRL_C, END, HOME, LEFT, NEXT_LINE,
    PREVIOUS_LINE, RIGHT, TAB,
};
use new_os_hal::text::text_width;
use vayra_user::env::Command;
use vayra_user::gfx::{mix, Font, Rect, MONO_H, MONO_W};
use vayra_user::ui::{self, key, App, Event, Key, TabAction, Ui};
use vayra_user::*;

entry!(main);

const MAX_TABS: usize = 8;
/// How often a selection grows while the mouse is held above or below the text.
const DRAG_MS: u64 = 60;
const PAD: i32 = 12;

struct Tab {
    /// Label of the messages from the programs in it.
    label: u32,
    shell: u64,
    input: Input<Cap>,
    shown: Shown,
    /// Rows hidden below the window.
    scroll: usize,
    /// Where the mouse was pressed, and where it is or was released.
    selection: Option<(Place, Place)>,
    /// What stays selected while the mouse moves: a word or a line.
    anchor: (Place, Place),
}

struct Terminal {
    tabs: Vec<Tab>,
    now: usize,
    last_label: u32,
    /// Receives everything. Both ends.
    messages: Cap,
    /// Last place of the mouse while it is held.
    held: Option<(i32, i32)>,
    status: Option<String>,
}

struct Shown(Screen);

impl Backend for Shown {
    type Reader = Cap;

    fn answer(&mut self, reader: Cap, line: &[u8]) -> bool {
        let sent = reader.try_send(line).is_ok();
        let _ = reader.close();
        sent
    }

    fn dismiss(&mut self, reader: Cap) {
        let _ = reader.close();
    }

    fn interrupt(&mut self, sender: u32, pid: u32) -> bool {
        // A program may only name one that it started itself.
        descends(pid as u64, sender as u64) && kill_all(pid as u64).is_ok()
    }

    fn echo(&mut self, text: &[u8]) {
        self.0.print(text);
    }
}

fn main(_: u64) -> u32 {
    let start = || {
        let both = endpoint()?;
        watch_children(both)?;
        if files::stat("/Documents").is_ok() {
            env::set_folder("/Documents".into());
        }
        let mut app = Terminal {
            tabs: Vec::new(),
            now: 0,
            last_label: 0,
            messages: both,
            held: None,
            status: None,
        };
        app.open()?;
        Ok(app)
    };
    match start() {
        Ok(mut app) => ui::run("term", (720, 460), Some(app.messages), &mut app),
        Err(e) => {
            let e: SysError = e;
            eprintln!("term: {e:?}");
            1
        }
    }
}

impl Terminal {
    /// Opens a tab with a new shell, and shows it.
    fn open(&mut self) -> Result<(), SysError> {
        self.last_label += 1;
        let to_us = self.messages.label(self.last_label)?;
        let shell = Command {
            console: Some(to_us),
            ..Command::new("sh", &[])
        }
        .start();
        let _ = to_us.close();
        self.tabs.push(Tab {
            label: self.last_label,
            shell: shell?,
            input: Input::new(),
            shown: Shown(Screen::new()),
            scroll: 0,
            selection: None,
            anchor: Default::default(),
        });
        self.now = self.tabs.len() - 1;
        Ok(())
    }

    fn act(&mut self, action: TabAction) {
        self.status = None;
        match action {
            TabAction::Show(i) => self.now = i.min(self.tabs.len() - 1),
            // Its programs end with the shell, and then the tab goes.
            TabAction::Close(i) => {
                if let Some(tab) = self.tabs.get(i) {
                    let _ = kill(tab.shell);
                }
            }
            TabAction::New if self.tabs.len() >= MAX_TABS => {
                self.status = Some("There are too many tabs. Close one first".into());
            }
            TabAction::New => {
                if let Err(e) = self.open() {
                    self.status = Some(alloc::format!("Cannot open a tab: {e:?}"));
                }
            }
        }
    }
}

impl Tab {
    fn title(&self) -> String {
        self.input.last_line().unwrap_or_else(|| "Shell".into())
    }

    fn message(&mut self, data: &[u8], cap: Option<Cap>, sender: u64) {
        match (data.split_first(), cap) {
            (Some((&console::WRITE, text)), cap) => {
                let before = self.shown.0.len();
                self.shown.echo(text);
                if self.scroll > 0 {
                    // What the user reads stays where it is.
                    self.scroll += self.shown.0.len() - before;
                }
                cap.map(Cap::close);
            }
            (Some((&(console::READ | console::READ_SECRET), prompt)), Some(reader)) => {
                let secret = data[0] == console::READ_SECRET;
                let what = if secret { Reading::Secret } else { Reading::Line };
                self.input.read_after(reader, what, prompt, &mut self.shown)
            }
            (Some((&console::EDIT, [how, insert @ ..])), Some(reader)) => match *how {
                console::EDIT_NEW => self.input.read(reader, Reading::Edit, &mut self.shown),
                how => {
                    let redraw = how == console::EDIT_REDRAW;
                    self.input.read_on(reader, insert, redraw, &mut self.shown)
                }
            },
            (Some((&console::INTERRUPT, _)), Some(watcher)) => {
                self.input.watch(watcher, &mut self.shown)
            }
            (Some((&console::FOREGROUND, pids)), _) => {
                self.input.set_foreground(sender as u32, pids)
            }
            (_, cap) => drop(cap.map(Cap::close)),
        }
    }

    fn selected_text(&self) -> Option<String> {
        let (from, to) = self.selection?;
        Some(self.shown.0.text(from, to)).filter(|t| !t.is_empty())
    }

    /// The place in the text under the mouse.
    fn place_at(&self, area: Rect, x: i32, y: i32) -> Place {
        let (columns, rows) = size(area);
        let wanted = ((y - area.y).div_euclid(MONO_H)).clamp(0, rows as i32 - 1) as usize;
        let column = ((x - area.x + MONO_W / 2) / MONO_W).clamp(0, columns as i32) as usize;
        let mut place = (0, 0);
        self.shown.0.rows(columns, rows, self.scroll, |r| {
            // Below the last row counts as that row.
            if r.row <= wanted {
                place = (r.place.0, r.place.1 + column.min(text_width(r.text)));
            }
        });
        place
    }

    fn drag(&mut self, area: Rect, x: i32, y: i32) {
        let to = self.place_at(area, x, y);
        let (from, until) = self.anchor;
        let selected = if to < from { (to, until) } else { (from, to.max(until)) };
        self.selection = Some(selected);
    }

    fn key(&mut self, k: Key, rows: usize) {
        let mut send = |bytes: &[u8]| bytes.iter().for_each(|b| self.input.key(*b, &mut self.shown));
        match (k.code, k.shortcut()) {
            (key::PAGE_UP, _) => return self.scroll += rows.saturating_sub(1).max(1),
            (key::PAGE_DOWN, _) => return self.scroll = self.scroll.saturating_sub(rows.saturating_sub(1).max(1)),
            (key::HOME, _) if k.ctrl() => return self.scroll = usize::MAX,
            (key::ENTER, _) => send(b"\n"),
            (key::BACKSPACE, _) => send(&[BACKSPACE]),
            (key::DELETE, _) => send(b"\x1b[3~"),
            (key::TAB, _) => send(&[TAB]),
            (key::UP, _) => send(&[PREVIOUS_LINE]),
            (key::DOWN, _) => send(&[NEXT_LINE]),
            (key::LEFT, _) => send(&[LEFT]),
            (key::RIGHT, _) => send(&[RIGHT]),
            (key::HOME, _) => send(&[HOME]),
            (key::END, _) if k.ctrl() => {}
            (key::END, _) => send(&[END]),
            (_, Some(b'c')) if k.shift() || self.selection.is_some() => {
                if let Some(text) = self.selected_text() {
                    windows::copy(&text);
                }
            }
            (_, Some(b'c')) => send(&[CTRL_C]),
            (_, Some(b'v')) => {
                // Pasting must not run anything: only Enter does.
                let text = windows::paste().unwrap_or_default();
                let text = text.trim_end_matches(['\n', '\r']);
                send(text.replace(|c: char| c.is_control(), " ").as_bytes());
            }
            // Ctrl-A, Ctrl-U and so on, as on the serial port.
            (_, Some(c @ (b'a' | b'b' | b'd' | b'e' | b'f' | b'k' | b'n' | b'p' | b'u' | b'w'))) => {
                send(&[c & 0x1F])
            }
            _ => match k.typed() {
                Some(c) => send(c.encode_utf8(&mut [0; 4]).as_bytes()),
                None => return,
            },
        }
        self.selection = None;
        self.scroll = 0;
    }
}

fn size(area: Rect) -> (usize, usize) {
    ((area.w / MONO_W).max(1) as usize, (area.h / MONO_H).max(1) as usize)
}

impl App for Terminal {
    fn message(&mut self, ui: &mut Ui, data: &[u8], cap: Option<Cap>, from: &Received) {
        if let Some((pid, _)) = ended_child(from.sender, data) {
            // It was closed, or left with `exit`.
            if let Some(i) = self.tabs.iter().position(|t| t.shell == pid) {
                let mut tab = self.tabs.remove(i);
                tab.input.close(&mut tab.shown);
                self.now -= (self.now > i || self.now == self.tabs.len() && i > 0) as usize;
                ui.quit |= self.tabs.is_empty();
            }
            return;
        }
        match self.tabs.iter_mut().find(|t| t.label == from.label) {
            Some(tab) => tab.message(data, cap, from.sender),
            None => drop(cap.map(Cap::close)),
        }
    }

    fn frame(&mut self, ui: &mut Ui) {
        if self.tabs.is_empty() {
            return;
        }
        let t = ui.theme;
        let mut area = ui.area;
        let titles: Vec<String> = self.tabs.iter().map(Tab::title).collect();
        let key = ui.key().filter(|k| k.ctrl() && k.shift());
        let action = match key.and_then(Key::shortcut) {
            Some(b't') => Some(TabAction::New),
            Some(b'w') => Some(TabAction::Close(self.now)),
            _ => None,
        };
        let has_shortcut = action.is_some();
        if let Some(action) = ui.tabs(&mut area, &titles, self.now).or(action) {
            self.act(action);
        }
        ui.canvas.fill(area, t.window);
        ui.cursor(area, windows::Cursor::Text);
        ui.takes_text();
        if let Some(status) = &self.status {
            let line = area.cut_bottom(26);
            ui.canvas.fill(line, t.sidebar);
            ui.canvas.fill(Rect::new(line.x, line.y, line.w, 1), t.line);
            let inner = Rect::new(line.x + PAD, line.y, (line.w - 2 * PAD).max(0), line.h);
            ui.canvas.label(inner, status, Font::Small, t.amber);
        }
        let whole = area;
        let area = area.inset(PAD);
        let (columns, rows) = size(area);
        let Some(tab) = self.tabs.get_mut(self.now) else { return };
        match ui.event {
            Event::Wheel(steps) => tab.scroll = tab.scroll.saturating_add_signed(-3 * steps as isize),
            Event::Key(k) if !has_shortcut => {
                self.status = None;
                tab.key(k, rows);
            }
            Event::Down { x, y, clicks } if whole.contains(x, y) => {
                let at = tab.place_at(area, x, y);
                tab.anchor = match clicks {
                    1 => (at, at),
                    2 => tab.shown.0.word((at.0, at.1.saturating_sub((x < area.x + at.1 as i32 * MONO_W) as usize))),
                    _ => ((at.0, 0), (at.0, usize::MAX)),
                };
                tab.selection = (clicks > 1).then_some(tab.anchor);
                self.held = Some((x, y));
            }
            Event::Drag { x, y } if self.held.is_some() => {
                tab.drag(area, x, y);
                self.held = Some((x, y));
            }
            Event::Up => {
                self.held = None;
                tab.selection = tab.selection.filter(|(a, b)| a != b);
            }
            _ => {}
        }
        // The text moves along while the mouse is held outside of it.
        if let Some((x, y)) = self.held.filter(|(_, y)| *y < area.y || *y >= area.bottom()) {
            if ui.event == Event::Tick && tab.selection.is_some() {
                tab.scroll = tab.scroll.saturating_add_signed(if y < area.y { 1 } else { -1 });
                tab.drag(area, x, y);
            }
            ui.wake_in(DRAG_MS);
        }

        let selection = tab.selection;
        let cursor_bg = mix(t.accent, t.window, 90);
        let mut first = 0;
        tab.scroll = tab.shown.0.rows(columns, rows, tab.scroll, |r| {
            let y = area.y + r.row as i32 * MONO_H;
            let x_of = |column: usize| area.x + column as i32 * MONO_W;
            if let Some((from, to)) = selection {
                let width = text_width(r.text);
                let in_row = |p: Place| match p.0.cmp(&r.place.0) {
                    core::cmp::Ordering::Less => 0,
                    core::cmp::Ordering::Equal => p.1.saturating_sub(r.place.1).min(width),
                    core::cmp::Ordering::Greater => width,
                };
                let (start, end) = (in_row(from), in_row(to));
                if end > start {
                    let r = Rect::new(x_of(start), y, x_of(end) - x_of(start), MONO_H);
                    ui.canvas.fill(r, t.selection);
                }
            }
            if let Some(column) = r.cursor {
                ui.canvas.round(Rect::new(x_of(column), y, MONO_W, MONO_H), 3, cursor_bg);
            }
            ui.canvas.text(area.x, y, r.text, Font::Mono, t.text);
            first = first.max(r.row + 1);
        });
        if tab.scroll > 0 {
            // Roughly: long lines take several rows.
            let total = tab.shown.0.len().max(tab.scroll + rows);
            let track = Rect::new(whole.x, whole.y + 4, whole.w, (whole.h - 14).max(0));
            ui.scrollbar(track, total - rows - tab.scroll, rows, total);
        }
    }
}
