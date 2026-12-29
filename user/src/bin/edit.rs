//! The text editor: several files in tabs, find and replace, and colors for programs.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use new_os_hal::highlight::{self, Kind as Color, State};
use new_os_hal::text::{hits, text_width, Move, Pos, Text};
use vayra_user::files::{file_name, Kind};
use vayra_user::gfx::theme::Theme;
use vayra_user::gfx::{Font, Rect, MONO_H, MONO_W};
use vayra_user::trees;
use vayra_user::ui::{self, key, App, Event, Field, Key, TabAction, Ui};
use vayra_user::*;

entry!(main);

/// Larger files are refused: every line is held in memory.
const MAX_SIZE: u64 = 8 * 1024 * 1024;
const MAX_TABS: usize = 12;

#[derive(Clone, Copy, PartialEq)]
enum After {
    Stay,
    CloseTab,
    Quit,
}

enum Dialog {
    Unsaved(After),
    Open(Field),
    SaveAs(Field, After),
    Replace(String, After),
}

/// One file.
struct Doc {
    text: Text,
    path: Option<String>,
    /// Suggested when the user saves for the first time.
    suggested: String,
    changed: bool,
    first: usize,
    /// First visible column.
    left: usize,
    status: Result<String, String>,
    /// How the lines before each line leave the colors, as far as that is known.
    states: Vec<State>,
}

struct Find {
    what: Field,
    /// If the user also wants to replace.
    with: Option<Field>,
    in_with: bool,
    /// Whether it gets the keyboard, and not the text.
    active: bool,
}

struct Editor {
    docs: Vec<Doc>,
    now: usize,
    visible: usize,
    dialog: Option<Dialog>,
    find: Option<Find>,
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
    let mut app = Editor { docs: Vec::new(), now: 0, visible: 1, dialog: None, find: None };
    for name in env::args().iter().skip(1).take(MAX_TABS) {
        app.docs.push(Doc::open(&files::full_path(name)));
    }
    if app.docs.is_empty() {
        app.docs.push(Doc::new());
    }
    if let Some(state) = env::take_state() {
        app.docs[0].go_on_with(&state);
    }
    ui::run("edit", (700, 480), None, &mut app)
}

impl Doc {
    fn new() -> Self {
        Self {
            text: Text::new(""),
            path: None,
            suggested: "/Documents/Untitled.txt".into(),
            changed: false,
            first: 0,
            left: 0,
            status: Ok(String::new()),
            states: Vec::new(),
        }
    }

    fn open(path: &str) -> Self {
        let mut doc = Self::new();
        let is_new = files::stat(path) == Err(files::FileError::Fs(files::FsError::NotFound));
        match load(path) {
            Ok(content) => doc.text = Text::new(&content),
            Err(_) if is_new => doc.status = Ok("New file".into()),
            Err(e) => doc.status = Err(e),
        }
        if doc.status.is_ok() {
            doc.path = Some(path.into());
        }
        doc
    }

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

    fn name(&self) -> &str {
        match file_name(self.path.as_ref().unwrap_or(&self.suggested)) {
            "Untitled.txt" if self.path.is_none() => "Untitled",
            name => name,
        }
    }

    fn title(&self) -> String {
        format!("{}{}", if self.changed { "* " } else { "" }, self.name())
    }

    /// Whether nothing was done with it, so that another file can take its place.
    fn is_unused(&self) -> bool {
        self.path.is_none() && !self.changed && self.status.is_ok()
    }

    fn copy(&mut self) -> bool {
        let Some(range) = self.text.selection() else { return false };
        let copied = windows::copy(&self.text.between(range));
        if !copied {
            self.status = Err("The clipboard is not available".into());
        }
        copied
    }

    fn edit(&mut self, change: impl FnOnce(&mut Text)) -> bool {
        change(&mut self.text);
        true
    }

    fn insert(&mut self, text: &str) -> bool {
        self.edit(|t| t.insert(text))
    }

    fn mark_changed(&mut self) {
        self.changed = true;
        self.status = Ok(String::new());
    }

    /// In cells.
    fn column(&self, p: Pos) -> usize {
        text_width(&self.text.lines()[p.line][..p.at])
    }

    fn reveal(&mut self, visible: usize) {
        self.first = ui::scroll_to(self.first, visible, self.text.cursor.line);
    }

    /// Goes to the next place with `what`, or if `stay`, to one at the cursor.
    fn search(&mut self, what: &str, back: bool, stay: bool) {
        let (start, end) = self.text.selection().unwrap_or((self.text.cursor, self.text.cursor));
        let from = if back || stay { start } else { end };
        if let Some(place) = self.text.find(what, from, back) {
            self.text.select(place);
        }
    }

    /// Whether what is selected is something that was found.
    fn has_found(&self, what: &str) -> bool {
        self.text.selection().is_some_and(|(from, to)| {
            from.line == to.line && hits(&self.text.lines()[from.line], what).contains(&(from.at, to.at))
        })
    }
}

fn color(kind: Color, t: &Theme) -> u32 {
    // Bright colors cannot be read on a bright ground.
    let is_light = t.window & 0xFF > 0x80;
    let pick = |dark, light| if is_light { light } else { dark };
    match kind {
        Color::Plain => t.text,
        Color::Keyword => pick(0xC4_9BFF, 0x7C_3AED),
        Color::Name => pick(0x7D_B4FF, 0x1D_4ED8),
        Color::Number => pick(0xFB_A06B, 0xC2_410C),
        Color::Text => pick(0x9B_DB8A, 0x15_803D),
        Color::Comment => t.muted,
    }
}

impl Editor {
    fn doc(&mut self) -> &mut Doc {
        &mut self.docs[self.now]
    }

    /// Saves to the file it came from, or asks for one.
    fn save(&mut self, after: After, ui: &mut Ui) {
        match self.doc().path.clone() {
            Some(path) => self.save_to(path, after, ui),
            None => self.ask_path(after),
        }
    }

    fn ask_path(&mut self, after: After) {
        let doc = self.doc();
        let path = doc.path.as_deref().unwrap_or(&doc.suggested);
        self.dialog = Some(Dialog::SaveAs(Field::new(path), after));
    }

    fn save_to(&mut self, path: String, after: After, ui: &mut Ui) {
        let doc = self.doc();
        match trees::save(&path, doc.text.content().as_bytes()) {
            Ok(()) => {
                doc.status = Ok(format!("Saved {path}"));
                doc.path = Some(path);
                doc.changed = false;
                doc.states.clear(); // It may be another language now.
                self.go_on(after, ui);
            }
            Err(e) => doc.status = Err(format!("Not saved. {e}")),
        }
    }

    /// The changes of this tab are saved or not wanted.
    fn go_on(&mut self, after: After, ui: &mut Ui) {
        match after {
            After::Stay => {}
            After::CloseTab => self.close_tab(self.now, ui),
            After::Quit => match self.docs.iter().position(|d| d.changed) {
                Some(other) => {
                    self.now = other;
                    self.dialog = Some(Dialog::Unsaved(After::Quit));
                }
                None => ui.quit = true,
            },
        }
    }

    fn close_tab(&mut self, i: usize, ui: &mut Ui) {
        self.now = i;
        if self.docs[i].changed {
            self.dialog = Some(Dialog::Unsaved(After::CloseTab));
            return;
        }
        self.docs.remove(i);
        self.now = i.min(self.docs.len().saturating_sub(1));
        if self.docs.is_empty() {
            self.docs.push(Doc::new()); // It is still drawn once.
            ui.quit = true;
        }
    }

    fn add(&mut self, doc: Doc) {
        if self.docs[self.now].is_unused() && doc.path.is_some() {
            self.docs[self.now] = doc;
        } else if self.docs.len() >= MAX_TABS {
            self.doc().status = Err("There are too many tabs. Close one first".into());
        } else {
            self.docs.push(doc);
            self.now = self.docs.len() - 1;
        }
    }

    fn open(&mut self, path: &str) {
        match self.docs.iter().position(|d| d.path.as_deref() == Some(path)) {
            Some(i) => self.now = i,
            None => match Doc::open(path) {
                Doc { path: None, status, .. } => self.doc().status = status,
                doc => self.add(doc),
            },
        }
    }

    fn act(&mut self, action: TabAction, ui: &mut Ui) {
        match action {
            TabAction::Show(i) => self.now = i.min(self.docs.len() - 1),
            TabAction::Close(i) => self.close_tab(i, ui),
            TabAction::New => self.add(Doc::new()),
        }
    }

    fn answer_dialog(&mut self, ui: &mut Ui) {
        let Some(mut dialog) = self.dialog.take() else { return };
        match &mut dialog {
            Dialog::Unsaved(after) => {
                let answers = ["Cancel", "Discard", "Save"];
                let text = match self.docs.len() {
                    1 => "Your last changes are not saved.".into(),
                    _ => format!("The last changes in {} are not saved.", self.doc().name()),
                };
                match ui.ask("Save changes?", &text, &answers, false) {
                    None => self.dialog = Some(dialog),
                    Some(0) => {}
                    Some(1) => {
                        self.doc().changed = false;
                        self.go_on(*after, ui);
                    }
                    Some(_) => self.save(*after, ui),
                }
            }
            Dialog::Open(field) => match ui.ask_name("Open a file", field, "Open") {
                None => self.dialog = Some(dialog),
                Some(None) => {}
                Some(Some(typed)) => self.open(&files::full_path(&typed)),
            },
            Dialog::SaveAs(field, after) => match ui.ask_name("Save as", field, "Save") {
                None => self.dialog = Some(dialog),
                Some(None) => {}
                Some(Some(typed)) => {
                    let path = files::full_path(&typed);
                    let other = self.doc().path.as_ref() != Some(&path);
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

    // --- Finding ---

    fn start_find(&mut self, replace: bool) {
        // What is selected is probably what the user wants to find.
        let doc = &self.docs[self.now];
        let selected = doc.text.selection().filter(|(a, b)| a.line == b.line);
        let selected = selected.map(|range| doc.text.between(range));
        let old = self.find.take();
        let (what, with) = old.map_or((String::new(), None), |f| (f.what.text, f.with));
        self.find = Some(Find {
            what: Field::new(&selected.unwrap_or(what)),
            with: if replace { Some(with.unwrap_or_default()) } else { None },
            in_with: false,
            active: true,
        });
    }

    /// The bar for finding, and what is typed or pressed there.
    fn find_bar(&mut self, area: &mut Rect, ui: &mut Ui) {
        const H: i32 = 30;
        let Some(mut find) = self.find.take() else { return };
        let t = ui.theme;
        let doc = &mut self.docs[self.now];
        let rows = 1 + find.with.is_some() as i32;
        let bar = area.cut_bottom(rows * (H + 6) + 8);
        ui.canvas.fill(bar, t.sidebar);
        ui.canvas.fill(Rect::new(bar.x, bar.y, bar.w, 1), t.border);
        let field_w = (bar.w - 300).clamp(120, 360);
        let row = |i: i32| bar.y + 7 + i * (H + 6);
        let button = |i: i32, y: i32, w: i32| Rect::new(bar.x + 16 + field_w + i, y, w, H);

        let what_r = Rect::new(bar.x + 10, row(0), field_w, H);
        let with_r = Rect::new(bar.x + 10, row(1), field_w, H);
        for (r, in_with) in [(what_r, false), (with_r, true)] {
            if ui.pressed(r).is_some() && (!in_with || find.with.is_some()) {
                (find.active, find.in_with) = (true, in_with);
            }
        }
        let key = ui.key().filter(|_| find.active);
        let mut step = None;
        let (mut replace, mut all, mut close) = (false, false, false);
        match key.map(|k| (k.code, k)) {
            Some((key::ESC, _)) => close = true,
            Some((key::TAB, _)) => find.in_with = !find.in_with && find.with.is_some(),
            Some((key::ENTER, _)) if find.in_with => replace = true,
            Some((key::ENTER, k)) => step = Some(k.shift()),
            _ => {}
        }
        let before = find.what.text.clone();
        let held = (!find.active || key.is_some_and(|k| matches!(k.code, key::ENTER | key::TAB | key::ESC)))
            .then(|| ui.hold_event());
        match (&mut find.with, find.in_with && find.active) {
            (Some(with), true) => {
                ui.field(with_r, with);
                ui.draw_field(what_r, &find.what, false);
            }
            (with, _) => {
                match find.active {
                    true => drop(ui.field(what_r, &mut find.what)),
                    false => ui.draw_field(what_r, &find.what, false),
                }
                if let Some(with) = with {
                    ui.draw_field(with_r, with, false);
                }
            }
        }
        if let Some(held) = held {
            ui.event = held;
        }
        if find.what.text.is_empty() {
            ui.muted(what_r.x + 12, what_r.y + (H - Font::Ui.height()) / 2, "Find");
        }
        if ui.button(button(0, row(0), 32), "<", true) {
            step = Some(true);
        }
        if ui.button(button(36, row(0), 32), ">", true) {
            step = Some(false);
        }
        close |= ui.button(button(72, row(0), 60), "Close", true);
        if let Some(with) = &find.with {
            if with.text.is_empty() {
                ui.muted(with_r.x + 12, with_r.y + (H - Font::Ui.height()) / 2, "Replace with");
            }
            replace |= ui.button(button(0, row(1), 76), "Replace", true);
            all |= ui.button(button(80, row(1), 52), "All", true);
        }

        let what = &find.what.text;
        if *what != before {
            doc.search(what, false, true);
        }
        if let Some(back) = step {
            doc.search(what, back, false);
        }
        if let (true, Some(with)) = (replace, &find.with) {
            if doc.has_found(what) {
                doc.insert(&with.text);
                doc.mark_changed();
            }
            doc.search(what, false, false);
        }
        if let (true, Some(with)) = (all, &find.with) {
            let count = doc.text.replace_all(what, &with.text);
            if count > 0 {
                doc.mark_changed();
            }
            doc.status = Ok(format!("{count} replaced"));
        }
        if *what != before || step.is_some() || replace || all {
            doc.reveal(self.visible);
        }
        let at = doc.text.selection().map_or(doc.text.cursor, |s| s.0);
        // Only when drawing: large files have a lot to count.
        if ui.event == Event::None && !what.is_empty() {
            let found = match doc.text.count(what, at) {
                (0, _) => "Not found".into(),
                (count, 0) => format!("{count} found"),
                (count, number) => format!("{number} of {count}"),
            };
            let r = Rect::new(button(140, 0, 0).x, row(0), bar.right() - button(146, 0, 0).x, H);
            ui.canvas.label(r, &found, Font::Ui, t.muted);
        }
        if !close {
            self.find = Some(find);
        }
        if key.is_some() || close {
            ui.event = Event::None;
        }
    }

    /// Keys that work wherever the keyboard is. `false` if it is none of them.
    fn shortcut(&mut self, k: Key, ui: &mut Ui) -> bool {
        const F3: i32 = 61;
        match (k.code, k.shortcut()) {
            (_, Some(b's')) if k.shift() => self.ask_path(After::Stay),
            (_, Some(b's')) => self.save(After::Stay, ui),
            (_, Some(b't' | b'n')) => self.add(Doc::new()),
            (_, Some(b'w')) => self.close_tab(self.now, ui),
            (_, Some(b'o')) => self.dialog = Some(Dialog::Open(Field::new("/Documents/"))),
            (_, Some(b'f')) => self.start_find(false),
            (_, Some(b'h' | b'r')) => self.start_find(true),
            (F3, _) => {
                if let Some(find) = &self.find {
                    let doc = &mut self.docs[self.now];
                    doc.search(&find.what.text, k.shift(), false);
                    doc.reveal(self.visible);
                }
            }
            _ => return false,
        }
        true
    }

    fn key(&mut self, k: Key) {
        let visible = self.visible;
        let page = visible.max(2) - 1;
        if k.code == key::ESC {
            self.find = None;
            return;
        }
        let doc = self.doc();
        let step = match (k.code, k.ctrl()) {
            (key::LEFT, false) => Some(Move::Left),
            (key::RIGHT, false) => Some(Move::Right),
            (key::LEFT, true) => Some(Move::WordLeft),
            (key::RIGHT, true) => Some(Move::WordRight),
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
            doc.text.go(step, k.shift());
            return doc.reveal(visible);
        }
        let changed = match (k.code, k.shortcut()) {
            (key::ENTER, _) => doc.insert("\n"),
            (key::TAB, _) => doc.insert("    "),
            (key::BACKSPACE, _) => doc.edit(Text::backspace),
            (key::DELETE, _) => doc.edit(Text::delete),
            (_, Some(b'a')) => return doc.text.select_all(),
            (_, Some(b'c')) => {
                doc.copy();
                return;
            }
            (_, Some(b'x')) => doc.copy() && doc.edit(Text::delete),
            (_, Some(b'v')) => windows::paste().is_some_and(|text| doc.insert(&text)),
            (_, Some(b'z')) if k.shift() => doc.text.redo(),
            (_, Some(b'z')) => doc.text.undo(),
            (_, Some(b'y')) => doc.text.redo(),
            _ => match k.typed() {
                Some(c) => doc.insert(c.encode_utf8(&mut [0; 4])),
                None => return,
            },
        };
        if changed {
            doc.mark_changed();
        }
        doc.reveal(visible);
    }

    fn page(&mut self, area: Rect, ui: &mut Ui) {
        let t = ui.theme;
        let what = self.find.as_ref().map(|f| f.what.text.clone()).unwrap_or_default();
        let doc = &mut self.docs[self.now];
        let count = doc.text.lines().len();
        let numbers = count.to_string().len().max(3) as i32;
        let gutter = numbers * MONO_W + 20;
        let page = Rect::new(gutter, area.y, area.w - gutter, area.h);
        self.visible = (page.h / MONO_H).max(1) as usize;
        let visible = self.visible;
        ui::scroll(ui, &mut doc.first, visible, count);
        let columns = ((page.w - 8) / MONO_W).max(1) as usize;
        let at = |doc: &Doc, x: i32, y: i32| {
            let line = (y - page.y).div_euclid(MONO_H) + doc.first as i32;
            let column = ((x - page.x + MONO_W / 2) / MONO_W).max(0) as usize + doc.left;
            doc.text.at_column((line.max(0) as usize).min(count - 1), column)
        };
        match ui.event {
            Event::Down { x, y, clicks } if area.contains(x, y) => {
                let to = at(doc, x, y);
                match clicks {
                    1 => doc.text.place(to, false),
                    2 => doc.text.select(doc.text.word_at(to)),
                    _ => {
                        let end = Pos { line: to.line, at: doc.text.lines()[to.line].len() };
                        doc.text.select((Pos { line: to.line, at: 0 }, end));
                    }
                }
                if let Some(find) = &mut self.find {
                    find.active = false;
                }
                doc.reveal(visible);
            }
            // Dragging started in the text if something there is being selected.
            Event::Drag { x, y } if y >= area.y => {
                let to = at(doc, x, y);
                doc.text.place(to, true);
                doc.reveal(visible);
            }
            _ => {}
        }
        if ui.event != Event::None {
            let column = doc.column(doc.text.cursor);
            doc.left = doc.left.clamp((column + 1).saturating_sub(columns), column);
        }

        let known = doc.text.take_changed();
        doc.states.truncate(known.saturating_add(1));
        let language = highlight::language(doc.name());
        let lines = doc.text.lines();
        if let Some(language) = language {
            if doc.states.is_empty() {
                doc.states.push(State::Normal);
            }
            while doc.states.len() < (doc.first + visible).min(lines.len()) {
                let mut state = doc.states.last().copied().unwrap_or_default();
                language.line(&lines[doc.states.len() - 1], &mut state);
                doc.states.push(state);
            }
        }

        let selection = doc.text.selection();
        ui.canvas.fill(Rect::new(0, area.y, gutter - 8, area.h), t.sidebar);
        let clip = ui.canvas.clip();
        for (row, i) in (doc.first..lines.len()).take(visible).enumerate() {
            let y = page.y + row as i32 * MONO_H;
            let line = &lines[i];
            let number = (i + 1).to_string();
            let x = gutter - 14 - number.len() as i32 * MONO_W;
            ui.canvas.text(x, y, &number, Font::Mono, t.muted);
            ui.canvas.set_clip(page.intersect(clip));
            let x_of = |column: usize| page.x + (column as i32 - doc.left as i32) * MONO_W;
            let column = |at: usize| text_width(&line[..at]);
            for (from, to) in hits(line, &what) {
                let r = Rect::new(x_of(column(from)), y, (column(to) - column(from)) as i32 * MONO_W, MONO_H);
                ui.canvas.outline(r, 3, t.amber);
            }
            if let Some((from, to)) = selection.filter(|(a, b)| a.line <= i && i <= b.line) {
                let start = if from.line == i { column(from.at) } else { 0 };
                // One more column shows that the line break is selected.
                let end = if to.line == i { column(to.at) } else { text_width(line) + 1 };
                let r = Rect::new(x_of(start), y, (end - start) as i32 * MONO_W, MONO_H);
                ui.canvas.fill(r, t.accent_soft);
            }
            // Only what can be seen.
            let begin = doc.text.at_column(i, doc.left).at;
            let stop = doc.text.at_column(i, doc.left + columns + 1).at;
            let parts = match language {
                Some(l) => l.line(line, &mut doc.states.get(i).copied().unwrap_or_default()),
                None => Vec::from([(line.len(), Color::Plain)]),
            };
            let mut from = 0;
            for (end, kind) in parts {
                let (a, b) = (from.max(begin), end.min(stop));
                from = end;
                if a < b {
                    let shown = line[a..b].replace(['\t', '\r'], " ");
                    ui.canvas.text(x_of(column(a)), y, &shown, Font::Mono, color(kind, t));
                }
            }
            if doc.text.cursor.line == i {
                let x = x_of(column(doc.text.cursor.at));
                ui.canvas.fill(Rect::new(x, y, 2, MONO_H), t.accent);
            }
            ui.canvas.set_clip(clip);
        }
        ui.scrollbar(area, doc.first, visible, count);
    }
}

impl App for Editor {
    fn frame(&mut self, ui: &mut Ui) {
        let t = ui.theme;
        let held = self.dialog.is_some().then(|| ui.hold_event());
        if ui.key().is_some_and(|k| self.shortcut(k, ui)) {
            ui.event = Event::None;
        }
        let mut area = ui.area;
        let buttons = [
            ("Save", true),
            ("Save as", true),
            ("Undo", true),
            ("Redo", true),
            ("Open", true),
            ("Find", true),
            ("Replace", true),
        ];
        match ui.toolbar(&mut area, &buttons) {
            Some(0) => self.save(After::Stay, ui),
            Some(1) => self.ask_path(After::Stay),
            Some(2) => {
                let doc = self.doc();
                doc.changed |= doc.text.undo();
            }
            Some(3) => {
                let doc = self.doc();
                doc.changed |= doc.text.redo();
            }
            Some(4) => self.dialog = Some(Dialog::Open(Field::new("/Documents/"))),
            Some(i) => self.start_find(i == 6),
            None => {}
        }
        let titles: Vec<String> = self.docs.iter().map(Doc::title).collect();
        if let Some(action) = ui.tabs(&mut area, &titles, self.now) {
            self.act(action, ui);
        }
        let bar = area.cut_bottom(28);
        self.find_bar(&mut area, ui);
        if let Some(k) = ui.key() {
            self.key(k);
        }
        ui.cursor(area, windows::Cursor::Text);
        ui.takes_text();
        self.page(area, ui);

        let doc = &self.docs[self.now];
        ui.canvas.fill(bar, t.sidebar);
        let cursor = doc.text.cursor;
        let place = format!("Line {}, column {}", cursor.line + 1, doc.column(cursor) + 1);
        let width = Font::Ui.width(&place);
        ui.canvas.label(Rect::new(bar.w - width - 14, bar.y, width, bar.h), &place, Font::Ui, t.muted);
        let room = Rect::new(14, bar.y, bar.w - width - 42, bar.h);
        match &doc.status {
            Err(e) => ui.canvas.label(room, e, Font::Ui, t.amber),
            Ok(text) if doc.changed && text.is_empty() => {
                ui.canvas.label(room, "Not saved yet", Font::Ui, t.muted)
            }
            Ok(text) => ui.canvas.label(room, text, Font::Ui, t.muted),
        }
        ui.set_title(&format!("{} - Editor", doc.title()));

        if let Some(held) = held {
            ui.event = held;
        }
        if held.is_some() || ui.event == Event::None {
            self.answer_dialog(ui);
        }
    }

    /// Line and column of the cursor, path, and text, each on a new line. Only of the tab
    /// that is shown.
    fn state(&self) -> Option<Vec<u8>> {
        let doc = &self.docs[self.now];
        let cursor = doc.text.cursor;
        let path = doc.path.as_ref().unwrap_or(&doc.suggested);
        let head = format!("{}\n{}\n{}\n", cursor.line, doc.column(cursor), path.replace('\n', " "));
        Some([head.as_bytes(), doc.text.content().as_bytes()].concat())
    }

    fn close(&mut self, _: &mut Ui) -> bool {
        let Some(changed) = self.docs.iter().position(|d| d.changed) else { return true };
        // The one that the user sees comes first.
        if !self.docs[self.now].changed {
            self.now = changed;
        }
        self.dialog = Some(Dialog::Unsaved(After::Quit));
        false
    }
}
