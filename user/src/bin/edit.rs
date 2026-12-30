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
use vayra_user::gfx::{mix, Font, Rect, MONO_H, MONO_W};
use vayra_user::trees;
use vayra_user::ui::{self, key, App, Event, Field, Key, MenuItem, TabAction, Tool, Ui};
use vayra_user::*;

entry!(main);

/// Larger files are refused: every line is held in memory.
const MAX_SIZE: u64 = 8 * 1024 * 1024;
const MAX_TABS: usize = 12;
/// Minimum width where the toolbar holds all primary icons plus the explicit More button.
const MORE_MIN_W: i32 = 348;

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
    more_open: bool,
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
        docs: Vec::new(),
        now: 0,
        visible: 1,
        dialog: None,
        find: None,
        more_open: false,
    };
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

    fn is_empty_doc(&self) -> bool {
        let lines = self.text.lines();
        lines.len() == 1 && lines[0].is_empty()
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

fn file_kind(name: &str) -> &'static str {
    let ext = match name.rsplit('.').next().filter(|e| e.len() < name.len()) {
        Some(e) => e,
        None => return "Plain text",
    };
    if ext.eq_ignore_ascii_case("rs") {
        "Rust"
    } else if ext.eq_ignore_ascii_case("py") {
        "Python"
    } else if ext.eq_ignore_ascii_case("c") || ext.eq_ignore_ascii_case("h") {
        "C"
    } else if ext.eq_ignore_ascii_case("cpp")
        || ext.eq_ignore_ascii_case("cc")
        || ext.eq_ignore_ascii_case("hpp")
    {
        "C++"
    } else if ext.eq_ignore_ascii_case("java") {
        "Java"
    } else if ext.eq_ignore_ascii_case("cs") {
        "C#"
    } else if ext.eq_ignore_ascii_case("go") {
        "Go"
    } else if ext.eq_ignore_ascii_case("swift") {
        "Swift"
    } else if ext.eq_ignore_ascii_case("kt") {
        "Kotlin"
    } else if ext == "S" {
        "Assembly"
    } else if ext.eq_ignore_ascii_case("js") || ext.eq_ignore_ascii_case("mjs") || ext.eq_ignore_ascii_case("jsx") {
        "JavaScript"
    } else if ext.eq_ignore_ascii_case("ts") || ext.eq_ignore_ascii_case("tsx") {
        "TypeScript"
    } else if ext.eq_ignore_ascii_case("json") {
        "JSON"
    } else if ext.eq_ignore_ascii_case("sh")
        || ext.eq_ignore_ascii_case("bash")
        || ext.eq_ignore_ascii_case("zsh")
        || ext.eq_ignore_ascii_case("profile")
    {
        "Shell"
    } else if ext.eq_ignore_ascii_case("toml") {
        "TOML"
    } else if ext.eq_ignore_ascii_case("yaml") || ext.eq_ignore_ascii_case("yml") {
        "YAML"
    } else if ext.eq_ignore_ascii_case("ini") || ext.eq_ignore_ascii_case("cfg") || ext.eq_ignore_ascii_case("conf") {
        "Config"
    } else if ext.eq_ignore_ascii_case("html") || ext.eq_ignore_ascii_case("htm") {
        "HTML"
    } else if ext.eq_ignore_ascii_case("xml") || ext.eq_ignore_ascii_case("svg") {
        "XML"
    } else if ext.eq_ignore_ascii_case("css") {
        "CSS"
    } else if ext.eq_ignore_ascii_case("sql") {
        "SQL"
    } else if ext.eq_ignore_ascii_case("md") {
        "Markdown"
    } else {
        "Plain text"
    }
}

fn color(kind: Color, t: &Theme) -> u32 {
    // Bright colors cannot be read on a bright ground.
    let is_light = t.is_light();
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

/// Draws a small unsaved dot on each changed tab in the shared tab bar layout.
fn draw_tab_dots(ui: &mut Ui, row: Rect, docs: &[Doc], now: usize) {
    const NEW: i32 = 32;
    let count = docs.len().max(1) as i32;
    let w = ((row.w - NEW - 8) / count).min(196).max(28);
    let t = ui.theme;
    for (i, doc) in docs.iter().enumerate() {
        if !doc.changed {
            continue;
        }
        let r = Rect::new(row.x + 4 + i as i32 * w, row.y + 4, (w - 4).max(20), row.h - 8);
        let is_now = i == now;
        let over = ui.is_over(r);
        let can_close = docs.len() > 1 && (r.w > 64 || is_now);
        let show_cross = can_close && (is_now || over);
        let text_w = Font::Ui.width(doc.name());
        let cy = r.y + r.h / 2;
        if !show_cross && (can_close || text_w + 18 <= r.w - 18) {
            ui.canvas.circle(r.right() - 13, cy, 3, t.accent);
        } else if show_cross && 10 + text_w + 14 <= r.w - 22 {
            ui.canvas.circle(r.right() - 28, cy, 3, t.accent);
        } else {
            ui.canvas.circle(r.x + 5, cy, 2, t.accent);
        }
    }
}

impl Editor {
    fn doc(&mut self) -> &mut Doc {
        &mut self.docs[self.now]
    }

    fn undo(&mut self) {
        let visible = self.visible;
        let doc = self.doc();
        if doc.text.undo() {
            doc.changed = true;
            doc.reveal(visible);
        }
    }

    fn redo(&mut self) {
        let visible = self.visible;
        let doc = self.doc();
        if doc.text.redo() {
            doc.changed = true;
            doc.reveal(visible);
        }
    }

    fn cut(&mut self) {
        let visible = self.visible;
        let doc = self.doc();
        if doc.copy() && doc.edit(Text::delete) {
            doc.mark_changed();
            doc.reveal(visible);
        }
    }

    fn paste(&mut self) {
        let visible = self.visible;
        if let Some(text) = windows::paste() {
            let doc = self.doc();
            if doc.insert(&text) {
                doc.mark_changed();
                doc.reveal(visible);
            }
        }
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

    fn run_more_menu(&mut self, ui: &mut Ui) {
        let has_selection = self.docs[self.now].text.selection().is_some();
        let items = [
            MenuItem { label: "Save as  Ctrl+Shift+S", icon: Some("save"), enabled: true, checked: false, line: false },
            MenuItem { label: "New tab  Ctrl+T", icon: Some("plus"), enabled: true, checked: false, line: false },
            MenuItem { label: "Close tab  Ctrl+W", icon: Some("close"), enabled: true, checked: false, line: false },
            MenuItem { label: "Cut  Ctrl+X", icon: Some("cut"), enabled: has_selection, checked: false, line: true },
            MenuItem { label: "Copy  Ctrl+C", icon: Some("copy"), enabled: has_selection, checked: false, line: false },
            MenuItem { label: "Paste  Ctrl+V", icon: Some("paste"), enabled: true, checked: false, line: false },
            MenuItem { label: "Select all  Ctrl+A", icon: None, enabled: true, checked: false, line: false },
        ];
        if let Some(pick) = ui.menu((ui.area.right() - 8, ui.area.y + 44), &items) {
            self.more_open = false;
            match pick {
                Some(0) => self.ask_path(After::Stay),
                Some(1) => self.add(Doc::new()),
                Some(2) => self.close_tab(self.now, ui),
                Some(3) => self.cut(),
                Some(4) => {
                    self.doc().copy();
                }
                Some(5) => self.paste(),
                Some(6) => self.doc().text.select_all(),
                _ => {}
            }
        }
    }

    fn toolbar(&mut self, area: &mut Rect, ui: &mut Ui) {
        let doc = &self.docs[self.now];
        let can_undo = doc.text.can_undo();
        let can_redo = doc.text.can_redo();
        let has_selection = doc.text.selection().is_some();
        let find_only = self.find.as_ref().is_some_and(|f| f.with.is_none());
        let find_replace = self.find.as_ref().is_some_and(|f| f.with.is_some());
        if area.w >= MORE_MIN_W {
            let items = [
                Tool::Icon { icon: "new-file", name: "New  Ctrl+N", enabled: true, on: false },
                Tool::Icon { icon: "open", name: "Open  Ctrl+O", enabled: true, on: false },
                Tool::Icon { icon: "save", name: "Save  Ctrl+S", enabled: true, on: false },
                Tool::Line,
                Tool::Icon { icon: "undo", name: "Undo  Ctrl+Z", enabled: can_undo, on: false },
                Tool::Icon { icon: "redo", name: "Redo  Ctrl+Y", enabled: can_redo, on: false },
                Tool::Line,
                Tool::Icon { icon: "search", name: "Find  Ctrl+F", enabled: true, on: find_only },
                Tool::Icon { icon: "rename", name: "Replace  Ctrl+H", enabled: true, on: find_replace },
                Tool::Space,
                Tool::Icon { icon: "more", name: "More", enabled: true, on: self.more_open },
            ];
            match ui.tools(area, &items) {
                Some(0) => self.add(Doc::new()),
                Some(1) => self.dialog = Some(Dialog::Open(Field::new("/Documents/"))),
                Some(2) => self.save(After::Stay, ui),
                Some(4) => self.undo(),
                Some(5) => self.redo(),
                Some(7) => self.start_find(false),
                Some(8) => self.start_find(true),
                Some(10) => self.more_open = !self.more_open,
                _ => {}
            }
            return;
        }
        // Narrow windows use the toolbar's own overflow menu to avoid a nested More button.
        self.more_open = false;
        let items = [
            Tool::Icon { icon: "new-file", name: "New  Ctrl+N", enabled: true, on: false },
            Tool::Icon { icon: "open", name: "Open  Ctrl+O", enabled: true, on: false },
            Tool::Icon { icon: "save", name: "Save  Ctrl+S", enabled: true, on: false },
            Tool::Line,
            Tool::Icon { icon: "undo", name: "Undo  Ctrl+Z", enabled: can_undo, on: false },
            Tool::Icon { icon: "redo", name: "Redo  Ctrl+Y", enabled: can_redo, on: false },
            Tool::Line,
            Tool::Icon { icon: "search", name: "Find  Ctrl+F", enabled: true, on: find_only },
            Tool::Icon { icon: "rename", name: "Replace  Ctrl+H", enabled: true, on: find_replace },
            Tool::Line,
            Tool::Icon { icon: "save", name: "Save as  Ctrl+Shift+S", enabled: true, on: false },
            Tool::Icon { icon: "plus", name: "New tab  Ctrl+T", enabled: true, on: false },
            Tool::Icon { icon: "close", name: "Close tab  Ctrl+W", enabled: true, on: false },
            Tool::Line,
            Tool::Icon { icon: "cut", name: "Cut  Ctrl+X", enabled: has_selection, on: false },
            Tool::Icon { icon: "copy", name: "Copy  Ctrl+C", enabled: has_selection, on: false },
            Tool::Icon { icon: "paste", name: "Paste  Ctrl+V", enabled: true, on: false },
            Tool::Text { label: "Select all  Ctrl+A", enabled: true },
        ];
        match ui.tools(area, &items) {
            Some(0) => self.add(Doc::new()),
            Some(1) => self.dialog = Some(Dialog::Open(Field::new("/Documents/"))),
            Some(2) => self.save(After::Stay, ui),
            Some(4) => self.undo(),
            Some(5) => self.redo(),
            Some(7) => self.start_find(false),
            Some(8) => self.start_find(true),
            Some(10) => self.ask_path(After::Stay),
            Some(11) => self.add(Doc::new()),
            Some(12) => self.close_tab(self.now, ui),
            Some(14) => self.cut(),
            Some(15) => {
                self.doc().copy();
            }
            Some(16) => self.paste(),
            Some(17) => self.doc().text.select_all(),
            _ => {}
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

    /// The slim bar for finding and replacing, with icons and match count.
    fn find_bar(&mut self, area: &mut Rect, ui: &mut Ui) {
        const H: i32 = 28;
        const ROW_STEP: i32 = 34;
        const PAD: i32 = 12;
        const BTN: i32 = 26;
        let Some(mut find) = self.find.take() else { return };
        let t = ui.theme;
        let doc = &mut self.docs[self.now];
        let has_replace = find.with.is_some();
        let rows = 1 + has_replace as i32;
        let bar = area.cut_bottom(rows * ROW_STEP + 6);
        ui.canvas.fill(bar, t.sidebar);
        ui.canvas.fill(Rect::new(bar.x, bar.y, bar.w, 1), t.line);

        let show_count = bar.w >= 360;
        let count_room = if show_count { 76 } else { 0 };
        let rep_w = 68;
        let all_w = 40;
        let find_right = BTN + 2 + BTN + count_room + 4 + BTN;
        let rep_right = if has_replace { rep_w + 4 + all_w } else { 0 };
        let right_w = find_right.max(rep_right);
        let field_x = bar.x + PAD + 22;
        let field_w = (bar.right() - PAD - right_w - 8 - field_x).clamp(72, 340);
        let row_y = |i: i32| bar.y + 6 + i * ROW_STEP;
        let what_r = Rect::new(field_x, row_y(0), field_w, H);
        let with_r = Rect::new(field_x, row_y(1), field_w, H);
        ui.canvas.symbol(Rect::new(bar.x + PAD, row_y(0) + (H - 16) / 2, 16, 16), "search", t.muted, t.muted);
        if has_replace {
            ui.canvas.symbol(Rect::new(bar.x + PAD, row_y(1) + (H - 16) / 2, 16, 16), "rename", t.muted, t.muted);
        }

        for (r, in_with) in [(what_r, false), (with_r, true)] {
            if ui.pressed(r).is_some() && (!in_with || has_replace) {
                (find.active, find.in_with) = (true, in_with);
            }
        }
        let key = ui.key().filter(|_| find.active);
        let mut step = None;
        let (mut replace, mut all, mut close) = (false, false, false);
        match key.map(|k| (k.code, k)) {
            Some((key::ESC, _)) => close = true,
            Some((key::TAB, _)) => find.in_with = !find.in_with && has_replace,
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
            ui.canvas.label(
                Rect::new(what_r.x + 8, what_r.y, (what_r.w - 16).max(0), what_r.h),
                "Find",
                Font::Ui,
                t.muted,
            );
        }
        let has_what = !find.what.text.is_empty();
        let bx = what_r.right() + 8;
        let prev_r = Rect::new(bx, row_y(0) + (H - BTN) / 2, BTN, BTN);
        let next_r = Rect::new(bx + BTN + 2, row_y(0) + (H - BTN) / 2, BTN, BTN);
        let close_r = Rect::new(bar.right() - PAD - BTN, row_y(0) + (H - BTN) / 2, BTN, BTN);
        if ui.icon_button(prev_r, "chevron-up", "Previous  Shift+Enter", has_what, false) {
            step = Some(true);
        }
        if ui.icon_button(next_r, "chevron-down", "Next  Enter", has_what, false) {
            step = Some(false);
        }
        close |= ui.icon_button(close_r, "close", "Close  Esc", true, false);
        if let Some(with) = &find.with {
            if with.text.is_empty() {
                ui.canvas.label(
                    Rect::new(with_r.x + 8, with_r.y, (with_r.w - 16).max(0), with_r.h),
                    "Replace with",
                    Font::Ui,
                    t.muted,
                );
            }
            replace |= ui.button(Rect::new(bx, row_y(1), rep_w, H), "Replace", has_what);
            all |= ui.button(Rect::new(bx + rep_w + 4, row_y(1), all_w, H), "All", has_what);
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
        if show_count && ui.event == Event::None && !what.is_empty() {
            let (found, fg) = match doc.text.count(what, at) {
                (0, _) => ("No matches".into(), t.amber),
                (count, 0) => (format!("{count} found"), t.muted),
                (count, number) => (format!("{number} of {count}"), t.muted),
            };
            let cx = next_r.right() + 6;
            let r = Rect::new(cx, row_y(0), (close_r.x - cx - 4).max(0), H);
            ui.canvas.label(r, &found, Font::Small, fg);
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
        let pad_x = if area.w < 400 { 12 } else { 16 };
        let pad_top = 12;
        let gutter_w = numbers * MONO_W + 24;
        let text_x = area.x + gutter_w + pad_x;
        let page = Rect::new(
            text_x,
            area.y + pad_top,
            (area.right() - text_x - pad_x).max(MONO_W),
            (area.h - pad_top).max(MONO_H),
        );
        self.visible = (page.h / MONO_H).max(1) as usize;
        let visible = self.visible;
        ui::scroll(ui, &mut doc.first, visible, count);
        let columns = (page.w / MONO_W).max(1) as usize;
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

        let is_empty = doc.is_empty_doc();
        let selection = doc.text.selection();
        let line_bg = mix(t.card, t.window, 110);
        let match_bg = mix(t.amber, t.window, 56);
        let quiet_num = mix(t.muted, t.sidebar, 190);
        ui.canvas.fill(Rect::new(area.x, area.y, gutter_w, area.h), t.sidebar);
        ui.canvas.fill(Rect::new(area.x + gutter_w, area.y, 1, area.h), t.line);
        let clip = ui.canvas.clip();
        let content_clip = Rect::new(
            area.x + gutter_w + 1,
            area.y,
            (area.w - gutter_w - 1).max(0),
            area.h,
        );
        for (row, i) in (doc.first..lines.len()).take(visible).enumerate() {
            let y = page.y + row as i32 * MONO_H;
            let line = &lines[i];
            let is_current = doc.text.cursor.line == i;
            if is_current && !is_empty && selection.is_none() {
                ui.canvas.fill(content_clip.intersect(Rect::new(content_clip.x, y, content_clip.w, MONO_H)), line_bg);
            }
            let number = (i + 1).to_string();
            let x = area.x + gutter_w - 12 - number.len() as i32 * MONO_W;
            let num_color = if is_current && !is_empty { t.text } else { quiet_num };
            ui.canvas.text(x, y, &number, Font::Mono, num_color);
            ui.canvas.set_clip(page.intersect(clip));
            let x_of = |column: usize| page.x + (column as i32 - doc.left as i32) * MONO_W;
            let column = |at: usize| text_width(&line[..at]);
            for (from, to) in hits(line, &what) {
                let r = Rect::new(x_of(column(from)), y, (column(to) - column(from)) as i32 * MONO_W, MONO_H);
                ui.canvas.round(r, 3, match_bg);
                ui.canvas.outline(r, 3, t.amber);
            }
            if let Some((from, to)) = selection.filter(|(a, b)| a.line <= i && i <= b.line) {
                let start = if from.line == i { column(from.at) } else { 0 };
                // One more column shows that the line break is selected.
                let end = if to.line == i { column(to.at) } else { text_width(line) + 1 };
                let r = Rect::new(x_of(start), y, (end - start) as i32 * MONO_W, MONO_H);
                ui.canvas.fill(r, t.selection);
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
            if is_current {
                let x = x_of(column(doc.text.cursor.at));
                ui.canvas.fill(Rect::new(x, y, 2, MONO_H), t.accent);
            }
            ui.canvas.set_clip(clip);
        }
        ui.scrollbar(area, doc.first, visible, count);
    }

    fn status_bar(&self, bar: Rect, ui: &mut Ui) {
        let t = ui.theme;
        let doc = &self.docs[self.now];
        ui.canvas.fill(bar, t.sidebar);
        ui.canvas.fill(Rect::new(bar.x, bar.y, bar.w, 1), t.line);
        let pad = 16;
        let cursor = doc.text.cursor;
        let place = format!("Line {}, Col {}", cursor.line + 1, doc.column(cursor) + 1);
        let kind = file_kind(doc.name());
        let right_text = if bar.w >= 320 {
            format!("{place}    {kind}")
        } else {
            place
        };
        let right_w = Font::Small.width(&right_text).min((bar.w - 2 * pad).max(0));
        ui.canvas.label(
            Rect::new(bar.right() - pad - right_w, bar.y, right_w, bar.h),
            &right_text,
            Font::Small,
            t.muted,
        );
        let left_w = (bar.w - 2 * pad - right_w - 16).max(0);
        let left_r = Rect::new(bar.x + pad, bar.y, left_w, bar.h);
        match &doc.status {
            Err(e) => ui.canvas.label(left_r, e, Font::Small, t.amber),
            Ok(text) if !text.is_empty() => ui.canvas.label(left_r, text, Font::Small, t.muted),
            Ok(_) if doc.changed => ui.canvas.label(left_r, "Unsaved changes", Font::Small, t.muted),
            Ok(_) if doc.path.is_some() => ui.canvas.label(left_r, "Saved", Font::Small, t.muted),
            Ok(_) => ui.canvas.label(left_r, "New file", Font::Small, t.muted),
        }
    }
}

impl App for Editor {
    fn frame(&mut self, ui: &mut Ui) {
        let held = self.dialog.is_some().then(|| ui.hold_event());
        if self.more_open && self.dialog.is_none() && ui.area.w >= MORE_MIN_W {
            self.run_more_menu(ui);
        }
        if ui.key().is_some_and(|k| self.shortcut(k, ui)) {
            ui.event = Event::None;
        }
        let mut area = ui.area;
        self.toolbar(&mut area, ui);
        let tabs_row = Rect::new(area.x, area.y, area.w, 32);
        let titles: Vec<String> = self.docs.iter().map(|d| String::from(d.name())).collect();
        let tab_action = ui.tabs(&mut area, &titles, self.now);
        draw_tab_dots(ui, tabs_row, &self.docs, self.now);
        if let Some(action) = tab_action {
            self.act(action, ui);
        }
        let bar = area.cut_bottom(26);
        self.find_bar(&mut area, ui);
        if let Some(k) = ui.key() {
            self.key(k);
        }
        ui.cursor(area, windows::Cursor::Text);
        ui.takes_text();
        self.page(area, ui);
        self.status_bar(bar, ui);
        ui.set_title(&format!("{} - Editor", self.docs[self.now].title()));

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
