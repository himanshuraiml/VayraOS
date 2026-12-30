//! Files: native multi-tab file manager combining the best of macOS Finder,
//! Windows File Explorer, and Linux (Nautilus / Dolphin).
#![no_std]
#![no_main]

extern crate alloc;

mod icons;
mod tab;
mod views;

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use new_os_abi::syscall::console;
use vayra_user::archives::Format;
use vayra_user::env::Command;
use vayra_user::files::{self, file_name, join, Kind};
use vayra_user::gfx::{Font, Rect};
use vayra_user::pictures::is_picture;
use vayra_user::trees::{self, say, Outcome};
use vayra_user::ui::{self, key, App, Event, Field, Ui};
use vayra_user::windows::{self, ALT, CTRL, SHIFT};
use vayra_user::*;

use tab::{count, file_type_label, measure_path, parent, Order, SortBy, Tab, ViewMode, TRASH_DIR};
use views::{NavAction, TabBarAction, INSPECTOR_W, SIDEBAR_W};

/// Clipboard prefixes (compatible with existing VayraOS Files clipboard format).
const COPY: &str = "copy ";
const CUT: &str = "move ";

const BOOKMARKS_FILE: &str = "/Documents/.files_bookmarks";
/// Where the files in the trash were: for each a line with its name there, a tab, and its path.
const ORIGINS: &str = "/.Trash/.origins";
const MAX_TABS: usize = 20;
/// From this width on, the places are beside the files.
const WIDE: i32 = 540;
/// Beyond the keys in [`key`].
const F3: i32 = 61;
const F5: i32 = 63;

entry!(main);

enum Dialog {
    NewFolder(Field),
    NewFile(Field),
    /// Of this file.
    Rename(String, Field),
    TrashConfirm(Vec<String>),
    DeletePermanent(Vec<String>),
    EmptyTrash,
    Properties {
        name: String,
        path: String,
        kind: String,
        size_bytes: u64,
        files_n: usize,
        dirs_n: usize,
        capped: bool,
    },
}

struct Files {
    /// Tabs shown in the tab bar (primary pane).
    tabs: Vec<Tab>,
    active_tab: usize,
    /// Optional secondary pane for Dolphin-style dual-pane split view.
    split: bool,
    right_tab: Tab,
    focus_right: bool,

    // Layout & preferences
    view: ViewMode,
    order: Order,
    show_sidebar: bool,
    show_inspector: bool,

    // Address & search inputs
    editing_address: bool,
    address_field: Field,
    search_open: bool,
    /// Whether typing goes there, and not to the list.
    search_focus: bool,
    search_field: Field,
    /// Shown instead of the files, where there is no room for both.
    places_open: bool,

    // Sidebar data
    places: Vec<(String, String)>,
    bookmarks: Vec<String>,
    used_bytes: u64,
    total_bytes: u64,

    // State
    dialog: Option<Dialog>,
    status: Result<String, String>,
    reports: Cap,
    /// A program that does something with files, and what it said.
    helper: Option<Helper>,
    /// The user is to choose a file for another app.
    choose: bool,
    /// It was started for that and is not needed any more.
    done: bool,
}

fn main(_: u64) -> u32 {
    let Ok(reports) = endpoint() else { return 1 };
    if watch_children(reports).is_err() {
        return 1;
    }

    let choose = env::args().get(1).is_some_and(|a| a == windows::CHOOSE);
    let start = match env::args().get(1).filter(|_| !choose) {
        Some(path) => files::full_path(path),
        None => "/Documents".into(),
    };
    let order = Order { hidden: false, sort: SortBy::Name, asc: true };
    let mut first = Tab::new("/");
    if first
        .navigate(&start, false, order)
        .is_err()
    {
        let _ = first.navigate("/", false, order);
    }

    let mut right = Tab::new("/");
    let _ = right.navigate(
        if first.folder == "/" { "/Documents" } else { "/" },
        false,
        order,
    );

    let mut app = Files {
        tabs: vec![first],
        active_tab: 0,
        split: false,
        right_tab: right,
        focus_right: false,
        view: ViewMode::List,
        order,
        show_sidebar: true,
        show_inspector: false,
        editing_address: false,
        address_field: Field::default(),
        search_open: false,
        search_focus: false,
        places_open: false,
        search_field: Field::default(),
        places: Vec::new(),
        bookmarks: Vec::new(),
        used_bytes: 0,
        total_bytes: 0,
        dialog: None,
        status: Ok(String::new()),
        reports,
        helper: None,
        choose,
        done: false,
    };

    app.discover_places();
    app.load_bookmarks();
    app.update_usage();
    app.update_status_summary();

    ui::run("files", (920, 560), Some(reports), &mut app)
}

impl Files {
    fn tab(&self) -> &Tab {
        if self.split && self.focus_right {
            &self.right_tab
        } else {
            &self.tabs[self.active_tab]
        }
    }

    fn tab_mut(&mut self) -> &mut Tab {
        if self.split && self.focus_right {
            &mut self.right_tab
        } else {
            &mut self.tabs[self.active_tab]
        }
    }

    fn other_folder(&self) -> String {
        if self.split && self.focus_right {
            self.tabs[self.active_tab].folder.clone()
        } else {
            self.right_tab.folder.clone()
        }
    }

    fn discover_places(&mut self) {
        let mut places = Vec::new();
        places.push(("Home".into(), "/Documents".into()));
        places.push(("Root".into(), "/".into()));
        if let Ok(entries) = files::list("/") {
            for e in entries {
                if e.stat.kind == Kind::Dir
                    && !e.name.starts_with('.')
                    && e.name != "Documents"
                {
                    let path = join("/", &e.name);
                    places.push((e.name, path));
                    if places.len() >= 7 {
                        break;
                    }
                }
            }
        }
        self.places = places;
    }

    fn load_bookmarks(&mut self) {
        if let Ok(bytes) = files::read_all(BOOKMARKS_FILE) {
            let text = String::from_utf8_lossy(&bytes);
            self.bookmarks = text
                .lines()
                .map(|l| l.trim())
                .filter(|l| l.starts_with('/'))
                .map(String::from)
                .collect();
        }
    }

    fn save_bookmarks(&self) {
        let content = self.bookmarks.join("\n");
        let _ = trees::save(BOOKMARKS_FILE, content.as_bytes());
    }

    fn toggle_bookmark(&mut self) {
        let folder = self.tab().folder.clone();
        if let Some(pos) = self.bookmarks.iter().position(|b| b == &folder) {
            self.bookmarks.remove(pos);
            self.status = Ok(format!("Unpinned {}", file_name(&folder)));
        } else {
            self.bookmarks.push(folder.clone());
            self.status = Ok(format!("Pinned {}", file_name(&folder)));
        }
        self.save_bookmarks();
    }

    fn update_usage(&mut self) {
        if let Ok(u) = files::usage() {
            self.total_bytes = u.total_blocks * 4096;
            self.used_bytes = u.total_blocks.saturating_sub(u.free_blocks) * 4096;
        }
    }

    fn update_status_summary(&mut self) {
        let tab = self.tab();
        let all = tab.items.len();
        let sel = tab.selected.len();
        if sel > 1 {
            let bytes = tab.selected_size();
            self.status = Ok(format!(
                "{sel} of {all} selected ({})",
                ui::size(bytes)
            ));
        } else if !tab.search.is_empty() {
            self.status = Ok(format!("{} found", count(all, "item")));
        } else {
            self.status = Ok(count(all, "item"));
        }
    }

    fn navigate_active(&mut self, path: &str) {
        let target = if path == "~" {
            String::from("/Documents")
        } else {
            files::full_path(path)
        };
        if target == TRASH_DIR && files::stat(TRASH_DIR).is_err() {
            let _ = files::make_folder(TRASH_DIR); // Until something is deleted, there is none.
        }
        let order = self.order;
        let res = self.tab_mut().navigate(&target, true, order);
        match res {
            Ok(()) => {
                self.sync_search();
                self.update_usage();
                self.update_status_summary();
            }
            Err(e) => self.status = Err(e),
        }
    }

    /// The search of the tab that is shown now.
    fn sync_search(&mut self) {
        self.editing_address = false;
        self.places_open = false;
        self.search_field = Field::holding(&self.tab().search, false);
        self.search_open = !self.search_field.text.is_empty();
        self.search_focus = false;
    }

    fn focus_pane(&mut self, right: bool) {
        if self.focus_right != right {
            self.focus_right = right;
            self.sync_search();
            self.update_status_summary();
        }
    }

    fn toggle_split(&mut self) {
        self.split = !self.split;
        self.focus_pane(false);
        self.refresh_both(None);
    }

    fn refresh_both(&mut self, select_name: Option<&str>) {
        let order = self.order;
        if self.split {
            if self.focus_right {
                self.right_tab.refresh(select_name, order);
                self.tabs[self.active_tab].refresh(None, order);
            } else {
                self.tabs[self.active_tab].refresh(select_name, order);
                self.right_tab.refresh(None, order);
            }
        } else {
            self.tabs[self.active_tab].refresh(select_name, order);
        }
        self.update_usage();
        self.update_status_summary();
    }

    fn rebuild_all(&mut self) {
        let order = self.order;
        for t in &mut self.tabs {
            t.rebuild(order);
        }
        self.right_tab.rebuild(order);
        self.update_status_summary();
    }

    fn new_tab(&mut self, path: Option<&str>) {
        if self.tabs.len() >= MAX_TABS {
            self.status = Err("There are too many tabs. Close one first".into());
            return;
        }
        let start = path
            .map(String::from)
            .unwrap_or_else(|| self.tabs[self.active_tab].folder.clone());
        let mut t = Tab::new("/");
        let order = self.order;
        if t.navigate(&start, false, order).is_err() {
            let _ = t.navigate("/", false, order);
        }
        self.tabs.push(t);
        self.active_tab = self.tabs.len() - 1;
        self.focus_right = false;
        self.sync_search();
        self.update_status_summary();
    }

    fn close_tab(&mut self, index: usize) {
        if self.tabs.len() <= 1 || index >= self.tabs.len() {
            return;
        }
        self.tabs.remove(index);
        if self.active_tab >= self.tabs.len() {
            self.active_tab = self.tabs.len() - 1;
        } else if index < self.active_tab {
            self.active_tab -= 1;
        }
        self.sync_search();
        self.update_status_summary();
    }

    fn switch_tab(&mut self, index: usize) {
        if index < self.tabs.len() {
            self.active_tab = index;
            self.focus_right = false;
            self.sync_search();
            self.update_status_summary();
        }
    }

    fn cycle_tab(&mut self, forward: bool) {
        let len = self.tabs.len();
        if len <= 1 {
            return;
        }
        let next = if forward {
            (self.active_tab + 1) % len
        } else {
            (self.active_tab + len - 1) % len
        };
        self.switch_tab(next);
    }

    fn go_back(&mut self) {
        let order = self.order;
        if let Some(res) = self.tab_mut().go_back(order) {
            match res {
                Ok(()) => {
                    self.sync_search();
                    self.update_status_summary();
                }
                Err(e) => self.status = Err(e),
            }
        }
    }

    fn go_forward(&mut self) {
        let order = self.order;
        if let Some(res) = self.tab_mut().go_forward(order) {
            match res {
                Ok(()) => {
                    self.sync_search();
                    self.update_status_summary();
                }
                Err(e) => self.status = Err(e),
            }
        }
    }

    fn go_up(&mut self) {
        let from = self.tab().folder.clone();
        if from == "/" {
            return;
        }
        let parent = parent(&from);
        let child = String::from(file_name(&from));
        let order = self.order;
        if let Err(e) = self.tab_mut().navigate(&parent, true, order) {
            self.status = Err(e);
            return;
        }
        self.tab_mut().refresh(Some(&child), order);
        self.sync_search();
        self.update_status_summary();
    }

    fn open_selected(&mut self) {
        let Some(item) = self.tab().current() else { return };
        let path = item.full_path.clone();
        let is_dir = item.entry.stat.kind == Kind::Dir;
        if is_dir {
            self.navigate_active(&path);
        } else if self.choose {
            let message = windows::encode(windows::request::CHOSEN, &[], path.as_bytes());
            self.done = env::windows().is_some_and(|w| w.send(&message).is_ok());
        } else {
            // The archive app makes a folder next to the archive.
            let folder = parent(&path);
            let (app, args) = match () {
                _ if sound::is_sound(&path) => ("music", &[&*path][..]),
                _ if movie::is_film(&path) => ("video", &[&*path][..]),
                _ if is_picture(&path) => ("view", &[&*path][..]),
                _ if path.to_lowercase().ends_with(".pdf") => ("pdf", &[&*path][..]),
                _ if Format::of(&path).is_some() => ("archive", &[&*path, &*folder][..]),
                _ => ("edit", &[&*path][..]),
            };
            if windows::launch(app, args).is_err() {
                self.status = Err("Cannot open an app for this".into());
            }
        }
    }

    fn finish(&mut self, result: Outcome, select: Option<&str>) {
        self.refresh_both(select);
        if let Err(e) = result.and_then(|_| say(&self.tab().folder, files::sync())) {
            self.status = Err(e);
        }
    }

    fn put_on_clipboard(&mut self, action: &str) {
        let paths = self.tab().selected_paths();
        if paths.is_empty() {
            return;
        }
        let payload = format!("{action}{}", paths.join("\n"));
        let done = if action == CUT { "Ready to move" } else { "Copied" };
        let desc = if paths.len() == 1 {
            String::from(file_name(&paths[0]))
        } else {
            format!("{} items", paths.len())
        };
        self.status = match windows::copy(&payload) {
            true => Ok(format!("{done}: {desc}. Choose a folder and paste.")),
            false => Err("The clipboard is not available".into()),
        };
    }

    fn paste(&mut self) {
        let text = windows::paste().unwrap_or_default();
        let dest = self.tab().folder.clone();
        if let Some(rest) = text.strip_prefix(COPY) {
            let mut last_name = None;
            let mut res: Outcome = Ok(());
            for from in rest.lines().filter(|s| !s.is_empty()) {
                let to = trees::free_name(from, &dest);
                if let Err(e) = trees::copy(from, &to) {
                    res = Err(e);
                    break;
                }
                last_name = Some(String::from(file_name(&to)));
            }
            self.finish(res, last_name.as_deref());
        } else if let Some(rest) = text.strip_prefix(CUT) {
            let mut last_name = None;
            let mut res: Outcome = Ok(());
            for from in rest.lines().filter(|s| !s.is_empty()) {
                let to = join(&dest, file_name(from));
                if to != from {
                    if let Err(e) = move_to(from, &to) {
                        res = Err(e);
                        break;
                    }
                    last_name = Some(String::from(file_name(&to)));
                }
            }
            self.finish(res, last_name.as_deref());
        } else {
            self.status = Err("Copy or cut a file first".into());
        }
    }

    fn duplicate_selected(&mut self) {
        let paths = self.tab().selected_paths();
        if paths.is_empty() {
            return;
        }
        let dest = self.tab().folder.clone();
        let mut last = None;
        let mut res: Outcome = Ok(());
        for from in &paths {
            let to = trees::free_name(from, &dest);
            if let Err(e) = trees::copy(from, &to) {
                res = Err(e);
                break;
            }
            last = Some(String::from(file_name(&to)));
        }
        self.finish(res, last.as_deref());
    }

    fn copy_or_move_to_other(&mut self, move_it: bool) {
        if !self.split {
            return;
        }
        let paths = self.tab().selected_paths();
        let dest = self.other_folder();
        if paths.is_empty() {
            return;
        }
        let mut res: Outcome = Ok(());
        for from in &paths {
            let to = if move_it {
                join(&dest, file_name(from))
            } else {
                trees::free_name(from, &dest)
            };
            if to == *from {
                continue;
            }
            let r = if move_it {
                move_to(from, &to)
            } else {
                trees::copy(from, &to)
            };
            if let Err(e) = r {
                res = Err(e);
                break;
            }
        }
        self.finish(res, None);
        if self.status.is_ok() {
            let verb = if move_it { "Moved" } else { "Copied" };
            self.status = Ok(format!("{verb} {} to {dest}", count(paths.len(), "item")));
        }
    }

    fn move_to_trash(&mut self, paths: &[String]) {
        if files::stat(TRASH_DIR).is_err() {
            if let Err(e) = say(TRASH_DIR, files::make_folder(TRASH_DIR)) {
                self.status = Err(e);
                return;
            }
        }
        let mut res: Outcome = Ok(());
        let mut origins = origins();
        for from in paths {
            let to = trees::free_name(from, TRASH_DIR);
            if let Err(e) = move_to(from, &to) {
                res = Err(e);
                break;
            }
            origins.push((file_name(&to).into(), from.clone()));
        }
        save_origins(&origins);
        self.finish(res, None);
    }

    /// Puts files back where they were, or into Documents if that is not known.
    fn restore_selected(&mut self) {
        let paths = self.tab().selected_paths();
        if paths.is_empty() {
            return;
        }
        let mut res: Outcome = Ok(());
        let mut origins = origins();
        let mut last = String::new();
        for from in &paths {
            let known = origins.iter().position(|(name, _)| join(TRASH_DIR, name) == *from);
            let origin = known.map_or_else(|| join("/Documents", file_name(from)), |i| origins[i].1.clone());
            let folder = parent(&origin);
            let to = trees::free_name(&origin, &folder);
            if let Err(e) = trees::make_folders(&folder).and_then(|_| move_to(from, &to)) {
                res = Err(e);
                break;
            }
            known.map(|i| origins.remove(i));
            last = folder;
        }
        save_origins(&origins);
        self.finish(res, None);
        if self.status.is_ok() {
            self.status = Ok(format!("Restored {} to {last}", count(paths.len(), "item")));
        }
    }

    fn empty_trash(&mut self) {
        let mut res: Outcome = Ok(());
        if let Ok(entries) = files::list(TRASH_DIR) {
            for e in entries {
                if let Err(err) = trees::remove(&join(TRASH_DIR, &e.name)) {
                    res = Err(err);
                    break;
                }
            }
        }
        self.finish(res, None);
        if self.status.is_ok() {
            self.status = Ok("Trash emptied".into());
        }
    }

    fn open_properties(&mut self) {
        let Some(item) = self.tab().current() else { return };
        let name = item.entry.name.clone();
        let path = item.full_path.clone();
        let kind = file_type_label(&item.entry);
        let (size_bytes, files_n, dirs_n, capped) = measure_path(&path);
        self.dialog = Some(Dialog::Properties {
            name,
            path,
            kind,
            size_bytes,
            files_n,
            dirs_n,
            capped,
        });
    }

    fn send(&mut self) {
        let Some(path) = self.tab().current_path() else { return };
        let doing = format!("Sending {} ...", file_name(&path));
        self.start("link", &["send".into(), path], doing, None);
    }

    /// Packs what is selected into a new zip file.
    fn compress(&mut self) {
        let mut paths = self.tab().selected_paths();
        let Some(first) = paths.first() else { return };
        let name = if paths.len() == 1 { file_name(first) } else { "Archive" };
        let archive = trees::free_name(&format!("{name}.zip"), &self.tab().folder);
        let doing = format!("Compressing {} ...", count(paths.len(), "item"));
        paths.insert(0, archive.clone());
        self.start("zip", &paths, doing, Some(file_name(&archive).into()));
    }

    /// Runs a program that says how it went. `makes`: a new file to show then.
    fn start(&mut self, name: &'static str, args: &[String], doing: String, makes: Option<String>) {
        let start = || {
            let console = self.reports.restrict(Rights::WRITE)?;
            let started = Command { console: Some(console), ..Command::new(name, args) }.start();
            console.close()?;
            started
        };
        self.status = match start() {
            Ok(pid) => {
                self.helper = Some(Helper { pid, name, said: String::new(), makes });
                Ok(doing)
            }
            Err(_) => Err("Not enough memory to do it".into()),
        };
    }

    fn answer_dialog(&mut self, ui: &mut Ui) {
        let Some(dialog) = &mut self.dialog else { return };
        let answer: Option<Option<String>> = match dialog {
            Dialog::NewFolder(f) => ui.ask_name("New folder", f, "Create"),
            Dialog::NewFile(f) => ui.ask_name("New file", f, "Create"),
            Dialog::Rename(_, f) => ui.ask_name("Rename", f, "Rename"),
            Dialog::TrashConfirm(paths) => {
                let q = if paths.len() == 1 {
                    format!("\"{}\" will be moved to Trash.", file_name(&paths[0]))
                } else {
                    format!("{} items will be moved to Trash.", paths.len())
                };
                match ui.ask("Move to Trash?", &q, &["Cancel", "Move"], true) {
                    None => None,
                    Some(0) => Some(None),
                    Some(_) => Some(Some(String::new())),
                }
            }
            Dialog::DeletePermanent(paths) => {
                let q = if paths.len() == 1 {
                    format!("\"{}\" cannot be brought back.", file_name(&paths[0]))
                } else {
                    format!("{} items cannot be brought back.", paths.len())
                };
                match ui.ask("Delete permanently?", &q, &["Cancel", "Delete"], true) {
                    None => None,
                    Some(0) => Some(None),
                    Some(_) => Some(Some(String::new())),
                }
            }
            Dialog::EmptyTrash => {
                match ui.ask("Empty Trash?", "All items in Trash will be removed forever.", &["Cancel", "Empty"], true) {
                    None => None,
                    Some(0) => Some(None),
                    Some(_) => Some(Some(String::new())),
                }
            }
            Dialog::Properties { name, path, kind, size_bytes, files_n, dirs_n, capped } => {
                let t = ui.theme;
                let mut inside = ui.dialog(250, "Properties");
                let mut line = |lbl: &str, val: &str| {
                    let r = inside.cut_top(24);
                    ui.canvas.label(Rect::new(r.x, r.y, 92, r.h), lbl, Font::Ui, t.muted);
                    ui.canvas.label(Rect::new(r.x + 96, r.y, r.w - 96, r.h), val, Font::Ui, t.text);
                };
                line("Name:", name);
                line("Type:", kind);
                line("Location:", path);
                let sz = format!("{}{}", ui::size(*size_bytes), if *capped { " or more" } else { "" });
                line("Size:", &sz);
                let contents = format!("{}, {}{}", count(*files_n, "file"), count(*dirs_n, "folder"), if *capped { " or more" } else { "" });
                if kind == "Folder" {
                    line("Contains:", &contents);
                }
                let btn_row = inside.cut_bottom(34);
                let ok = ui.main_button(Rect::new(btn_row.right() - 104, btn_row.y, 104, btn_row.h), "Close", 0x25_63EB);
                let k = ui.key().map(|k| k.code);
                if ok || k == Some(key::ESC) || k == Some(key::ENTER) {
                    Some(None)
                } else {
                    None
                }
            }
        };

        let Some(answer) = answer else { return };
        let Some(dialog) = self.dialog.take() else { return };
        let Some(name) = answer else { return };

        match dialog {
            Dialog::TrashConfirm(paths) => self.move_to_trash(&paths),
            Dialog::DeletePermanent(paths) => {
                let mut res: Outcome = Ok(());
                for p in &paths {
                    if let Err(e) = trees::remove(p) {
                        res = Err(e);
                        break;
                    }
                }
                self.finish(res, None);
            }
            Dialog::EmptyTrash => self.empty_trash(),
            Dialog::Properties { .. } => {}
            Dialog::Rename(from, _) => {
                if name.contains('/') || name == "." || name == ".." {
                    self.status = Err(format!("\"{name}\" cannot be used as a name"));
                    return;
                }
                // A file that was found may be in another folder.
                let path = join(&parent(&from), &name);
                let res = if from == path { Ok(()) } else { move_to(&from, &path) };
                self.finish(res, Some(&name));
            }
            Dialog::NewFolder(_) => {
                if name.contains('/') || name == "." || name == ".." {
                    self.status = Err(format!("\"{name}\" cannot be used as a name"));
                    return;
                }
                let path = join(&self.tab().folder, &name);
                let res = say(&path, files::make_folder(&path));
                self.finish(res, Some(&name));
            }
            Dialog::NewFile(_) => {
                if name.contains('/') || name == "." || name == ".." {
                    self.status = Err(format!("\"{name}\" cannot be used as a name"));
                    return;
                }
                let path = join(&self.tab().folder, &name);
                let res = free(&path).and_then(|_| say(&path, files::create(&path)));
                self.finish(res, Some(&name));
            }
        }
    }

    fn rename(&mut self) {
        if self.tab().selected.len() == 1 {
            if let Some(path) = self.tab().current_path() {
                let field = Field::new(file_name(&path));
                self.dialog = Some(Dialog::Rename(path, field));
            }
        }
    }

    fn keyboard(&mut self, ui: &mut Ui) {
        let Some(k) = ui.key() else { return };

        // Escape exits address edit or search first
        if k.code == key::ESC {
            if self.editing_address {
                self.editing_address = false;
                return;
            }
            if self.search_open {
                self.close_search();
                return;
            }
        }

        // If typing inside address or search bar, let the field handle regular keys
        if self.editing_address || self.search_open && self.search_focus {
            if k.ctrl() && k.char.to_ascii_lowercase() == 'l' {
                self.editing_address = false;
                return;
            }
            if self.search_open && matches!(k.code, key::ENTER | key::DOWN) {
                // From the search into what it found.
                self.search_focus = false;
                if self.tab().cursor.is_none() {
                    self.tab_mut().select_only(Some(0));
                }
            }
            return;
        }

        // Alt shortcuts
        if k.modifiers & ALT != 0 {
            match k.code {
                key::LEFT => return self.go_back(),
                key::RIGHT => return self.go_forward(),
                key::UP => return self.go_up(),
                key::ENTER => return self.open_properties(),
                _ => {}
            }
        }

        // Ctrl shortcuts
        if k.ctrl() {
            match (k.code, k.char.to_ascii_lowercase()) {
                (key::TAB, _) => return self.cycle_tab(!k.shift()),
                (key::PAGE_DOWN, _) => return self.cycle_tab(true),
                (key::PAGE_UP, _) => return self.cycle_tab(false),
                (_, 't') => return self.new_tab(None),
                (_, 'w') if self.tabs.len() == 1 => {
                    ui.quit = true;
                    return;
                }
                (_, 'w') => return self.close_tab(self.active_tab),
                (_, 'l') => {
                    self.editing_address = true;
                    self.address_field = Field::new(&self.tab().folder);
                    return;
                }
                (_, 'f') => {
                    self.open_search();
                    return;
                }
                (_, 'b') => {
                    self.show_sidebar = !self.show_sidebar;
                    return;
                }
                (_, 'i') => {
                    self.show_inspector = !self.show_inspector;
                    return;
                }
                (_, 'h') => return self.act(Act::Hidden),
                (_, 'd') if k.shift() => return self.duplicate_selected(),
                (_, 'd') => return self.toggle_bookmark(),
                (_, 'n') if k.shift() => {
                    self.dialog = Some(Dialog::NewFolder(Field::new("New folder")));
                    return;
                }
                (_, 'a') => {
                    self.tab_mut().select_all();
                    self.update_status_summary();
                    return;
                }
                (_, 'c') => return self.put_on_clipboard(COPY),
                (_, 'x') => return self.put_on_clipboard(CUT),
                (_, 'v') => return self.paste(),
                (_, d @ '1'..='9') => {
                    let idx = (d as u8 - b'1') as usize;
                    if idx < self.tabs.len() {
                        self.switch_tab(idx);
                    }
                    return;
                }
                _ => {}
            }
        }

        // Function & navigation keys
        let cols = if self.view == ViewMode::Grid {
            self.tab().grid_cols.max(1)
        } else {
            1
        };
        let tab = self.tab();
        let len = tab.items.len();
        let last = len.saturating_sub(1);
        let at = tab.cursor;
        let step = tab.visible.max(2) - 1;

        let to = match k.code {
            key::TAB if self.split => {
                self.focus_pane(!self.focus_right);
                return;
            }
            key::UP => at.map_or(last, |i| i.saturating_sub(cols)),
            key::DOWN => at.map_or(0, |i| i.saturating_add(cols)),
            key::LEFT if self.view == ViewMode::Grid => at.map_or(0, |i| i.saturating_sub(1)),
            key::RIGHT if self.view == ViewMode::Grid => at.map_or(0, |i| i + 1),
            key::LEFT if self.view == ViewMode::Columns => return self.go_up(),
            key::RIGHT if self.view == ViewMode::Columns => {
                if self.tab().current().is_some_and(|v| v.entry.stat.kind == Kind::Dir) {
                    return self.open_selected();
                }
                return;
            }
            key::PAGE_UP => at.map_or(0, |i| i.saturating_sub(step)),
            key::PAGE_DOWN => at.map_or(0, |i| i + step),
            key::HOME => 0,
            key::END => last,
            key::ENTER => return self.open_selected(),
            key::BACKSPACE => return self.go_up(),
            key::F2 => {
                return self.rename();
            }
            F3 => return self.toggle_split(),
            F5 => return self.refresh_both(None),
            key::DELETE => {
                return self.ask_delete(k.shift());
            }
            _ => {
                // A letter goes to the next name that begins with it.
                let Some(c) = k.typed().filter(|c| *c != ' ') else { return };
                let starts = |i: &usize| tab.items[*i].entry.name.to_lowercase().starts_with(c.to_ascii_lowercase());
                let from = at.map_or(0, |i| i + 1);
                match (from..len).chain(0..from.min(len)).find(starts) {
                    Some(i) => i,
                    None => return,
                }
            }
        };

        if len > 0 {
            let idx = to.min(last);
            if k.shift() {
                self.tab_mut().select_range(idx);
            } else {
                self.tab_mut().select_only(Some(idx));
            }
            self.tab_mut().reveal(idx);
            self.update_status_summary();
        }
    }

    fn open_search(&mut self) {
        self.search_open = true;
        self.search_focus = true;
        self.editing_address = false;
        self.search_field = Field::holding(&self.tab().search, false);
    }

    fn close_search(&mut self) {
        self.tab_mut().search.clear();
        self.sync_search();
        self.rebuild_all();
    }

    fn handle_view_hit(&mut self, hit: views::ViewHit, ui: &Ui) -> bool {
        let mut open = false;
        if let Some(sort_col) = hit.sort_clicked {
            if self.order.sort == sort_col {
                self.order.asc = !self.order.asc;
            } else {
                self.order.sort = sort_col;
                self.order.asc = true;
            }
            self.rebuild_all();
        }
        if let Some(parent_path) = hit.parent_clicked {
            self.navigate_active(&parent_path);
        }
        if hit.nothing || hit.clicked.is_some() {
            self.search_focus = false;
            self.editing_address = false;
        }
        if hit.nothing {
            self.tab_mut().select_only(None);
            self.update_status_summary();
        }
        if let Some((i, clicks)) = hit.clicked {
            if ui.modifiers & CTRL != 0 {
                self.tab_mut().toggle_select(i);
            } else if ui.modifiers & SHIFT != 0 {
                self.tab_mut().select_range(i);
            } else {
                open = clicks == 2 && self.tab().cursor == Some(i);
                self.tab_mut().select_only(Some(i));
            }
            self.update_status_summary();
        }
        open
    }

    /// Buttons in as many rows as they need.
    fn draw_toolbar(&mut self, ui: &mut Ui, area: &mut Rect) {
        let tab = self.tab();
        let some = !tab.selected.is_empty();
        let one = tab.selected.len() == 1;
        let mut items = Vec::new();
        if tab.is_trash() {
            items.push((Act::Restore, "Restore", some));
            items.push((Act::Delete, "Delete", some));
            items.push((Act::EmptyTrash, "Empty Trash", !tab.items.is_empty()));
        } else {
            items.push((Act::NewFolder, "New folder", true));
            items.push((Act::NewFile, "New file", true));
            items.push((Act::Rename, "Rename", one));
            items.push((Act::Copy, "Copy", some));
            items.push((Act::Cut, "Cut", some));
            items.push((Act::Paste, "Paste", true));
            items.push((Act::Delete, "Delete", some));
            items.push((Act::Compress, "Zip", some && self.helper.is_none()));
            if self.split {
                items.push((Act::CopyAcross, "Copy across", some));
                items.push((Act::MoveAcross, "Move across", some));
            }
            if env::link().is_some() {
                items.push((Act::Send, "Send", one && self.helper.is_none()));
            }
        }
        const H: i32 = 27;
        const VIEW_W: i32 = 30;
        let views = [ViewMode::List, ViewMode::Grid, ViewMode::Columns];
        let mut switches = vec![("Hidden", self.order.hidden), ("Split", self.split), ("Preview", self.show_inspector)];
        if ui.area.w < WIDE {
            switches.truncate(1); // No room for the others.
        }
        let width = |text: &str| Font::Ui.width(text) + 16;
        let right_w = 3 * (VIEW_W + 4) + switches.iter().map(|s| width(s.0) + 4).sum::<i32>();
        let left_w: i32 = items.iter().map(|i| width(i.1) + 5).sum();

        // Where everything goes, before anything is drawn.
        let left = area.x + 8;
        let mut at = (left, area.y + 5);
        let mut place = |w: i32| {
            if at.0 + w > area.right() - 8 && at.0 > left {
                at = (left, at.1 + H + 5);
            }
            let r = Rect::new(at.0, at.1, w, H);
            at.0 += w + 5;
            r
        };
        let buttons: Vec<Rect> = items.iter().map(|i| place(width(i.1))).collect();
        if left_w + right_w + 24 <= area.w {
            at.0 = area.right() - 4 - right_w;
        } else if at.0 + right_w > area.right() - 4 {
            at = (left, at.1 + H + 5);
        }
        let mut place = |w: i32| {
            if at.0 + w > area.right() - 4 && at.0 > left {
                at = (left, at.1 + H + 5);
            }
            let r = Rect::new(at.0, at.1, w, H);
            at.0 += w + 4;
            r
        };
        let view_buttons = views.map(|_| place(VIEW_W));
        let switch_buttons: Vec<Rect> = switches.iter().map(|s| place(width(s.0))).collect();

        let t = ui.theme;
        let bar = area.cut_top(at.1 + H + 6 - area.y);
        ui.canvas.fill(Rect::new(bar.x, bar.bottom() - 1, bar.w, 1), t.border);
        let mut chosen = None;
        for ((act, label, enabled), r) in items.into_iter().zip(buttons) {
            if ui.button(r, label, enabled) {
                chosen = Some(act);
            }
        }
        for (mode, r) in views.into_iter().zip(view_buttons) {
            let active = self.view == mode;
            if views::pill(ui, r, "", active) {
                self.view = mode;
            }
            icons::view(&mut ui.canvas, r, mode, if active { t.accent } else { t.muted });
        }
        for (i, ((label, active), r)) in switches.into_iter().zip(switch_buttons).enumerate() {
            if views::pill(ui, r, label, active) {
                chosen = Some([Act::Hidden, Act::Split, Act::Preview][i]);
            }
        }
        if let Some(act) = chosen {
            self.act(act);
        }
    }

    fn act(&mut self, act: Act) {
        match act {
            Act::NewFolder => self.dialog = Some(Dialog::NewFolder(Field::new("New folder"))),
            Act::NewFile => self.dialog = Some(Dialog::NewFile(Field::new("New file.txt"))),
            Act::Rename => self.rename(),
            Act::Copy => self.put_on_clipboard(COPY),
            Act::Cut => self.put_on_clipboard(CUT),
            Act::Paste => self.paste(),
            Act::Delete => self.ask_delete(false),
            Act::CopyAcross => self.copy_or_move_to_other(false),
            Act::MoveAcross => self.copy_or_move_to_other(true),
            Act::Send => self.send(),
            Act::Compress => self.compress(),
            Act::Restore => self.restore_selected(),
            Act::EmptyTrash => self.dialog = Some(Dialog::EmptyTrash),
            Act::Hidden => {
                self.order.hidden = !self.order.hidden;
                self.refresh_both(None);
            }
            Act::Split => self.toggle_split(),
            Act::Preview => self.show_inspector = !self.show_inspector,
        }
    }

    fn ask_delete(&mut self, forever: bool) {
        let paths = self.tab().selected_paths();
        if !paths.is_empty() {
            let forever = forever || self.tab().is_trash();
            self.dialog = Some(if forever { Dialog::DeletePermanent(paths) } else { Dialog::TrashConfirm(paths) });
        }
    }
}

struct Helper {
    pid: u64,
    name: &'static str,
    said: String,
    makes: Option<String>,
}

/// What the buttons of the toolbar do.
#[derive(Clone, Copy)]
enum Act {
    NewFolder,
    NewFile,
    Rename,
    Copy,
    Cut,
    Paste,
    Delete,
    CopyAcross,
    MoveAcross,
    Send,
    Compress,
    Restore,
    EmptyTrash,
    Hidden,
    Split,
    Preview,
}

/// Names in the trash, and where they were.
fn origins() -> Vec<(String, String)> {
    let text = files::read_all(ORIGINS).unwrap_or_default();
    let text = String::from_utf8_lossy(&text);
    text.lines().filter_map(|l| l.split_once('\t')).map(|(name, path)| (name.into(), path.into())).collect()
}

/// Forgets files that are not there any more. Without this, files are restored to Documents.
fn save_origins(origins: &[(String, String)]) {
    let there = origins.iter().filter(|(name, _)| files::stat(&join(TRASH_DIR, name)).is_ok());
    let text: String = there.map(|(name, path)| format!("{name}\t{path}\n")).collect();
    let _ = trees::save(ORIGINS, text.as_bytes());
}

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
    fn message(&mut self, _: &mut Ui, data: &[u8], cap: Option<Cap>, from: &Received) {
        let sender = from.sender;
        if let Some(cap) = cap {
            let _ = cap.close();
        }
        let Some(helper) = &mut self.helper else { return };
        match (ended_child(sender, data), data.split_first()) {
            (Some((ended, status)), _) if ended == helper.pid => {
                let said = helper.said.trim();
                let said: String = said.strip_prefix(helper.name).and_then(|s| s.strip_prefix(": ")).unwrap_or(said).into();
                let makes = helper.makes.take();
                self.helper = None;
                if makes.is_some() {
                    self.refresh_both(makes.as_deref().filter(|_| status == 0));
                }
                let _ = windows::notify(&said);
                self.status = if status == 0 { Ok(said) } else { Err(said) };
            }
            (None, Some((&console::WRITE, text))) if sender == helper.pid && helper.said.len() < 1000 => {
                helper.said += &String::from_utf8_lossy(text);
            }
            _ => {}
        }
    }

    fn frame(&mut self, ui: &mut Ui) {
        let held = self.dialog.is_some().then(|| ui.hold_event());
        if ui.event == Event::Focus {
            let status = self.status.clone();
            self.refresh_both(None);
            if self.helper.is_some() {
                self.status = status;
            }
        }

        let mut area = ui.area;

        // 1. Multi-tab bar
        if let Some(act) = views::draw_tab_bar(ui, &mut area, &self.tabs, self.active_tab) {
            match act {
                TabBarAction::Switch(i) => self.switch_tab(i),
                TabBarAction::Close(i) => self.close_tab(i),
                TabBarAction::NewTab => self.new_tab(None),
            }
        }

        // 2. Navigation / Breadcrumb / Address / Search bar
        let cur_folder = self.tab().folder.clone();
        let narrow = ui.area.w < WIDE;
        if narrow && self.split {
            self.toggle_split();
        }
        let can_back = !self.tab().back.is_empty();
        let can_forward = !self.tab().forward.is_empty();
        let can_up = cur_folder != "/";
        let search_rec = self.tab().search_recursive;
        let prev_search = self.search_field.text.clone();

        if let Some(nav) = views::draw_nav_bar(
            ui,
            &mut area,
            &cur_folder,
            can_back,
            can_forward,
            can_up,
            narrow,
            self.bookmarks.contains(&cur_folder),
            self.editing_address,
            &mut self.address_field,
            self.search_open,
            self.search_focus,
            &mut self.search_field,
            search_rec,
        ) {
            match nav {
                NavAction::Back => self.go_back(),
                NavAction::Forward => self.go_forward(),
                NavAction::Up => self.go_up(),
                NavAction::Refresh => self.refresh_both(None),
                NavAction::Navigate(p) => self.navigate_active(&p),
                NavAction::EditAddress => {
                    self.editing_address = true;
                    self.address_field = Field::new(&cur_folder);
                }
                NavAction::SubmitAddress => {
                    let typed = self.address_field.text.clone();
                    self.navigate_active(&typed);
                }
                NavAction::ToggleSearch => {
                    if self.search_open {
                        self.close_search();
                    } else {
                        self.open_search();
                    }
                }
                NavAction::FocusSearch => {
                    self.search_focus = true;
                    self.editing_address = false;
                }
                NavAction::Places => self.places_open = !self.places_open,
                NavAction::Pin => self.toggle_bookmark(),
                NavAction::ToggleRecursive => {
                    self.tab_mut().search_recursive = !self.tab().search_recursive;
                    self.rebuild_all();
                }
                NavAction::ClearSearch => {
                    self.search_field.text.clear();
                    self.tab_mut().search.clear();
                    self.rebuild_all();
                }
            }
        }

        // Sync live search typing
        if self.search_open && self.search_field.text != prev_search {
            self.tab_mut().search = self.search_field.text.clone();
            self.rebuild_all();
        }

        // 3. Action toolbar + View toggles
        self.draw_toolbar(ui, &mut area);

        // 4. Bottom status bar
        let status_r = area.cut_bottom(26);

        if self.choose {
            let row = area.cut_bottom(46);
            ui.canvas.fill(row, ui.theme.sidebar);
            ui.canvas.fill(Rect::new(row.x, row.y, row.w, 1), ui.theme.border);
            let is_file = self.tab().current().is_some_and(|i| i.entry.stat.kind != Kind::Dir);
            let yes = Rect::new(row.right() - 104, row.y + 8, 94, 30);
            let no = Rect::new(yes.x - 100, yes.y, 94, 30);
            ui.canvas.label(Rect::new(row.x + 12, row.y, no.x - row.x - 20, row.h), "Choose a file for the other app", Font::Ui, ui.theme.text);
            let escape = ui.key().is_some_and(|k| k.code == key::ESC) && !self.search_open && !self.editing_address;
            self.done |= ui.button(no, "Cancel", true) || escape;
            if ui.button(yes, "Choose", is_file) {
                self.open_selected();
            }
        }

        // 5. Optional Sidebar (auto-hidden on narrow widths)
        let use_sidebar = self.show_sidebar && !narrow;
        self.places_open &= narrow;
        let sidebar_r = if use_sidebar {
            let r = Rect::new(area.x, area.y, SIDEBAR_W, area.h);
            area.x += SIDEBAR_W;
            area.w -= SIDEBAR_W;
            Some(r)
        } else {
            self.places_open.then_some(area)
        };

        if let Some(sr) = sidebar_r {
            if let Some(path) = views::draw_sidebar(
                ui,
                sr,
                &self.tab().folder,
                &self.places,
                &self.bookmarks,
                self.used_bytes,
                self.total_bytes,
            ) {
                self.navigate_active(&path);
            }
        }

        // 6. Optional Inspector / Preview pane (skipped in Columns mode which includes preview)
        let use_inspector = self.show_inspector && self.view != ViewMode::Columns && area.w >= 460;
        let inspector_r = if use_inspector {
            let w = INSPECTOR_W.min(area.w / 3);
            let r = Rect::new(area.right() - w, area.y, w, area.h);
            area.w -= w;
            Some(r)
        } else {
            None
        };

        // 7. File view area (Single pane or Dolphin-style Dual-Pane Split)
        let mut open = false;
        let (order, view) = (self.order, self.view);
        if self.places_open {
            // They take the whole place.
        } else if self.split {
            let half = area.w / 2;
            let left_r = Rect::new(area.x, area.y, half - 1, area.h);
            let right_r = Rect::new(area.x + half + 1, area.y, area.w - half - 1, area.h);
            ui.canvas.fill(Rect::new(area.x + half - 1, area.y, 2, area.h), ui.theme.border);

            if ui.pressed(left_r).is_some() {
                self.focus_pane(false);
            } else if ui.pressed(right_r).is_some() {
                self.focus_pane(true);
            }

            let left_focus = !self.focus_right;
            let left_hit = match view {
                ViewMode::List => views::draw_list_view(ui, left_r, &mut self.tabs[self.active_tab], order, left_focus),
                ViewMode::Grid => views::draw_grid_view(ui, left_r, &mut self.tabs[self.active_tab], left_focus),
                ViewMode::Columns => views::draw_columns_view(ui, left_r, &mut self.tabs[self.active_tab], left_focus),
            };
            let right_hit = match view {
                ViewMode::List => views::draw_list_view(ui, right_r, &mut self.right_tab, order, !left_focus),
                ViewMode::Grid => views::draw_grid_view(ui, right_r, &mut self.right_tab, !left_focus),
                ViewMode::Columns => views::draw_columns_view(ui, right_r, &mut self.right_tab, !left_focus),
            };

            if left_focus {
                open |= self.handle_view_hit(left_hit, ui);
            } else {
                open |= self.handle_view_hit(right_hit, ui);
            }
        } else {
            let focus = true;
            let hit = match view {
                ViewMode::List => views::draw_list_view(ui, area, &mut self.tabs[self.active_tab], order, focus),
                ViewMode::Grid => views::draw_grid_view(ui, area, &mut self.tabs[self.active_tab], focus),
                ViewMode::Columns => views::draw_columns_view(ui, area, &mut self.tabs[self.active_tab], focus),
            };
            open |= self.handle_view_hit(hit, ui);
        }

        if let Some(ir) = inspector_r {
            views::draw_inspector(ui, ir, self.tab());
        }

        let free_bytes = self.total_bytes.saturating_sub(self.used_bytes);
        let right_info = format!("{} free", ui::size(free_bytes));
        views::draw_status_bar(ui, status_r, &self.status, &right_info);

        self.keyboard(ui);
        if open {
            self.open_selected();
        }
        ui.quit |= self.done;
        if let Some(held) = held {
            ui.event = held;
        }
        if held.is_some() || ui.event == Event::None {
            self.answer_dialog(ui);
        }
    }
}
