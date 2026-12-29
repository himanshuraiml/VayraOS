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
use vayra_user::gfx::{Font, Rect};
use vayra_user::thread::{self, JoinHandle};
use vayra_user::ui::{self, key, App, Field, Ui};
use vayra_user::*;

entry!(main);

const ROW: i32 = 28;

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
        status: Ok("Open a zip, 7z, rar or tar file from Files".into()),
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
        let title = if self.password.is_empty() { "This archive needs a password" } else { "Wrong password. Try again" };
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
                let (count, size) = files.fold((0, 0u64), |(n, s), e| (n + 1, s.saturating_add(e.size)));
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

    fn list(&mut self, ui: &mut Ui, area: Rect) {
        let t = ui.theme;
        self.visible = (area.h / ROW).max(1) as usize;
        ui::scroll(ui, &mut self.first, self.visible, self.entries.len());
        let rows = self.entries.iter().enumerate().skip(self.first).take(self.visible);
        for (row, (i, entry)) in rows.enumerate() {
            let r = Rect::new(area.x, area.y + row as i32 * ROW, area.w, ROW);
            if ui.pressed(r).is_some() {
                self.selected = if self.selected == Some(i) { None } else { Some(i) };
            }
            if self.selected == Some(i) {
                ui.canvas.round(r.inset(1), 6, t.accent_soft);
            }
            let size = if entry.is_folder { "Folder".into() } else { ui::size(entry.size) };
            let size_w = Font::Ui.width(&size);
            let name = Rect::new(r.x + 12, r.y, r.w - 48 - size_w, r.h);
            ui.canvas.label(name, &entry.name, Font::Ui, if entry.is_folder { t.accent } else { t.text });
            let y = r.y + (ROW - Font::Ui.height()) / 2;
            ui.muted(r.right() - 20 - size_w, y, &size);
        }
        ui.scrollbar(area, self.first, self.visible, self.entries.len());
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

impl App for Archive {
    fn frame(&mut self, ui: &mut Ui) {
        self.look_after_work();
        let t = ui.theme;
        let mut area = ui.area;
        // What is behind a question gets nothing.
        let held = self.dialog.is_some().then(|| ui.hold_event());
        let ready = self.work.is_none() && !self.entries.is_empty();
        let busy = self.work.is_some();
        let items = [
            ("Extract all", ready),
            ("Extract selected", ready && self.selected.is_some()),
            ("Show in Files", self.made.is_some()),
            ("Cancel", busy),
        ];
        let mut pressed = ui.toolbar(&mut area, &items);
        if let Some(k) = ui.key() {
            if k.code == key::ENTER && ready {
                pressed = Some(self.selected.is_some() as usize);
            }
            self.keys(k.code);
        }
        match pressed {
            Some(0) => self.start(Job::Unpack(Vec::new())),
            Some(1) => {
                let name = self.selected.and_then(|i| self.entries.get(i)).map(|e| e.name.clone());
                self.start(Job::Unpack(name.into_iter().collect()));
            }
            Some(2) => {
                if let Some(folder) = &self.made {
                    let _ = windows::launch("files", &[folder]);
                }
            }
            Some(3) => self.progress.cancel.store(true, Ordering::Relaxed),
            _ => {}
        }
        let foot = area.cut_bottom(32);
        self.list(ui, area.inset(4));
        ui.canvas.fill(Rect::new(foot.x, foot.y, foot.w, 1), t.border);
        let line = Rect::new(foot.x + 12, foot.y, foot.w - 24, foot.h);
        if self.work.is_some() {
            let text = format!("Working ... {}%", self.progress.percent());
            ui.canvas.label(line, &text, Font::Ui, t.muted);
            ui.wake_in(100);
        } else {
            let (text, color) = match &self.status {
                Ok(text) => (text, t.muted),
                Err(text) => (text, t.amber),
            };
            ui.canvas.label(line, text, Font::Ui, color);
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
        // It ends soon, and removes what is not complete.
        self.progress.cancel.store(true, Ordering::Relaxed);
        true
    }
}
