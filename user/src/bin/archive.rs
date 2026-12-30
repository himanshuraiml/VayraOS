//! Archive: shows what is in a zip, 7z, rar or tar file, and unpacks it.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::Ordering;

use vayra_user::archives::{self, stem, Entry, Progress};
use vayra_user::files::{file_name, full_path};
use vayra_user::gfx::theme::Theme;
use vayra_user::gfx::{mix, Canvas, Font, Rect};
use vayra_user::thread::{self, JoinHandle};
use vayra_user::ui::{self, key, App, Field, Tool, Ui};
use vayra_user::*;

entry!(main);

const HEADER_H: i32 = 28;
const ROW_H: i32 = 32;
const FOOT_H: i32 = 28;

#[derive(Clone)]
enum Job {
    List,
    /// Everything, or the selected file or folder.
    Unpack(Vec<String>),
}

enum Done {
    Listed(Vec<Entry>),
    /// Number of files, and where they are.
    Unpacked(usize, String),
}

#[derive(Clone, Copy)]
enum BarAct {
    ExtractAll,
    ExtractSelected,
    ShowInFiles,
    Cancel,
}

struct Archive {
    path: String,
    /// Where the new folder goes.
    folder: String,
    entries: Vec<Entry>,
    selected: Option<usize>,
    first: usize,
    visible: usize,
    progress: Arc<Progress>,
    work: Option<JoinHandle<Result<Done, String>>>,
    status: Result<String, String>,
    /// The folder that was made.
    made: Option<String>,
    password: String,
    /// What was done last: it is done again with a password.
    job: Job,
    /// Asking for the password.
    dialog: Option<Field>,
}

/// Arguments: the archive, and the folder to unpack in, or else its own.
fn main(_: u64) -> u32 {
    let args = env::args();
    let path = args.get(1).map_or(String::new(), |a| full_path(a));
    let own = String::from(&path[..path.rfind('/').unwrap_or(0)]);
    let mut app = Archive {
        folder: args.get(2).map_or(own, |a| full_path(a)),
        path,
        entries: Vec::new(),
        selected: None,
        first: 0,
        visible: 1,
        progress: Arc::default(),
        work: None,
        status: Ok(String::new()),
        made: None,
        password: String::new(),
        job: Job::List,
        dialog: None,
    };
    if !app.path.is_empty() {
        app.start(Job::List);
    }
    ui::run("archive", (600, 460), None, &mut app)
}

impl Archive {
    fn start(&mut self, job: Job) {
        let progress = Arc::new(Progress::default());
        self.progress = progress.clone();
        (self.status, self.made, self.job) = (Ok(String::new()), None, job.clone());
        let (path, password) = (self.path.clone(), self.password.clone());
        let folder = trees::free_folder(&self.folder, stem(file_name(&path)));
        let work = move || match job {
            Job::List => archives::list(&path, &password, &progress).map(Done::Listed),
            Job::Unpack(wanted) => archives::extract(&path, &password, &folder, &wanted, false, &progress)
                .map(|count| Done::Unpacked(count, folder)),
        };
        match thread::spawn(work) {
            Ok(thread) => self.work = Some(thread),
            Err(_) => self.status = Err("Not enough memory".into()),
        }
    }

    fn ask_password(&mut self, ui: &mut Ui) {
        let Some(field) = &mut self.dialog else { return };
        let title = if self.password.is_empty() { "Password required" } else { "Wrong password. Try again" };
        let Some(answer) = ui.ask_name(title, field, "Open") else { return };
        self.dialog = None;
        if let Some(password) = answer {
            self.password = password;
            self.start(self.job.clone());
        }
    }

    fn look_after_work(&mut self) {
        let Some(work) = self.work.take_if(|w| w.is_finished()) else { return };
        self.status = match work.join() {
            Ok(Done::Listed(entries)) => {
                let files = entries.iter().filter(|e| !e.is_folder);
                let (count, size) = files.fold((0usize, 0u64), |(n, s), e| (n.saturating_add(1), s.saturating_add(e.size)));
                self.entries = entries;
                Ok(format!("{}, {}", files_text(count), ui::size(size)))
            }
            Ok(Done::Unpacked(count, folder)) => {
                let text = format!("Extracted {} to {folder}", files_text(count));
                self.made = Some(folder);
                Ok(text)
            }
            Err(e) => {
                if archives::is_about_password(&e) {
                    self.dialog = Some(Field::secret());
                }
                Err(e)
            }
        };
        if self.dialog.is_some() {
            return;
        }
        if let (true, Ok(text)) | (_, Err(text)) = (self.made.is_some(), &self.status) {
            let _ = windows::notify(text);
        }
    }

    fn run_action(&mut self, act: BarAct) {
        match act {
            BarAct::ExtractAll => self.start(Job::Unpack(Vec::new())),
            BarAct::ExtractSelected => {
                let name = self.selected.and_then(|i| self.entries.get(i)).map(|e| e.name.clone());
                self.start(Job::Unpack(name.into_iter().collect()));
            }
            BarAct::ShowInFiles => {
                if let Some(folder) = &self.made {
                    let _ = windows::launch("files", &[folder]);
                }
            }
            BarAct::Cancel => self.progress.cancel.store(true, Ordering::Relaxed),
        }
    }

    fn list(&mut self, ui: &mut Ui, area: Rect) {
        let t = ui.theme;
        let mut body = area;
        let hdr = body.cut_top(HEADER_H);
        ui.canvas.fill(hdr, t.window);
        ui.canvas.fill(Rect::new(hdr.x, hdr.bottom() - 1, hdr.w, 1), t.line);

        let right_pad = 16;
        let size_col_w = 88.min(hdr.w / 4);
        let type_col_w = if hdr.w >= 380 { 96 } else { 0 };
        let size_hdr = Rect::new(hdr.right() - right_pad - size_col_w, hdr.y, size_col_w, hdr.h);
        let type_hdr = Rect::new(size_hdr.x - if type_col_w > 0 { type_col_w + 12 } else { 0 }, hdr.y, type_col_w, hdr.h);
        let name_end = if type_col_w > 0 { type_hdr.x - 12 } else { size_hdr.x - 12 };

        ui.canvas.label(Rect::new(hdr.x + 40, hdr.y, (name_end - hdr.x - 40).max(0), hdr.h), "Name", Font::Small, t.muted);
        if type_col_w > 0 {
            ui.canvas.label(type_hdr, "Type", Font::Small, t.muted);
        }
        let sw = Font::Small.width("Size");
        ui.canvas.label(Rect::new(size_hdr.right() - sw, hdr.y, sw, hdr.h), "Size", Font::Small, t.muted);

        self.visible = (body.h / ROW_H).max(1) as usize;
        ui::scroll(ui, &mut self.first, self.visible, self.entries.len());

        let clip = ui.canvas.set_clip(body.intersect(ui.canvas.clip()));
        for (row, (i, entry)) in self.entries.iter().enumerate().skip(self.first).take(self.visible).enumerate() {
            let r = Rect::new(body.x, body.y + row as i32 * ROW_H, body.w, ROW_H);
            if ui.pressed(r).is_some() {
                self.selected = if self.selected == Some(i) { None } else { Some(i) };
            }
            ui.row(r, self.selected == Some(i));

            draw_entry_icon(&mut ui.canvas, Rect::new(r.x + 14, r.y + (ROW_H - 16) / 2, 16, 16), &entry.name, entry.is_folder, t);

            let name_x = r.x + 40;
            ui.canvas.label(Rect::new(name_x, r.y, (name_end - name_x).max(0), r.h), &entry.name, Font::Ui, t.text);

            if type_col_w > 0 {
                let kind = entry_type_label(&entry.name, entry.is_folder);
                ui.canvas.label(Rect::new(type_hdr.x, r.y, type_col_w, r.h), &kind, Font::Small, t.muted);
            }

            if !entry.is_folder {
                let size = ui::size(entry.size);
                let w = Font::Small.width(&size).min(size_col_w);
                ui.canvas.label(Rect::new(size_hdr.right() - w, r.y, w, r.h), &size, Font::Small, t.muted);
            }
        }
        ui.canvas.set_clip(clip);
        ui.scrollbar(body, self.first, self.visible, self.entries.len());
    }

    fn draw_loading(&self, ui: &mut Ui, area: Rect) {
        let t = ui.theme;
        let icon_s = if area.w < 320 || area.h < 220 { 32 } else { 44 };
        let pct = self.progress.percent().min(100) as i32;
        let title_h = Font::Strong.height();
        let total_h = icon_s + 12 + title_h + 12 + 4;
        let mut y = area.y + ((area.h - total_h) / 2).max(8);
        let quiet = mix(t.muted, t.window, 150);
        ui.canvas.symbol(Rect::new(area.x + (area.w - icon_s) / 2, y, icon_s, icon_s), "archive", quiet, quiet);
        y += icon_s + 12;
        ui.canvas.centered(Rect::new(area.x + 16, y, (area.w - 32).max(0), title_h), "Opening archive...", Font::Strong, t.text);
        y += title_h + 12;
        let bar_w = (area.w - 64).clamp(60, 180);
        let track = Rect::new(area.x + (area.w - bar_w) / 2, y, bar_w, 4);
        ui.canvas.round(track, 2, t.line);
        let fill_w = (track.w * pct / 100).max(if pct > 0 { 4 } else { 0 });
        if fill_w > 0 {
            ui.canvas.round(Rect::new(track.x, track.y, fill_w, track.h), 2, t.accent);
        }
    }

    fn keys(&mut self, code: i32) {
        let last = self.entries.len().saturating_sub(1);
        let to = match (code, self.selected) {
            _ if self.entries.is_empty() => return,
            (key::ESC, _) => {
                self.selected = None;
                return;
            }
            (key::UP, Some(at)) => at.saturating_sub(1),
            (key::DOWN, Some(at)) => (at + 1).min(last),
            (key::UP | key::DOWN | key::HOME, _) => 0,
            (key::PAGE_UP, at) => at.unwrap_or(0).saturating_sub(self.visible),
            (key::PAGE_DOWN, at) => (at.unwrap_or(0) + self.visible).min(last),
            (key::END, _) => last,
            _ => return,
        };
        self.selected = Some(to);
        self.first = ui::scroll_to(self.first, self.visible, to);
    }
}

fn files_text(n: usize) -> String {
    format!("{n} file{}", if n == 1 { "" } else { "s" })
}

fn extension_lower(name: &str) -> String {
    match name.rfind('.') {
        Some(dot) if dot > 0 && dot + 1 < name.len() => name[dot + 1..].to_lowercase(),
        _ => String::new(),
    }
}

fn entry_type_label(name: &str, is_folder: bool) -> String {
    if is_folder {
        return "Folder".into();
    }
    let ext = extension_lower(name);
    if ext.is_empty() {
        "File".into()
    } else {
        format!("{} File", ext.to_ascii_uppercase())
    }
}

/// Same icon symbols and colour tones as Files so both apps share one visual language.
fn draw_entry_icon(c: &mut Canvas, r: Rect, name: &str, is_folder: bool, t: &Theme) {
    if is_folder {
        let tone = t.accent;
        let at = |v: i32| v * r.w / 24;
        let tab = Rect::new(r.x + at(3), r.y + at(5), at(8), at(4));
        let body = Rect::new(r.x + at(3), r.y + at(7), r.w - 2 * at(3), at(12));
        let alpha = if t.is_light() { 64 } else { 88 };
        c.round_alpha(tab, at(2).max(1), tone, alpha);
        c.round_alpha(body, at(2).max(1), tone, alpha);
        c.symbol(r, "files", tone, tone);
        return;
    }
    let (sym, raw) = match extension_lower(name).as_str() {
        "pdf" => ("document", 0xF8_7171),
        "txt" | "md" | "rtf" | "log" | "csv" | "doc" | "html" | "htm" => ("document", 0x60_A5FA),
        "rs" | "c" | "h" | "cpp" | "py" | "js" | "ts" | "sh" | "css" | "xml" | "asm" | "s" => ("terminal", 0x81_8C_F8),
        "wav" | "mp3" | "ogg" | "flac" | "opus" | "m4a" | "m4b" | "aac" | "mid" => ("music", 0xFB_7185),
        "webm" | "mkv" | "mp4" | "m4v" | "mov" => ("film", 0xA7_8BFA),
        "png" | "jpg" | "jpeg" | "bmp" | "gif" | "svg" | "webp" | "ico" => ("pictures", 0x2D_D4BF),
        "zip" | "tar" | "gz" | "xz" | "7z" | "rar" | "bz2" => ("archive", 0xFB_BF24),
        "toml" | "json" | "yaml" | "yml" | "ini" | "cfg" | "conf" => ("settings", 0xFB_923C),
        _ => ("document", 0x94_A3B8),
    };
    let tone = if t.is_light() { mix(0, raw, 58) } else { raw };
    c.symbol(r, sym, tone, tone);
}

impl App for Archive {
    fn frame(&mut self, ui: &mut Ui) {
        self.look_after_work();
        let t = ui.theme;
        let mut area = ui.area;
        // What is behind the password dialog receives no input.
        let held = self.dialog.is_some().then(|| ui.hold_event());
        let ready = self.work.is_none() && !self.entries.is_empty();
        let busy = self.work.is_some();

        // Single 46 px toolbar with Extract as the one main action.
        let mut tools: Vec<Tool<'_>> = Vec::new();
        let mut acts: Vec<Option<BarAct>> = Vec::new();
        let narrow = area.w < 380;

        if narrow {
            tools.push(Tool::Main { label: "Extract", enabled: ready });
            acts.push(Some(BarAct::ExtractAll));
            tools.push(Tool::Icon { icon: "files", name: "Show in Files", enabled: self.made.is_some(), on: false });
            acts.push(Some(BarAct::ShowInFiles));
            if self.selected.is_some() && ready {
                tools.push(Tool::Text { label: "Extract selected", enabled: true });
                acts.push(Some(BarAct::ExtractSelected));
            }
            if busy {
                tools.push(Tool::Icon { icon: "close", name: "Cancel", enabled: true, on: false });
                acts.push(Some(BarAct::Cancel));
            }
        } else {
            tools.push(Tool::Icon { icon: "files", name: "Show in Files", enabled: self.made.is_some(), on: false });
            acts.push(Some(BarAct::ShowInFiles));
            if busy {
                tools.push(Tool::Line);
                acts.push(None);
                tools.push(Tool::Icon { icon: "close", name: "Cancel", enabled: true, on: false });
                acts.push(Some(BarAct::Cancel));
            }
            tools.push(Tool::Space);
            acts.push(None);
            if self.selected.is_some() && ready {
                tools.push(Tool::Text { label: "Extract selected", enabled: true });
                acts.push(Some(BarAct::ExtractSelected));
            }
            tools.push(Tool::Main { label: "Extract", enabled: ready });
            acts.push(Some(BarAct::ExtractAll));
        }

        let mut picked = ui.tools(&mut area, &tools).and_then(|i| acts.get(i).copied().flatten());
        if let Some(k) = ui.key() {
            if k.code == key::ENTER && ready {
                picked = Some(if self.selected.is_some() { BarAct::ExtractSelected } else { BarAct::ExtractAll });
            } else if k.code == key::ESC && busy {
                picked = Some(BarAct::Cancel);
            }
            self.keys(k.code);
        }
        if let Some(act) = picked {
            self.run_action(act);
        }

        let foot = area.cut_bottom(FOOT_H);

        if self.path.is_empty() {
            if ui.empty(area, "archive", "No archive open", "Open a zip, 7z, rar or tar file from Files.", Some("Open Files")) {
                let _ = windows::launch("files", &[]);
            }
        } else if busy && self.entries.is_empty() {
            self.draw_loading(ui, area);
        } else if self.entries.is_empty() {
            if let Err(err) = self.status.clone() {
                let needs_pw = archives::is_about_password(&err);
                let action = needs_pw.then_some("Enter password");
                if ui.empty(area, if needs_pw { "lock" } else { "warning" }, "Could not open archive", &err, action) {
                    self.dialog = Some(Field::secret());
                }
            } else {
                ui.empty(area, "archive", "This archive is empty", "There are no files or folders inside.", None);
            }
        } else {
            self.list(ui, area);
        }

        // Quiet footer inset 16 px from both edges to clear the rounded lower corners.
        ui.canvas.fill(Rect::new(foot.x, foot.y, foot.w, 1), t.line);
        let pad = 16;
        if self.work.is_some() {
            let pct = self.progress.percent().min(100);
            let label = match self.job {
                Job::List => format!("Reading archive ... {}%", pct),
                Job::Unpack(_) => format!("Extracting ... {}%", pct),
            };
            let meter_w = if foot.w >= 340 { 100 } else { 0 };
            let text_w = (foot.w - 2 * pad - if meter_w > 0 { meter_w + 12 } else { 0 }).max(0);
            ui.canvas.label(Rect::new(foot.x + pad, foot.y, text_w, foot.h), &label, Font::Small, t.muted);
            if meter_w > 0 {
                let track = Rect::new(foot.right() - pad - meter_w, foot.y + (foot.h - 4) / 2, meter_w, 4);
                ui.canvas.round(track, 2, t.line);
                let fill_w = (track.w * pct as i32 / 100).max(if pct > 0 { 4 } else { 0 });
                if fill_w > 0 {
                    ui.canvas.round(Rect::new(track.x, track.y, fill_w, track.h), 2, t.accent);
                }
            }
            ui.wake_in(100);
        } else {
            let (text, color) = match &self.status {
                Ok(text) => (text.as_str(), t.muted),
                Err(text) => (text.as_str(), t.amber),
            };
            ui.canvas.label(Rect::new(foot.x + pad, foot.y, (foot.w - 2 * pad).max(0), foot.h), text, Font::Small, color);
        }

        if !self.path.is_empty() {
            ui.set_title(file_name(&self.path));
        }
        if let Some(held) = held {
            ui.event = held;
            self.ask_password(ui);
        }
    }

    fn close(&mut self, _: &mut Ui) -> bool {
        // The worker stops soon and removes incomplete output.
        self.progress.cancel.store(true, Ordering::Relaxed);
        true
    }
}
