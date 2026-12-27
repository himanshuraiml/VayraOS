//! Files: look through folders, and create, copy, move, rename and delete what is there.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use new_os_abi::syscall::console;
use vayra_user::env::Command;
use vayra_user::files::{file_name, join, Entry, Kind};
use vayra_user::gfx::{Font, Rect, WHITE};
use vayra_user::trees::{self, say, Outcome};
use vayra_user::ui::{self, key, App, Event, Field, Ui};
use vayra_user::*;

entry!(main);

const ROW: i32 = 32;
/// What the clipboard holds after Copy or Cut: one of these, then the path.
const COPY: &str = "copy ";
const CUT: &str = "move ";

enum Dialog {
    NewFolder(Field),
    NewFile(Field),
    Rename(Field),
    Delete,
}

struct Files {
    folder: String,
    entries: Vec<Entry>,
    selected: Option<usize>,
    first: usize,
    /// Rows that fit.
    visible: usize,
    dialog: Option<Dialog>,
    /// Shown at the bottom.
    status: Result<String, String>,
    /// Where programs started from here report.
    reports: Cap,
    /// The program that sends a file, and what it said so far.
    sending: Option<(u64, String)>,
}

fn main(_: u64) -> u32 {
    let Ok(reports) = endpoint() else { return 1 };
    if watch_children(reports).is_err() {
        return 1;
    }
    let mut app = Files {
        folder: String::new(),
        entries: Vec::new(),
        selected: None,
        first: 0,
        visible: 1,
        dialog: None,
        status: Ok(String::new()),
        reports,
        sending: None,
    };
    let start = match env::args().get(1) {
        Some(path) => files::full_path(path),
        None => "/Documents".into(),
    };
    if !app.open_folder(&start) {
        app.open_folder("/");
    }
    ui::run("files", (720, 460), Some(reports), &mut app)
}

impl Files {
    fn open_folder(&mut self, path: &str) -> bool {
        let entries = match say(path, files::list(path)) {
            Ok(e) => e,
            Err(e) => {
                self.status = Err(e);
                return false;
            }
        };
        self.folder = path.into();
        self.selected = None;
        self.first = 0;
        self.show(entries);
        true
    }

    fn show(&mut self, mut entries: Vec<Entry>) {
        entries.sort_by_key(|e| (e.stat.kind != Kind::Dir, e.name.to_lowercase()));
        self.entries = entries;
        let free = files::usage().map_or(0, |u| u.free_blocks * 4096);
        let count = self.entries.len();
        let items = if count == 1 { "item" } else { "items" };
        self.status = Ok(format!("{count} {items}, {} free", ui::size(free)));
    }

    /// Reads the folder again and selects `name`, or what was selected before.
    fn refresh(&mut self, name: Option<&str>) {
        let before = self.current().map(|e| e.name.clone());
        let folder = self.folder.clone();
        match files::list(&folder) {
            Ok(entries) => self.show(entries),
            // It may have been deleted elsewhere.
            Err(_) => {
                self.open_folder("/");
                return;
            }
        }
        let name = name.or(before.as_deref());
        let found = self.entries.iter().position(|e| Some(e.name.as_str()) == name);
        // If it is gone, the one that took its place.
        let last = self.entries.len().checked_sub(1);
        self.selected = found.or(self.selected.and_then(|i| last.map(|last| i.min(last))));
        self.reveal();
    }

    fn reveal(&mut self) {
        if let Some(i) = self.selected {
            self.first = ui::scroll_to(self.first, self.visible, i);
        }
    }

    fn current(&self) -> Option<&Entry> {
        self.entries.get(self.selected?)
    }

    fn current_path(&self) -> Option<String> {
        Some(join(&self.folder, &self.current()?.name))
    }

    fn up(&mut self) {
        let from = self.folder.clone();
        let parent = files::full_path(&join(&from, ".."));
        if from != "/" && self.open_folder(&parent) {
            self.refresh(Some(file_name(&from)));
        }
    }

    fn open(&mut self) {
        let Some(path) = self.current_path() else { return };
        if self.current().is_some_and(|e| e.stat.kind == Kind::Dir) {
            self.open_folder(&path);
        } else {
            let app = if sound::is_sound(&path) { "music" } else { "edit" };
            if windows::launch(app, &[&path]).is_err() {
                self.status = Err("Cannot open an app for this".into());
            }
        }
    }

    fn finish(&mut self, result: Outcome, select: Option<&str>) {
        self.refresh(select);
        if let Err(e) = result.and_then(|_| say(&self.folder, files::sync())) {
            self.status = Err(e);
        }
    }

    fn put_on_clipboard(&mut self, action: &str) {
        if let Some(path) = self.current_path() {
            let done = if action == CUT { "Ready to move" } else { "Copied" };
            self.status = match windows::copy(&format!("{action}{path}")) {
                true => Ok(format!("{done}: {}. Now choose a folder and paste.", file_name(&path))),
                false => Err("The clipboard is not available".into()),
            };
        }
    }

    fn paste(&mut self) {
        let text = windows::paste().unwrap_or_default();
        if let Some(from) = text.strip_prefix(COPY) {
            let to = trees::free_name(from, &self.folder);
            let result = trees::copy(from, &to);
            self.finish(result, Some(file_name(&to)));
        } else if let Some(from) = text.strip_prefix(CUT) {
            let to = join(&self.folder, file_name(from));
            if to != from {
                let result = move_to(from, &to);
                self.finish(result, Some(file_name(&to)));
            }
        } else {
            self.status = Err("Copy or cut a file first".into());
        }
    }

    fn answer_dialog(&mut self, ui: &mut Ui) {
        let Some(dialog) = &mut self.dialog else { return };
        let answer = match dialog {
            Dialog::NewFolder(f) => ui.ask_name("New folder", f, "Create"),
            Dialog::NewFile(f) => ui.ask_name("New file", f, "Create"),
            Dialog::Rename(f) => ui.ask_name("Rename", f, "Rename"),
            Dialog::Delete => {
                let name = self.selected.and_then(|i| self.entries.get(i)).map(|e| &e.name);
                let question = format!("\"{}\" cannot be brought back.", name.map_or("", |n| n));
                match ui.ask("Delete?", &question, &["Cancel", "Delete"], true) {
                    None => None,
                    Some(0) => Some(None),
                    Some(_) => Some(Some(String::new())),
                }
            }
        };
        let Some(answer) = answer else { return };
        let Some(dialog) = self.dialog.take() else { return };
        let Some(name) = answer else { return };
        if name.contains('/') || name == "." || name == ".." {
            self.status = Err(format!("\"{name}\" cannot be used as a name"));
            return;
        }
        let path = join(&self.folder, &name);
        let result = match dialog {
            Dialog::Delete => self.current_path().map_or(Ok(()), |p| trees::remove(&p)),
            Dialog::Rename(_) => match self.current_path() {
                Some(from) if from != path => move_to(&from, &path),
                _ => Ok(()),
            },
            Dialog::NewFolder(_) => say(&path, files::make_folder(&path)),
            Dialog::NewFile(_) => free(&path).and_then(|_| say(&path, files::create(&path))),
        };
        self.finish(result, Some(name.as_str()).filter(|n| !n.is_empty()));
    }

    fn keyboard(&mut self, ui: &Ui) {
        let Some(k) = ui.key() else { return };
        let last = self.entries.len().saturating_sub(1);
        let at = self.selected;
        let step = self.visible.max(2) - 1;
        let to = match k.code {
            key::UP => at.map_or(last, |i| i.saturating_sub(1)),
            key::DOWN => at.map_or(0, |i| i + 1),
            key::PAGE_UP => at.map_or(0, |i| i.saturating_sub(step)),
            key::PAGE_DOWN => at.map_or(0, |i| i + step),
            key::HOME => 0,
            key::END => last,
            key::ENTER => return self.open(),
            key::BACKSPACE => return self.up(),
            key::F2 => return self.act(3),
            key::DELETE => return self.act(7),
            _ => match k.shortcut() {
                Some(b'c') => return self.act(4),
                Some(b'x') => return self.act(5),
                Some(b'v') => return self.act(6),
                _ => return,
            },
        };
        if !self.entries.is_empty() {
            self.selected = Some(to.min(last));
            self.reveal();
        }
    }

    /// Sends a file to the user's other device. Another program does it, since it can take
    /// long.
    fn send(&mut self) {
        let Some(path) = self.current_path() else { return };
        let args = ["send".into(), path];
        let start = || {
            let console = self.reports.restrict(Rights::WRITE)?;
            let started = Command { console: Some(console), ..Command::new("link", &args) }.start();
            console.close()?;
            started
        };
        self.status = match start() {
            Ok(pid) => {
                self.sending = Some((pid, String::new()));
                Ok(format!("Sending {} ...", file_name(&args[1])))
            }
            Err(_) => Err("Not enough memory to send it".into()),
        };
    }

    /// The buttons of the toolbar.
    fn act(&mut self, button: usize) {
        let name = self.current().map(|e| e.name.clone());
        match (button, name) {
            (0, _) => self.up(),
            (1, _) => self.dialog = Some(Dialog::NewFolder(Field::new("New folder"))),
            (2, _) => self.dialog = Some(Dialog::NewFile(Field::new("New file.txt"))),
            (3, Some(name)) => self.dialog = Some(Dialog::Rename(Field::new(&name))),
            (4, _) => self.put_on_clipboard(COPY),
            (5, _) => self.put_on_clipboard(CUT),
            (6, _) => self.paste(),
            (7, Some(_)) => self.dialog = Some(Dialog::Delete),
            (8, Some(_)) => self.send(),
            _ => {}
        }
    }
}

/// Fails if something is there already, so that nothing is replaced by accident.
fn free(path: &str) -> Outcome {
    match files::stat(path) {
        Ok(_) => Err(format!("{} already exists here", file_name(path))),
        Err(_) => Ok(()),
    }
}

fn move_to(from: &str, to: &str) -> Outcome {
    free(to)?;
    say(from, files::rename(from, to))
}

impl App for Files {
    fn message(&mut self, _: &mut Ui, data: &[u8], cap: Option<Cap>, sender: u64) {
        if let Some(cap) = cap {
            let _ = cap.close();
        }
        let Some((pid, said)) = &mut self.sending else { return };
        match (ended_child(sender, data), data.split_first()) {
            (Some((ended, status)), _) if ended == *pid => {
                let said = said.trim().trim_start_matches("link: ").into();
                self.status = if status == 0 { Ok(said) } else { Err(said) };
                self.sending = None;
            }
            (None, Some((&console::WRITE, text))) if sender == *pid && said.len() < 1000 => {
                *said += &String::from_utf8_lossy(text);
            }
            _ => {}
        }
    }

    fn frame(&mut self, ui: &mut Ui) {
        let t = ui.theme;
        let held = self.dialog.is_some().then(|| ui.hold_event());
        if ui.event == Event::Focus {
            self.refresh(None);
        }
        let mut area = ui.area;
        let one = self.selected.is_some();
        let is_file = self.current().is_some_and(|e| e.stat.kind == Kind::File);
        let buttons = [
            ("Up", self.folder != "/"),
            ("New folder", true),
            ("New file", true),
            ("Rename", one),
            ("Copy", one),
            ("Cut", one),
            ("Paste", true),
            ("Delete", one),
            ("Send", is_file && self.sending.is_none() && env::link().is_some()),
        ];
        let pressed = ui.toolbar(&mut area, &buttons);

        let path = area.cut_top(30);
        ui.canvas.fill(path, t.sidebar);
        ui.canvas.label(path.inset(4).moved(10, 0), &self.folder, Font::Ui, t.accent);
        let status = area.cut_bottom(28);
        ui.canvas.fill(status, t.sidebar);
        let (text, color) = match &self.status {
            Ok(text) => (text, t.muted),
            Err(text) => (text, t.amber),
        };
        ui.canvas.label(Rect::new(14, status.y, status.w - 24, status.h), text, Font::Ui, color);

        self.visible = (area.h / ROW).max(1) as usize;
        ui::scroll(ui, &mut self.first, self.visible, self.entries.len());
        let mut open = false;
        for (row, i) in (self.first..self.entries.len()).take(self.visible).enumerate() {
            let r = Rect::new(area.x, area.y + row as i32 * ROW, area.w, ROW);
            if let Some(clicks) = ui.pressed(r) {
                open = clicks == 2 && self.selected == Some(i);
                self.selected = Some(i);
            }
            let e = &self.entries[i];
            if self.selected == Some(i) {
                ui.canvas.round(r.inset(2), 6, t.accent_soft);
            }
            let icon = Rect::new(r.x + 16, r.y + 8, 20, 16);
            if e.stat.kind == Kind::Dir {
                ui.canvas.round(Rect::new(icon.x, icon.y - 2, 9, 6), 2, 0x02_84C7);
                ui.canvas.round(icon, 3, 0x38_BDF8);
            } else {
                let page = Rect::new(icon.x + 3, icon.y - 1, 14, 18);
                ui.canvas.round(page, 2, WHITE);
                ui.canvas.outline(page, 2, t.border);
                (0..3).for_each(|n| {
                    ui.canvas.fill(Rect::new(page.x + 3, page.y + 5 + n * 4, 8, 1), 0x94_A3B8)
                });
            }
            let size = if e.stat.kind == Kind::Dir { String::new() } else { ui::size(e.stat.size) };
            let width = Font::Ui.width(&size);
            ui.canvas.label(Rect::new(r.x + 48, r.y, r.w - 80 - width, r.h), &e.name, Font::Ui, t.text);
            ui.canvas.label(Rect::new(r.right() - 18 - width, r.y, width, r.h), &size, Font::Ui, t.muted);
        }
        if self.entries.is_empty() {
            ui.canvas.centered(area, "This folder is empty", Font::Ui, t.muted);
        }
        ui.scrollbar(area, self.first, self.visible, self.entries.len());

        self.keyboard(ui);
        if let Some(button) = pressed {
            self.act(button);
        } else if open {
            self.open();
        }
        if let Some(held) = held {
            ui.event = held;
        }
        // A dialog that was just opened must not see the event that opened it.
        if held.is_some() || ui.event == Event::None {
            self.answer_dialog(ui);
        }
    }
}
