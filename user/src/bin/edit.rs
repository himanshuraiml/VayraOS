//! The text editor.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use new_os_hal::text::{Move, Pos, Text};
use vayra_user::files::{file_name, Kind};
use vayra_user::gfx::{Font, Rect, MONO_H, MONO_W};
use vayra_user::trees;
use vayra_user::ui::{self, key, App, Event, Field, Key, Ui};
use vayra_user::*;

entry!(main);

/// Larger files are refused: every line is held in memory.
const MAX_SIZE: u64 = 8 * 1024 * 1024;

#[derive(Clone, Copy, PartialEq)]
enum After {
    Stay,
    Quit,
}

enum Dialog {
    Unsaved,
    SaveAs(Field, After),
    Replace(String, After),
}

struct Editor {
    text: Text,
    path: Option<String>,
    /// Suggested when the user saves for the first time.
    suggested: String,
    changed: bool,
    first: usize,
    /// First visible column.
    left: usize,
    visible: usize,
    dialog: Option<Dialog>,
    status: Result<String, String>,
}

fn load(path: &str) -> Result<String, String> {
    let info = trees::say(path, files::stat(path))?;
    if info.kind == Kind::Dir {
        return Err(format!("{path} is a folder"));
    }
    if info.size > MAX_SIZE {
        return Err(format!("{path} is too large to edit"));
    }
    let content = trees::say(path, files::read_all(path))?;
    String::from_utf8(content).map_err(|_| format!("{path} is not a text file"))
}

fn main(_: u64) -> u32 {
    let mut app = Editor {
        text: Text::new(""),
        path: None,
        suggested: "/Documents/Untitled.txt".into(),
        changed: false,
        first: 0,
        left: 0,
        visible: 1,
        dialog: None,
        status: Ok(String::new()),
    };
    if let Some(name) = env::args().get(1) {
        let path = files::full_path(name);
        let is_new = files::stat(&path) == Err(files::FileError::Fs(files::FsError::NotFound));
        match load(&path) {
            Ok(content) => app.text = Text::new(&content),
            Err(_) if is_new => app.status = Ok("New file".into()),
            Err(e) => app.status = Err(e),
        }
        if app.status.is_ok() {
            app.path = Some(path);
        }
    }
    if let Some(state) = env::take_state() {
        app.go_on_with(&state);
    }
    ui::run("edit", (700, 480), None, &mut app)
}

impl Editor {
    /// The opposite of [`App::state`]. The other device may send anything.
    fn go_on_with(&mut self, state: &[u8]) {
        let read = || {
            let mut parts = core::str::from_utf8(state).ok()?.splitn(4, '\n');
            let (line, column) = (parts.next()?.parse().ok()?, parts.next()?.parse().ok()?);
            Some((line, column, parts.next()?, parts.next()?))
        };
        let Some((line, column, path, text)) = read() else {
            self.status = Err("What came from the other device cannot be read".into());
            return;
        };
        self.text = Text::new(text);
        let cursor = self.text.at_column(line, column);
        self.text.place(cursor, false);
        self.first = cursor.line.saturating_sub(5);
        // The file is on the other device, so this one has nothing of it yet.
        self.changed = true;
        if path.starts_with('/') {
            self.suggested = path.into();
        }
    }

    /// Saves to the file it came from, or asks for one.
    fn save(&mut self, after: After, ui: &mut Ui) {
        match self.path.clone() {
            Some(path) => self.save_to(path, after, ui),
            None => self.ask_path(after),
        }
    }

    fn ask_path(&mut self, after: After) {
        let path = self.path.as_deref().unwrap_or(&self.suggested);
        self.dialog = Some(Dialog::SaveAs(Field::new(path), after));
    }

    fn save_to(&mut self, path: String, after: After, ui: &mut Ui) {
        match trees::save(&path, self.text.content().as_bytes()) {
            Ok(()) => {
                self.status = Ok(format!("Saved {path}"));
                self.path = Some(path);
                self.changed = false;
                ui.quit |= after == After::Quit;
            }
            Err(e) => self.status = Err(format!("Not saved. {e}")),
        }
    }

    fn answer_dialog(&mut self, ui: &mut Ui) {
        let Some(mut dialog) = self.dialog.take() else { return };
        match &mut dialog {
            Dialog::Unsaved => {
                let answers = ["Cancel", "Discard", "Save"];
                match ui.ask("Save changes?", "Your last changes are not saved.", &answers, false) {
                    None => self.dialog = Some(dialog),
                    Some(0) => {}
                    Some(1) => ui.quit = true,
                    Some(_) => self.save(After::Quit, ui),
                }
            }
            Dialog::SaveAs(field, after) => match ui.ask_name("Save as", field, "Save") {
                None => self.dialog = Some(dialog),
                Some(None) => {}
                Some(Some(typed)) => {
                    let path = files::full_path(&typed);
                    let other = self.path.as_ref() != Some(&path);
                    match other && files::stat(&path).is_ok() {
                        true => self.dialog = Some(Dialog::Replace(path, *after)),
                        false => self.save_to(path, *after, ui),
                    }
                }
            },
            Dialog::Replace(path, after) => {
                let question = format!("{} already exists.", file_name(path));
                match ui.ask("Replace the file?", &question, &["Cancel", "Replace"], true) {
                    None => self.dialog = Some(dialog),
                    Some(0) => {}
                    Some(_) => self.save_to(path.clone(), *after, ui),
                }
            }
        }
    }

    fn copy(&mut self) -> bool {
        let Some(range) = self.text.selection() else { return false };
        let copied = windows::copy(&self.text.between(range));
        if !copied {
            self.status = Err("The clipboard is not available".into());
        }
        copied
    }

    fn key(&mut self, k: Key, ui: &mut Ui) {
        let page = self.visible.max(2) - 1;
        let step = match (k.code, k.ctrl()) {
            (key::LEFT, _) => Some(Move::Left),
            (key::RIGHT, _) => Some(Move::Right),
            (key::UP, _) => Some(Move::Up(1)),
            (key::DOWN, _) => Some(Move::Down(1)),
            (key::PAGE_UP, _) => Some(Move::Up(page)),
            (key::PAGE_DOWN, _) => Some(Move::Down(page)),
            (key::HOME, false) => Some(Move::LineStart),
            (key::END, false) => Some(Move::LineEnd),
            (key::HOME, true) => Some(Move::Start),
            (key::END, true) => Some(Move::End),
            _ => None,
        };
        if let Some(step) = step {
            self.text.go(step, k.shift());
            return self.reveal();
        }
        const TAB: i32 = 15;
        let changed = match (k.code, k.shortcut()) {
            (key::ENTER, _) => self.insert("\n"),
            (TAB, _) => self.insert("    "),
            (key::BACKSPACE, _) => self.edit(Text::backspace),
            (key::DELETE, _) => self.edit(Text::delete),
            (_, Some(b's')) if k.shift() => return self.ask_path(After::Stay),
            (_, Some(b's')) => return self.save(After::Stay, ui),
            (_, Some(b'a')) => return self.text.select_all(),
            (_, Some(b'c')) => {
                self.copy();
                return;
            }
            (_, Some(b'x')) => self.copy() && self.edit(Text::delete),
            (_, Some(b'v')) => windows::paste().is_some_and(|text| self.insert(&text)),
            (_, Some(b'z')) if k.shift() => self.text.redo(),
            (_, Some(b'z')) => self.text.undo(),
            (_, Some(b'y')) => self.text.redo(),
            _ => match k.typed() {
                Some(c) => self.insert(c.encode_utf8(&mut [0; 4])),
                None => return,
            },
        };
        if changed {
            self.changed = true;
            self.status = Ok(String::new());
        }
        self.reveal();
    }

    fn insert(&mut self, text: &str) -> bool {
        self.edit(|t| t.insert(text))
    }

    fn edit(&mut self, change: impl FnOnce(&mut Text)) -> bool {
        change(&mut self.text);
        true
    }

    fn column(&self, p: Pos) -> usize {
        self.text.lines()[p.line][..p.at].chars().count()
    }

    fn reveal(&mut self) {
        self.first = ui::scroll_to(self.first, self.visible, self.text.cursor.line);
    }
}

impl App for Editor {
    fn frame(&mut self, ui: &mut Ui) {
        let t = ui.theme;
        let held = self.dialog.is_some().then(|| ui.hold_event());
        let mut area = ui.area;
        let buttons = [("Save", true), ("Save as", true), ("Undo", true), ("Redo", true), ("Open", true)];
        match ui.toolbar(&mut area, &buttons) {
            Some(0) => self.save(After::Stay, ui),
            Some(1) => self.ask_path(After::Stay),
            Some(2) => self.changed |= self.text.undo(),
            Some(3) => self.changed |= self.text.redo(),
            Some(_) => drop(windows::launch("files", &[])),
            None => {}
        }
        let bar = area.cut_bottom(28);
        let numbers = self.text.lines().len().to_string().len().max(3) as i32;
        let gutter = numbers * MONO_W + 20;
        let page = Rect::new(gutter, area.y, area.w - gutter, area.h);
        self.visible = (page.h / MONO_H).max(1) as usize;
        ui::scroll(ui, &mut self.first, self.visible, self.text.lines().len());

        if let Some(k) = ui.key() {
            self.key(k, ui);
        }
        let columns = ((page.w - 8) / MONO_W).max(1) as usize;
        let at = |e: &Self, x: i32, y: i32| {
            let line = (y - page.y).div_euclid(MONO_H) + e.first as i32;
            let last = e.text.lines().len() - 1;
            let column = ((x - page.x + MONO_W / 2) / MONO_W).max(0) as usize + e.left;
            e.text.at_column((line.max(0) as usize).min(last), column)
        };
        match ui.event {
            Event::Down { x, y, .. } if area.contains(x, y) => {
                let to = at(self, x, y);
                self.text.place(to, false);
                self.reveal();
            }
            // Dragging started in the text if something there is being selected.
            Event::Drag { x, y } if y >= area.y => {
                let to = at(self, x, y);
                self.text.place(to, true);
                self.reveal();
            }
            _ => {}
        }
        if ui.event != Event::None {
            let column = self.column(self.text.cursor);
            self.left = self.left.clamp((column + 1).saturating_sub(columns), column);
        }

        let selection = self.text.selection();
        ui.canvas.fill(Rect::new(0, area.y, gutter - 8, area.h), t.sidebar);
        let clip = ui.canvas.clip();
        for (row, i) in (self.first..self.text.lines().len()).take(self.visible).enumerate() {
            let y = page.y + row as i32 * MONO_H;
            let line = &self.text.lines()[i];
            let number = (i + 1).to_string();
            let x = gutter - 14 - number.len() as i32 * MONO_W;
            ui.canvas.text(x, y, &number, Font::Mono, t.muted);
            ui.canvas.set_clip(page.intersect(clip));
            let x_of = |column: usize| page.x + (column as i32 - self.left as i32) * MONO_W;
            if let Some((from, to)) = selection.filter(|(a, b)| a.line <= i && i <= b.line) {
                let start = if from.line == i { self.column(from) } else { 0 };
                // One more column shows that the line break is selected.
                let end = if to.line == i { self.column(to) } else { line.chars().count() + 1 };
                let r = Rect::new(x_of(start), y, (end - start) as i32 * MONO_W, MONO_H);
                ui.canvas.fill(r, t.accent_soft);
            }
            let shown = line.chars().skip(self.left).take(columns + 1);
            let shown: String = shown.map(|c| if c == '\t' || c == '\r' { ' ' } else { c }).collect();
            ui.canvas.text(page.x, y, &shown, Font::Mono, t.text);
            if self.text.cursor.line == i {
                let x = x_of(self.column(self.text.cursor));
                ui.canvas.fill(Rect::new(x, y, 2, MONO_H), t.accent);
            }
            ui.canvas.set_clip(clip);
        }
        ui.scrollbar(area, self.first, self.visible, self.text.lines().len());

        ui.canvas.fill(bar, t.sidebar);
        let cursor = self.text.cursor;
        let place = format!("Line {}, column {}", cursor.line + 1, self.column(cursor) + 1);
        let width = Font::Ui.width(&place);
        ui.canvas.label(Rect::new(bar.w - width - 14, bar.y, width, bar.h), &place, Font::Ui, t.muted);
        let room = Rect::new(14, bar.y, bar.w - width - 42, bar.h);
        match &self.status {
            Err(e) => ui.canvas.label(room, e, Font::Ui, t.amber),
            Ok(_) if self.changed => ui.canvas.label(room, "Not saved yet", Font::Ui, t.muted),
            Ok(text) => ui.canvas.label(room, text, Font::Ui, t.muted),
        }
        let name = match file_name(self.path.as_ref().unwrap_or(&self.suggested)) {
            "Untitled.txt" if self.path.is_none() => "Untitled",
            name => name,
        };
        let mark = if self.changed { "* " } else { "" };
        ui.set_title(&format!("{mark}{name} - Editor"));

        if let Some(held) = held {
            ui.event = held;
        }
        if held.is_some() || ui.event == Event::None {
            self.answer_dialog(ui);
        }
    }

    /// Line and column of the cursor, path, and text, each on a new line.
    fn state(&self) -> Option<Vec<u8>> {
        let cursor = self.text.cursor;
        let path = self.path.as_ref().unwrap_or(&self.suggested);
        let head = format!("{}\n{}\n{}\n", cursor.line, self.column(cursor), path.replace('\n', " "));
        Some([head.as_bytes(), self.text.content().as_bytes()].concat())
    }

    fn close(&mut self, _: &mut Ui) -> bool {
        if self.changed {
            self.dialog = Some(Dialog::Unsaved);
        }
        !self.changed
    }
}
