//! Files: native multi-tab file manager using the VayraOS toolkit.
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
use vayra_user::ui::{self, key, App, Event, Field, MenuItem, TabAction, Ui};
use vayra_user::windows::{self, ALT, CTRL, SHIFT};
use vayra_user::*;

use tab::{count, file_type_label, measure_path, parent, Order, SortBy, Tab, ViewMode, TRASH_DIR};
use views::{EmptyAct, ToolAct, ToolbarState, INSPECTOR_W, INSPECTOR_WIDE_W, SIDEBAR_W, SIDEBAR_WIDE_W, STATUS_H};

/// Clipboard prefixes (compatible with existing VayraOS Files clipboard format).
const COPY: &str = "copy ";
const CUT: &str = "move ";

const BOOKMARKS_FILE: &str = "/Documents/.files_bookmarks";
/// Where the files in the trash were: for each a line with its name there, a tab, and its path.
const ORIGINS: &str = "/.Trash/.origins";
const MAX_TABS: usize = 20;
/// From this width on, the sidebar sits beside the files and search lives in the toolbar.
const WIDE: i32 = 540;
/// Beyond the keys in [`key`].
const F3: i32 = 61;
const F5: i32 = 63;

entry!(main);

enum Dialog {
    /// Holds an optional inline error (for example when a name already exists).
    NewFolder(Field, Option<String>),
    NewFile(Field, Option<String>),
    /// Original path, editable field, optional inline error.
    Rename(String, Field, Option<String>),
    TrashConfirm(Vec<String>),
    DeletePermanent(Vec<String>),
    EmptyTrash,
    /// Destination already exists during paste, move, or cross-pane transfer.
    Conflict {
        from: String,
        to: String,
        move_it: bool,
        rest: Vec<(String, String, bool)>,
        last_name: Option<String>,
    },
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

/// Action triggered by an item in the More menu.
#[derive(Clone, Copy)]
enum MenuAct {
    Tool(ToolAct),
    NewTab,
    Duplicate,
    Properties,
    CopyAcross,
    MoveAcross,
    Refresh,
    EditPath,
    ToggleRecursive,
}

#[derive(Default)]
struct ToolbarMemo {
    more_r: Rect,
    shown_sel: Vec<ToolAct>,
    compact_nav: bool,
    compact_tools: bool,
    inline_search: bool,
}

struct Files {
    /// Tabs shown in the tab bar (primary pane).
    tabs: Vec<Tab>,
    active_tab: usize,
    /// Optional secondary pane for dual-pane split view.
    split: bool,
    right_tab: Tab,
    focus_right: bool,

    // Layout & preferences
    view: ViewMode,
    order: Order,
    show_sidebar: bool,
    show_inspector: bool,

    // Address, search & menu state
    editing_address: bool,
    address_field: Field,
    search_open: bool,
    search_field: Field,
    want_search_focus: bool,
    keep_search_focus: bool,
    last_search_r: Rect,
    more_open: bool,
    toolbar_memo: ToolbarMemo,
    /// Shown instead of the files when the window is too narrow for both.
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
    if first.navigate(&start, false, order).is_err() {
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
        search_field: Field::default(),
        want_search_focus: false,
        keep_search_focus: false,
        last_search_r: Rect::default(),
        more_open: false,
        toolbar_memo: ToolbarMemo::default(),
        places_open: false,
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
                if e.stat.kind == Kind::Dir && !e.name.starts_with('.') && e.name != "Documents" {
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
            self.total_bytes = u.total_blocks.saturating_mul(4096);
            self.used_bytes = u.total_blocks.saturating_sub(u.free_blocks).saturating_mul(4096);
        }
    }

    fn update_status_summary(&mut self) {
        let tab = self.tab();
        let all = tab.items.len();
        let sel = tab.selected.len();
        if sel > 1 {
            let bytes = tab.selected_size();
            self.status = Ok(format!("{sel} of {all} selected ({})", ui::size(bytes)));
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
            let _ = files::make_folder(TRASH_DIR);
        }
        let order = self.order;
        match self.tab_mut().navigate(&target, true, order) {
            Ok(()) => {
                self.sync_search();
                self.update_usage();
                self.update_status_summary();
            }
            Err(e) => self.status = Err(e),
        }
    }

    /// Syncs the search field with the currently active tab.
    fn sync_search(&mut self) {
        self.editing_address = false;
        self.places_open = false;
        self.more_open = false;
        self.search_field = Field::holding(&self.tab().search, false);
        self.search_open = !self.search_field.text.is_empty();
        self.want_search_focus = false;
        self.keep_search_focus = false;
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
            self.status = Err("Too many tabs open. Close one first.".into());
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
                self.status = Err("Cannot open an app for this file.".into());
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
            count(paths.len(), "item")
        };
        self.status = match windows::copy(&payload) {
            true => Ok(format!("{done}: {desc}. Choose a folder and paste.")),
            false => Err("The clipboard is not available.".into()),
        };
    }

    /// Runs a queue of copy/move transfers, pausing with a Conflict dialog if a target exists.
    fn run_transfers(&mut self, mut queue: Vec<(String, String, bool)>, mut last_name: Option<String>) {
        let mut res: Outcome = Ok(());
        while let Some((from, to, move_it)) = queue.first().cloned() {
            queue.remove(0);
            if move_it && from == to {
                continue;
            }
            if files::stat(&to).is_ok() {
                self.dialog = Some(Dialog::Conflict { from, to, move_it, rest: queue, last_name });
                self.refresh_both(None);
                return;
            }
            let r = if move_it {
                say(&from, files::rename(&from, &to))
            } else {
                trees::copy(&from, &to)
            };
            if let Err(e) = r {
                res = Err(e);
                break;
            }
            last_name = Some(String::from(file_name(&to)));
        }
        self.finish(res, last_name.as_deref());
    }

    fn paste(&mut self) {
        let text = windows::paste().unwrap_or_default();
        let dest = self.tab().folder.clone();
        if let Some(rest) = text.strip_prefix(COPY) {
            let queue: Vec<_> = rest
                .lines()
                .filter(|s| !s.is_empty())
                .map(|from| (String::from(from), trees::free_name(from, &dest), false))
                .collect();
            self.run_transfers(queue, None);
        } else if let Some(rest) = text.strip_prefix(CUT) {
            let queue: Vec<_> = rest
                .lines()
                .filter(|s| !s.is_empty())
                .map(|from| (String::from(from), join(&dest, file_name(from)), true))
                .collect();
            self.run_transfers(queue, None);
        } else {
            self.status = Err("Copy or cut a file first.".into());
        }
    }

    fn duplicate_selected(&mut self) {
        let paths = self.tab().selected_paths();
        if paths.is_empty() {
            return;
        }
        let dest = self.tab().folder.clone();
        let queue: Vec<_> = paths
            .iter()
            .map(|from| (from.clone(), trees::free_name(from, &dest), false))
            .collect();
        self.run_transfers(queue, None);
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
        let queue: Vec<_> = paths
            .iter()
            .map(|from| {
                let to = if move_it {
                    join(&dest, file_name(from))
                } else {
                    trees::free_name(from, &dest)
                };
                (from.clone(), to, move_it)
            })
            .collect();
        let n = queue.len();
        self.run_transfers(queue, None);
        if self.dialog.is_none() && self.status.is_ok() {
            let verb = if move_it { "Moved" } else { "Copied" };
            self.status = Ok(format!("{verb} {} to {dest}", count(n, "item")));
        }
    }

    fn move_to_trash(&mut self, paths: &[String]) {
        let res = paths.iter().try_for_each(|from| put_in_trash(from));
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
            if let Some(i) = known {
                origins.remove(i);
            }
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

    /// Runs a helper program that reports progress/outcome over `self.reports`.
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
            Err(_) => Err("Not enough memory to start this action.".into()),
        };
    }

    fn name_dialog(ui: &mut Ui, title: &str, field: &mut Field, ok: &str, note: Option<&str>) -> Option<Option<String>> {
        let h = if note.is_some() { 184 } else { 158 };
        let mut inside = ui.dialog(h, title);
        let row = inside.cut_bottom(34);
        let entered = ui.field(inside.cut_top(34), field);
        if let Some(msg) = note {
            inside.cut_top(6);
            ui.canvas.label(inside.cut_top(20), msg, Font::Small, ui.theme.amber);
        }
        let yes = ui.main_button(Rect::new(row.right() - 104, row.y, 104, row.h), ok, ui.theme.button);
        let no = ui.button(Rect::new(row.right() - 216, row.y, 104, row.h), "Cancel", true);
        if no || ui.key().is_some_and(|k| k.code == key::ESC) {
            return Some(None);
        }
        ((entered || yes) && !field.text.trim().is_empty()).then(|| Some(field.text.clone()))
    }

    fn answer_dialog(&mut self, ui: &mut Ui) {
        let Some(dialog) = &mut self.dialog else { return };
        enum Reply {
            Cancel,
            Text(String),
            Choice(usize),
        }
        let reply: Option<Reply> = match dialog {
            Dialog::NewFolder(f, note) => Self::name_dialog(ui, "New folder", f, "Create", note.as_deref())
                .map(|opt| opt.map_or(Reply::Cancel, Reply::Text)),
            Dialog::NewFile(f, note) => Self::name_dialog(ui, "New file", f, "Create", note.as_deref())
                .map(|opt| opt.map_or(Reply::Cancel, Reply::Text)),
            Dialog::Rename(from, f, note) => {
                let title = format!("Rename \"{}\"", file_name(from));
                Self::name_dialog(ui, &title, f, "Rename", note.as_deref())
                    .map(|opt| opt.map_or(Reply::Cancel, Reply::Text))
            }
            Dialog::TrashConfirm(paths) => {
                let q = if paths.len() == 1 {
                    format!("\"{}\" will move to Trash. You can restore it later.", file_name(&paths[0]))
                } else {
                    format!("{} items will move to Trash. You can restore them later.", paths.len())
                };
                ui.ask("Move to Trash?", &q, &["Cancel", "Move"], true).map(Reply::Choice)
            }
            Dialog::DeletePermanent(paths) => {
                let q = if paths.len() == 1 {
                    format!("\"{}\" will be removed and cannot be restored.", file_name(&paths[0]))
                } else {
                    format!("{} items will be removed and cannot be restored.", paths.len())
                };
                ui.ask("Delete permanently?", &q, &["Cancel", "Delete"], true).map(Reply::Choice)
            }
            Dialog::EmptyTrash => {
                ui.ask("Empty Trash?", "All items in Trash will be removed permanently.", &["Cancel", "Empty Trash"], true)
                    .map(Reply::Choice)
            }
            Dialog::Conflict { to, .. } => {
                let q = format!("\"{}\" already exists here. Keep both, or move the old one to the Trash?", file_name(to));
                ui.ask("Item already exists", &q, &["Cancel", "Replace", "Keep both"], false)
                    .map(Reply::Choice)
            }
            Dialog::Properties { name, path, kind, size_bytes, files_n, dirs_n, capped } => {
                let t = ui.theme;
                let mut inside = ui.dialog(276, "Info");
                let icon_kind = if kind == "Folder" { tab::FileKind::Dir } else { tab::FileKind::of_name(name) };
                let top = inside.cut_top(44);
                icons::draw_entry_icon(&mut ui.canvas, Rect::new(top.x, top.y + 4, 32, 32), icon_kind, 32, t);
                ui.canvas.label(Rect::new(top.x + 44, top.y + 2, (top.w - 44).max(0), 22), name, Font::Strong, t.text);
                ui.canvas.label(Rect::new(top.x + 44, top.y + 22, (top.w - 44).max(0), 18), kind, Font::Small, t.muted);
                inside.cut_top(8);
                ui.canvas.fill(Rect::new(inside.x, inside.y, inside.w, 1), t.line);
                inside.cut_top(8);
                let mut line = |lbl: &str, val: &str| {
                    let r = inside.cut_top(24);
                    ui.canvas.label(Rect::new(r.x, r.y, 84, r.h), lbl, Font::Small, t.muted);
                    ui.canvas.label(Rect::new(r.x + 88, r.y, (r.w - 88).max(0), r.h), val, Font::Small, t.text);
                };
                line("Location", path);
                let sz = format!("{}{}", ui::size(*size_bytes), if *capped { " or more" } else { "" });
                line("Size", &sz);
                if kind == "Folder" {
                    let contents = format!(
                        "{}, {}{}",
                        count(*files_n, "file"),
                        count(*dirs_n, "folder"),
                        if *capped { " or more" } else { "" }
                    );
                    line("Contains", &contents);
                }
                let btn_row = inside.cut_bottom(34);
                let ok = ui.main_button(Rect::new(btn_row.right() - 104, btn_row.y, 104, btn_row.h), "Done", t.button);
                let k = ui.key().map(|k| k.code);
                if ok || k == Some(key::ESC) || k == Some(key::ENTER) {
                    Some(Reply::Cancel)
                } else {
                    None
                }
            }
        };

        let Some(reply) = reply else { return };
        let Some(dialog) = self.dialog.take() else { return };

        match (dialog, reply) {
            (_, Reply::Cancel) | (Dialog::TrashConfirm(_) | Dialog::DeletePermanent(_) | Dialog::EmptyTrash | Dialog::Conflict { .. }, Reply::Choice(0)) => {}
            (Dialog::TrashConfirm(paths), Reply::Choice(_)) => self.move_to_trash(&paths),
            (Dialog::DeletePermanent(paths), Reply::Choice(_)) => {
                let mut res: Outcome = Ok(());
                for p in &paths {
                    if let Err(e) = trees::remove(p) {
                        res = Err(e);
                        break;
                    }
                }
                self.finish(res, None);
            }
            (Dialog::EmptyTrash, Reply::Choice(_)) => self.empty_trash(),
            (Dialog::Conflict { from, to, move_it, rest, last_name }, Reply::Choice(choice)) => {
                let dst_dir = parent(&to);
                let result = if choice == 2 {
                    // Keep both: choose a free name beside the existing item.
                    let alt = trees::free_name(&from, &dst_dir);
                    let r = if move_it {
                        say(&from, files::rename(&from, &alt))
                    } else {
                        trees::copy(&from, &alt)
                    };
                    r.map(|()| String::from(file_name(&alt)))
                } else {
                    // Neither may lie in the other: what is in the folder that goes would go, too.
                    let holds = |a: &str, b: &str| a == b || b.starts_with(&format!("{a}/"));
                    if holds(&from, &to) || holds(&to, &from) {
                        Err("One of them is inside the other. Nothing was replaced.".into())
                    } else {
                        // The old one goes to the Trash, from where it can be brought back.
                        put_in_trash(&to)
                            .and_then(|()| if move_it { move_to(&from, &to) } else { trees::copy(&from, &to) })
                            .map(|()| String::from(file_name(&to)))
                    }
                };
                match result {
                    Ok(made) => self.run_transfers(rest, Some(made)),
                    Err(e) => {
                        self.finish(Err(e), last_name.as_deref());
                    }
                }
            }
            (Dialog::Rename(from, field, _), Reply::Text(name)) => {
                if let Some(msg) = validate_name(&name) {
                    self.dialog = Some(Dialog::Rename(from, field, Some(msg)));
                    return;
                }
                let path = join(&parent(&from), &name);
                if from != path && files::stat(&path).is_ok() {
                    let msg = format!("\"{name}\" already exists. Choose another name.");
                    self.dialog = Some(Dialog::Rename(from, field, Some(msg)));
                    return;
                }
                let res = if from == path { Ok(()) } else { say(&from, files::rename(&from, &path)) };
                self.finish(res, Some(&name));
            }
            (Dialog::NewFolder(field, _), Reply::Text(name)) => {
                if let Some(msg) = validate_name(&name) {
                    self.dialog = Some(Dialog::NewFolder(field, Some(msg)));
                    return;
                }
                let path = join(&self.tab().folder, &name);
                if files::stat(&path).is_ok() {
                    let msg = format!("\"{name}\" already exists. Choose another name.");
                    self.dialog = Some(Dialog::NewFolder(field, Some(msg)));
                    return;
                }
                let res = say(&path, files::make_folder(&path));
                self.finish(res, Some(&name));
            }
            (Dialog::NewFile(field, _), Reply::Text(name)) => {
                if let Some(msg) = validate_name(&name) {
                    self.dialog = Some(Dialog::NewFile(field, Some(msg)));
                    return;
                }
                let path = join(&self.tab().folder, &name);
                if files::stat(&path).is_ok() {
                    let msg = format!("\"{name}\" already exists. Choose another name.");
                    self.dialog = Some(Dialog::NewFile(field, Some(msg)));
                    return;
                }
                let res = say(&path, files::create(&path));
                self.finish(res, Some(&name));
            }
            _ => {}
        }
    }

    fn rename(&mut self) {
        if self.tab().selected.len() == 1 {
            if let Some(path) = self.tab().current_path() {
                let field = Field::new(file_name(&path));
                self.dialog = Some(Dialog::Rename(path, field, None));
            }
        }
    }

    fn build_more_menu(&self) -> (Vec<MenuItem<'static>>, Vec<MenuAct>) {
        let mut items: Vec<MenuItem<'static>> = Vec::new();
        let mut acts: Vec<MenuAct> = Vec::new();
        let memo = &self.toolbar_memo;
        let tab = self.tab();
        let some = !tab.selected.is_empty();
        let one = tab.selected.len() == 1;
        let is_trash = tab.is_trash();
        let pinned = self.bookmarks.contains(&tab.folder);

        let mut push = |label: &'static str, icon: Option<&'static str>, enabled: bool, checked: bool, line: bool, act: MenuAct| {
            items.push(MenuItem { label, icon, enabled, checked, line });
            acts.push(act);
        };

        // Actions that did not fit in the toolbar at narrow widths.
        if memo.compact_nav {
            push("Forward  Alt+Right", Some("arrow-right"), !tab.forward.is_empty(), false, false, MenuAct::Tool(ToolAct::Forward));
            push("Up  Alt+Up", Some("arrow-up"), tab.folder != "/", false, false, MenuAct::Tool(ToolAct::Up));
        }
        if memo.compact_tools {
            let line = memo.compact_nav;
            if is_trash {
                push("Restore", Some("undo"), some, false, line, MenuAct::Tool(ToolAct::Restore));
                push("Delete permanently  Del", Some("trash"), some, false, false, MenuAct::Tool(ToolAct::Delete));
                push("Empty Trash", Some("trash"), !tab.items.is_empty(), false, false, MenuAct::Tool(ToolAct::EmptyTrash));
            } else {
                push("New folder  Ctrl+Shift+N", Some("new-folder"), true, false, line, MenuAct::Tool(ToolAct::NewFolder));
                push("New file", Some("new-file"), true, false, false, MenuAct::Tool(ToolAct::NewFile));
            }
            push("List view", Some("list"), true, self.view == ViewMode::List, true, MenuAct::Tool(ToolAct::View(ViewMode::List)));
            push("Grid view", Some("grid"), true, self.view == ViewMode::Grid, false, MenuAct::Tool(ToolAct::View(ViewMode::Grid)));
            push("Columns view", Some("columns"), true, self.view == ViewMode::Columns, false, MenuAct::Tool(ToolAct::View(ViewMode::Columns)));
        }

        // Selection and editing actions not already displayed as icons in the toolbar.
        let mut has_any = memo.compact_nav || memo.compact_tools;
        let line_before_sel = has_any;
        let mut added_sel = false;
        let not_shown = |a: ToolAct| !memo.shown_sel.contains(&a);

        if is_trash {
            if not_shown(ToolAct::EmptyTrash) && !memo.compact_tools {
                push("Empty Trash", Some("trash"), !tab.items.is_empty(), false, line_before_sel, MenuAct::Tool(ToolAct::EmptyTrash));
                added_sel = true;
                has_any = true;
            }
        } else {
            if some && not_shown(ToolAct::Rename) {
                push("Rename  F2", Some("rename"), one, false, line_before_sel && !added_sel, MenuAct::Tool(ToolAct::Rename));
                added_sel = true;
                has_any = true;
            }
            if some && not_shown(ToolAct::Copy) {
                push("Copy  Ctrl+C", Some("copy"), some, false, line_before_sel && !added_sel, MenuAct::Tool(ToolAct::Copy));
                added_sel = true;
                has_any = true;
            }
            if some && not_shown(ToolAct::Cut) {
                push("Cut  Ctrl+X", Some("cut"), some, false, line_before_sel && !added_sel, MenuAct::Tool(ToolAct::Cut));
                added_sel = true;
                has_any = true;
            }
            if not_shown(ToolAct::Paste) {
                push("Paste  Ctrl+V", Some("paste"), true, false, line_before_sel && !added_sel, MenuAct::Tool(ToolAct::Paste));
                added_sel = true;
                has_any = true;
            }
            if some && not_shown(ToolAct::Delete) {
                push("Move to Trash  Del", Some("trash"), some, false, line_before_sel && !added_sel, MenuAct::Tool(ToolAct::Delete));
                added_sel = true;
                has_any = true;
            }
            if some && not_shown(ToolAct::Compress) {
                push("Compress as zip", Some("archive"), self.helper.is_none(), false, line_before_sel && !added_sel, MenuAct::Tool(ToolAct::Compress));
                added_sel = true;
                has_any = true;
            }
            if some && env::link().is_some() && not_shown(ToolAct::Send) {
                push("Send", Some("send"), one && self.helper.is_none(), false, line_before_sel && !added_sel, MenuAct::Tool(ToolAct::Send));
                added_sel = true;
                has_any = true;
            }
            if some {
                push("Duplicate  Ctrl+Shift+D", Some("copy"), true, false, false, MenuAct::Duplicate);
                added_sel = true;
                has_any = true;
            }
            if self.split && some {
                push("Copy to other pane", Some("copy"), true, false, false, MenuAct::CopyAcross);
                push("Move to other pane", Some("cut"), true, false, false, MenuAct::MoveAcross);
                added_sel = true;
                has_any = true;
            }
        }
        if one {
            push("Info  Alt+Enter", Some("info"), true, false, line_before_sel && !added_sel, MenuAct::Properties);
            has_any = true;
        }

        // View & panel toggles not currently shown in the toolbar.
        let mut need_sep = has_any;
        if not_shown(ToolAct::Preview) {
            push("Preview pane  Ctrl+I", Some("info"), true, self.show_inspector, need_sep, MenuAct::Tool(ToolAct::Preview));
            need_sep = false;
            has_any = true;
        }
        if !memo.compact_tools && not_shown(ToolAct::Split) {
            push("Split view  F3", Some("split"), true, self.split, need_sep, MenuAct::Tool(ToolAct::Split));
            need_sep = false;
            has_any = true;
        }
        if not_shown(ToolAct::Hidden) {
            let icon = if self.order.hidden { "eye" } else { "eye-off" };
            push("Hidden files  Ctrl+H", Some(icon), true, self.order.hidden, need_sep, MenuAct::Tool(ToolAct::Hidden));
            need_sep = false;
            has_any = true;
        }
        if !memo.compact_tools {
            push("Sidebar  Ctrl+B", Some("sidebar"), true, self.show_sidebar, need_sep, MenuAct::Tool(ToolAct::Sidebar));
            has_any = true;
        }

        // Navigation and window actions.
        let pin_label = if pinned { "Unpin folder  Ctrl+D" } else { "Pin folder  Ctrl+D" };
        push("New tab  Ctrl+T", Some("plus"), true, false, has_any, MenuAct::NewTab);
        push(pin_label, Some("pin"), true, pinned, false, MenuAct::Tool(ToolAct::Pin));
        if self.search_open || !self.tab().search.is_empty() {
            push("Search subfolders", Some("search"), true, self.tab().search_recursive, false, MenuAct::ToggleRecursive);
        }
        push("Go to path  Ctrl+L", Some("open"), true, false, false, MenuAct::EditPath);
        push("Refresh  F5", Some("refresh"), true, false, false, MenuAct::Refresh);

        (items, acts)
    }

    fn run_menu_act(&mut self, act: MenuAct) {
        match act {
            MenuAct::Tool(t) => self.run_tool_act(t),
            MenuAct::NewTab => self.new_tab(None),
            MenuAct::Duplicate => self.duplicate_selected(),
            MenuAct::Properties => self.open_properties(),
            MenuAct::CopyAcross => self.copy_or_move_to_other(false),
            MenuAct::MoveAcross => self.copy_or_move_to_other(true),
            MenuAct::Refresh => self.refresh_both(None),
            MenuAct::EditPath => {
                self.editing_address = true;
                self.address_field = Field::new(&self.tab().folder);
            }
            MenuAct::ToggleRecursive => {
                self.tab_mut().search_recursive = !self.tab().search_recursive;
                self.rebuild_all();
            }
        }
    }

    fn run_tool_act(&mut self, act: ToolAct) {
        match act {
            ToolAct::Back => self.go_back(),
            ToolAct::Forward => self.go_forward(),
            ToolAct::Up => self.go_up(),
            ToolAct::Sidebar => self.show_sidebar = !self.show_sidebar,
            ToolAct::Places => self.places_open = !self.places_open,
            ToolAct::NewFolder => self.dialog = Some(Dialog::NewFolder(Field::new("New folder"), None)),
            ToolAct::NewFile => self.dialog = Some(Dialog::NewFile(Field::new("New file.txt"), None)),
            ToolAct::Rename => self.rename(),
            ToolAct::Copy => self.put_on_clipboard(COPY),
            ToolAct::Cut => self.put_on_clipboard(CUT),
            ToolAct::Paste => self.paste(),
            ToolAct::Delete => self.ask_delete(false),
            ToolAct::Compress => self.compress(),
            ToolAct::Send => self.send(),
            ToolAct::Preview => self.show_inspector = !self.show_inspector,
            ToolAct::Split => self.toggle_split(),
            ToolAct::Hidden => {
                self.order.hidden = !self.order.hidden;
                self.refresh_both(None);
            }
            ToolAct::Restore => self.restore_selected(),
            ToolAct::EmptyTrash => self.dialog = Some(Dialog::EmptyTrash),
            ToolAct::Pin => self.toggle_bookmark(),
            ToolAct::View(mode) => self.view = mode,
            ToolAct::Navigate(_) => {}
            ToolAct::EditAddress => {
                self.editing_address = true;
                self.address_field = Field::new(&self.tab().folder);
            }
            ToolAct::ToggleSearchStrip => {
                if self.search_open {
                    self.close_search();
                } else {
                    self.open_search();
                }
            }
            ToolAct::ToggleMore => self.more_open = !self.more_open,
        }
    }

    fn keyboard(&mut self, ui: &mut Ui, search_had_focus: bool, prev_search_empty: bool) {
        let Some(k) = ui.key() else { return };

        // Typing inside the editable path bar keeps all regular keys there.
        if self.editing_address {
            if k.code == key::ESC || (k.ctrl() && k.char.to_ascii_lowercase() == 'l') {
                self.editing_address = false;
            }
            return;
        }

        // `ui.search` leaves the key event in place: block every list action while search has focus.
        if search_had_focus {
            if k.ctrl() && k.char.to_ascii_lowercase() == 'l' {
                ui.focus_search(None);
                self.keep_search_focus = false;
                self.editing_address = true;
                self.address_field = Field::new(&self.tab().folder);
            } else if matches!(k.code, key::ENTER | key::DOWN) {
                ui.focus_search(None);
                self.keep_search_focus = false;
                if self.tab().cursor.is_none() && !self.tab().items.is_empty() {
                    self.tab_mut().select_only(Some(0));
                    self.update_status_summary();
                }
            } else if k.code == key::ESC && prev_search_empty {
                ui.focus_search(None);
                self.keep_search_focus = false;
                self.search_open = false;
            }
            return;
        }

        if k.code == key::ESC && (self.search_open || !self.tab().search.is_empty()) {
            self.close_search();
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
                (_, 'h') => return self.run_tool_act(ToolAct::Hidden),
                (_, 'd') if k.shift() => return self.duplicate_selected(),
                (_, 'd') => return self.toggle_bookmark(),
                (_, 'n') if k.shift() => {
                    self.dialog = Some(Dialog::NewFolder(Field::new("New folder"), None));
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

        // Navigation & action keys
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
            key::RIGHT if self.view == ViewMode::Grid => at.map_or(0, |i| i.saturating_add(1)),
            key::LEFT if self.view == ViewMode::Columns => return self.go_up(),
            key::RIGHT if self.view == ViewMode::Columns => {
                if self.tab().current().is_some_and(|v| v.entry.stat.kind == Kind::Dir) {
                    return self.open_selected();
                }
                return;
            }
            key::PAGE_UP => at.map_or(0, |i| i.saturating_sub(step)),
            key::PAGE_DOWN => at.map_or(last, |i| i.saturating_add(step)),
            key::HOME => 0,
            key::END => last,
            key::ENTER => return self.open_selected(),
            key::BACKSPACE => return self.go_up(),
            key::F2 => return self.rename(),
            F3 => return self.toggle_split(),
            F5 => return self.refresh_both(None),
            key::DELETE => return self.ask_delete(k.shift()),
            _ => {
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
        self.want_search_focus = true;
        self.keep_search_focus = true;
        self.editing_address = false;
        self.search_field = Field::holding(&self.tab().search, false);
    }

    fn close_search(&mut self) {
        self.tab_mut().search.clear();
        self.search_field = Field::default();
        self.search_open = false;
        self.want_search_focus = false;
        self.keep_search_focus = false;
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
        if let Some(empty_act) = hit.empty_act {
            match empty_act {
                EmptyAct::ClearSearch => self.close_search(),
                EmptyAct::GoHome => self.navigate_active("/Documents"),
                EmptyAct::NewFolder => self.run_tool_act(ToolAct::NewFolder),
            }
        }
        if hit.nothing || hit.clicked.is_some() {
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

fn validate_name(name: &str) -> Option<String> {
    if name.contains('/') || name == "." || name == ".." {
        Some(format!("\"{name}\" cannot be used as a file name."))
    } else {
        None
    }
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

/// Moves it to the Trash, and remembers where it was.
fn put_in_trash(from: &str) -> Outcome {
    if files::stat(TRASH_DIR).is_err() {
        say(TRASH_DIR, files::make_folder(TRASH_DIR))?;
    }
    let to = trees::free_name(from, TRASH_DIR);
    move_to(from, &to)?;
    let mut origins = origins();
    origins.push((file_name(&to).into(), from.into()));
    save_origins(&origins);
    Ok(())
}

fn move_to(from: &str, to: &str) -> Outcome {
    if files::stat(to).is_ok() {
        return Err(format!("{} already exists here.", file_name(to)));
    }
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
                let said: String = said
                    .strip_prefix(helper.name)
                    .and_then(|s| s.strip_prefix(": "))
                    .unwrap_or(said)
                    .into();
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

        // Open More menu runs before controls so clicks and keys never leak behind it.
        if self.more_open && self.dialog.is_none() {
            let (menu_items, menu_acts) = self.build_more_menu();
            let anchor = (self.toolbar_memo.more_r.right(), self.toolbar_memo.more_r.bottom() + 4);
            if let Some(pick) = ui.menu(anchor, &menu_items) {
                self.more_open = false;
                if let Some(idx) = pick {
                    if let Some(&act) = menu_acts.get(idx) {
                        self.run_menu_act(act);
                    }
                }
            }
        }

        let mut area = ui.area;

        // 1. Tab bar only when more than one tab is open (Finder-style calm single-tab look).
        if self.tabs.len() > 1 {
            let titles: Vec<String> = self.tabs.iter().map(Tab::title).collect();
            if let Some(act) = ui.tabs(&mut area, &titles, self.active_tab) {
                match act {
                    TabAction::Show(i) => self.switch_tab(i),
                    TabAction::Close(i) => self.close_tab(i),
                    TabAction::New => self.new_tab(None),
                }
            }
        }

        // 2. Single unified toolbar.
        let narrow = ui.area.w < WIDE;
        if narrow && self.split {
            self.toggle_split();
        }
        let cur_folder = self.tab().folder.clone();
        let prev_search_empty = self.search_field.text.trim().is_empty();
        let prev_search = self.search_field.text.clone();
        let tb_state = ToolbarState {
            folder: &cur_folder,
            can_back: !self.tab().back.is_empty(),
            can_forward: !self.tab().forward.is_empty(),
            can_up: cur_folder != "/",
            narrow,
            is_trash: self.tab().is_trash(),
            trash_non_empty: !self.tab().items.is_empty(),
            pinned: self.bookmarks.contains(&cur_folder),
            has_sel: !self.tab().selected.is_empty(),
            one_sel: self.tab().selected.len() == 1,
            busy_helper: self.helper.is_some(),
            has_link: env::link().is_some(),
            view: self.view,
            show_inspector: self.show_inspector,
            split: self.split,
            show_hidden: self.order.hidden,
            editing_address: self.editing_address,
            search_open: self.search_open || !self.tab().search.is_empty(),
            more_open: self.more_open,
            want_search_focus: self.want_search_focus,
            keep_search_focus: self.keep_search_focus,
            last_search_r: self.last_search_r,
        };
        let out = views::draw_toolbar(ui, &mut area, &tb_state, &mut self.address_field, &mut self.search_field);
        self.toolbar_memo = ToolbarMemo {
            more_r: out.more_r,
            shown_sel: out.shown_sel,
            compact_nav: out.compact_nav,
            compact_tools: out.compact_tools,
            inline_search: out.inline_search,
        };
        let mut search_r = out.search_r;
        let mut search_changed = out.search_changed;
        let mut search_had_focus = out.search_had_focus;
        if let Some(p) = out.navigate {
            self.navigate_active(&p);
        }
        if let Some(act) = out.act {
            self.run_tool_act(act);
        }

        // 3. Optional search strip (shown only while searching, or on narrow windows when toggled).
        let show_search_strip = self.search_open || !self.tab().search.is_empty();
        if show_search_strip {
            let rec = self.tab().search_recursive;
            let count_now = self.tab().items.len();
            let strip = views::draw_search_strip(
                ui,
                &mut area,
                out.inline_search,
                &mut self.search_field,
                rec,
                count_now,
                self.want_search_focus,
                self.keep_search_focus,
                self.last_search_r,
            );
            if !out.inline_search {
                search_r = strip.search_r;
                search_changed = strip.search_changed;
                search_had_focus = strip.search_had_focus;
            }
            if let Some(r) = strip.set_recursive {
                self.tab_mut().search_recursive = r;
                self.rebuild_all();
            }
        }

        if !search_r.is_empty() {
            self.last_search_r = search_r;
            self.keep_search_focus = ui.is_search_focused(search_r);
            self.want_search_focus = false;
        }

        // Sync live search typing (and keep the search strip visible when non-empty).
        if search_changed || self.search_field.text != prev_search {
            self.tab_mut().search = self.search_field.text.clone();
            if !self.search_field.text.is_empty() {
                self.search_open = true;
            }
            self.rebuild_all();
        }

        // 4. Quiet bottom status bar (protects lower rounded corners too).
        let status_r = area.cut_bottom(STATUS_H);

        if self.choose {
            let row = area.cut_bottom(48);
            ui.canvas.fill(row, ui.theme.sidebar);
            ui.canvas.fill(Rect::new(row.x, row.y, row.w, 1), ui.theme.line);
            let is_file = self.tab().current().is_some_and(|i| i.entry.stat.kind != Kind::Dir);
            let yes = Rect::new(row.right() - 104, row.y + 8, 92, 32);
            let no = Rect::new(yes.x - 100, yes.y, 92, 32);
            ui.canvas.label(
                Rect::new(row.x + 16, row.y, (no.x - row.x - 24).max(0), row.h),
                "Choose a file for the other app",
                Font::Ui,
                ui.theme.text,
            );
            let escape = ui.key().is_some_and(|k| k.code == key::ESC) && !search_had_focus && !self.editing_address;
            self.done |= ui.button(no, "Cancel", true) || escape;
            if is_file {
                if ui.main_button(yes, "Choose", ui.theme.button) {
                    self.open_selected();
                }
            } else {
                ui.button(yes, "Choose", false);
            }
        }

        // 5. Sidebar (auto-hidden on narrow widths).
        let use_sidebar = self.show_sidebar && !narrow;
        self.places_open &= narrow;
        let sidebar_w = if ui.area.w >= 1100 { SIDEBAR_WIDE_W } else { SIDEBAR_W };
        let sidebar_r = if use_sidebar {
            let r = Rect::new(area.x, area.y, sidebar_w, area.h);
            area.x += sidebar_w;
            area.w = (area.w - sidebar_w).max(0);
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

        // 6. Optional Inspector / Preview pane (Columns view includes it inline).
        let use_inspector = self.show_inspector && self.view != ViewMode::Columns && area.w >= 460;
        let inspector_r = if use_inspector {
            let base = if ui.area.w >= 1100 { INSPECTOR_WIDE_W } else { INSPECTOR_W };
            let w = base.min(area.w / 3);
            let r = Rect::new(area.right() - w, area.y, w, area.h);
            area.w = (area.w - w).max(0);
            Some(r)
        } else {
            None
        };

        // 7. File view area (single pane or dual-pane split).
        let mut open = false;
        let (order, view) = (self.order, self.view);
        if self.places_open {
            // Places fill the pane on narrow screens.
        } else if self.split {
            let half = area.w / 2;
            let left_r = Rect::new(area.x, area.y, (half - 1).max(0), area.h);
            let right_r = Rect::new(area.x + half, area.y, (area.w - half).max(0), area.h);
            ui.canvas.fill(Rect::new(area.x + half - 1, area.y, 1, area.h), ui.theme.line);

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
            let hit = match view {
                ViewMode::List => views::draw_list_view(ui, area, &mut self.tabs[self.active_tab], order, true),
                ViewMode::Grid => views::draw_grid_view(ui, area, &mut self.tabs[self.active_tab], true),
                ViewMode::Columns => views::draw_columns_view(ui, area, &mut self.tabs[self.active_tab], true),
            };
            open |= self.handle_view_hit(hit, ui);
        }

        if let Some(ir) = inspector_r {
            views::draw_inspector(ui, ir, self.tab());
        }

        // Only repeat free disk space in the status bar when the sidebar storage meter is hidden.
        let free_text = (!use_sidebar && self.total_bytes > 0)
            .then(|| format!("{} free", ui::size(self.total_bytes.saturating_sub(self.used_bytes))));
        views::draw_status_bar(ui, status_r, &self.status, free_text.as_deref());

        self.keyboard(ui, search_had_focus, prev_search_empty);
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
