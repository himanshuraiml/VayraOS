//! Per-tab state: path, entries, history, multi-selection, sorting and search.

use alloc::collections::BTreeSet;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use vayra_user::files::{self, file_name, join, Entry, Kind};
use vayra_user::pictures;
use vayra_user::trees::say;

pub const TRASH_DIR: &str = "/.Trash";
pub const MAX_HISTORY: usize = 64;
pub const MAX_SEARCH_DEPTH: usize = 6;
pub const MAX_SEARCH_RESULTS: usize = 200;
/// Entries looked at for one search, since it runs again with each letter.
pub const MAX_SEARCHED: usize = 3000;
pub const MAX_SIZE_WALK_ITEMS: usize = 500;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortBy {
    Name,
    Type,
    Size,
}

/// Which files are shown, and in what order. Folders come first.
#[derive(Clone, Copy)]
pub struct Order {
    pub hidden: bool,
    pub sort: SortBy,
    pub asc: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewMode {
    List,
    Grid,
    Columns,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileKind {
    Dir,
    Text,
    Pdf,
    Code,
    Audio,
    Film,
    Image,
    Archive,
    Config,
    Data,
}

impl FileKind {
    pub fn of(entry: &Entry) -> Self {
        if entry.stat.kind == Kind::Dir {
            return Self::Dir;
        }
        Self::of_name(&entry.name)
    }

    pub fn of_name(name: &str) -> Self {
        match extension_lower(name).as_str() {
            "pdf" => Self::Pdf,
            "txt" | "md" | "rtf" | "log" | "csv" | "doc" | "html" | "htm" => Self::Text,
            "rs" | "c" | "h" | "cpp" | "py" | "js" | "ts" | "sh" | "css" | "xml" | "asm" | "s" => {
                Self::Code
            }
            "wav" | "mp3" | "ogg" | "flac" | "opus" | "m4a" | "m4b" | "aac" | "mid" => Self::Audio,
            "webm" | "mkv" | "mp4" | "m4v" | "mov" => Self::Film,
            "png" | "jpg" | "jpeg" | "bmp" | "gif" | "svg" | "webp" | "ico" => Self::Image,
            "zip" | "tar" | "gz" | "xz" | "7z" | "rar" | "bz2" => Self::Archive,
            "toml" | "json" | "yaml" | "yml" | "ini" | "cfg" | "conf" => Self::Config,
            _ => Self::Data,
        }
    }

    pub fn color(self) -> u32 {
        match self {
            Self::Dir => 0x38_BDF8,
            Self::Text => 0x60_A5FA,
            Self::Pdf => 0xF8_7171,
            Self::Code => 0x81_8C_F8,
            Self::Audio => 0xFB_7185,
            Self::Film => 0xA7_8BFA,
            Self::Image => 0x2D_D4BF,
            Self::Archive => 0xFB_BF24,
            Self::Config => 0xFB_923C,
            Self::Data => 0x94_A3B8,
        }
    }
}

/// The folder that a file or folder is in.
pub fn parent(path: &str) -> String {
    files::full_path(&join(path, ".."))
}

/// For sorting: without capitals, and so that `n2` comes before `n10`.
fn sort_name(name: &str) -> String {
    let mut out = String::new();
    let mut rest = name;
    while let Some(c) = rest.chars().next() {
        let digits = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit()).len();
        if digits > 0 {
            out += &format!("{:0>20}", &rest[..digits]);
            rest = &rest[digits..];
        } else {
            out.extend(c.to_lowercase());
            rest = &rest[c.len_utf8()..];
        }
    }
    out
}

/// `3 files`
pub fn count(n: usize, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}

pub fn extension(name: &str) -> &str {
    match name.rfind('.') {
        Some(dot) if dot > 0 && dot + 1 < name.len() => &name[dot + 1..],
        _ => "",
    }
}

pub fn extension_lower(name: &str) -> String {
    extension(name).to_lowercase()
}

pub fn file_type_label(entry: &Entry) -> String {
    if entry.stat.kind == Kind::Dir {
        return "Folder".into();
    }
    let ext = extension_lower(&entry.name);
    if ext.is_empty() {
        "File".into()
    } else {
        format!("{} File", ext.to_ascii_uppercase())
    }
}

pub struct ViewEntry {
    pub entry: Entry,
    /// Full path (differs from `join(folder, name)` during recursive search).
    pub full_path: String,
    /// Display subtitle (relative path during recursive search).
    pub rel_dir: Option<String>,
    pub kind: FileKind,
}

#[derive(Default)]
pub struct PreviewData {
    pub path: String,
    pub is_dir: bool,
    pub total_size: u64,
    pub file_count: usize,
    pub dir_count: usize,
    pub lines: Vec<String>,
    pub truncated: bool,
    pub is_binary: bool,
}

pub struct Tab {
    pub folder: String,
    /// Raw directory entries from `files::list`.
    raw: Vec<Entry>,
    /// Filtered and sorted entries currently displayed.
    pub items: Vec<ViewEntry>,
    /// Parent folder entries for Miller Columns view.
    pub parent_items: Vec<Entry>,
    /// Selected indices into `items`.
    pub selected: BTreeSet<usize>,
    /// Primary (focused) index into `items`.
    pub cursor: Option<usize>,
    /// Range-selection anchor for Shift+Click.
    pub anchor: Option<usize>,
    /// Scroll offset (row index for list/cols, card index for grid).
    pub first: usize,
    /// Rows or items visible in last frame.
    pub visible: usize,
    /// Items per row: 1, except in grid view.
    pub grid_cols: usize,
    /// Navigation history.
    pub back: Vec<String>,
    pub forward: Vec<String>,
    /// Filter / search text.
    pub search: String,
    pub search_recursive: bool,
    /// Cached preview for currently selected item.
    pub preview: Option<PreviewData>,
}

impl Tab {
    pub fn new(start: &str) -> Self {
        Self {
            folder: start.into(),
            raw: Vec::new(),
            items: Vec::new(),
            parent_items: Vec::new(),
            selected: BTreeSet::new(),
            cursor: None,
            anchor: None,
            first: 0,
            visible: 1,
            grid_cols: 1,
            back: Vec::new(),
            forward: Vec::new(),
            search: String::new(),
            search_recursive: false,
            preview: None,
        }
    }

    pub fn title(&self) -> String {
        if !self.search.is_empty() {
            return format!("Search: {}", self.search);
        }
        if self.folder == "/" {
            "/".into()
        } else if self.folder == TRASH_DIR {
            "Trash".into()
        } else {
            file_name(&self.folder).into()
        }
    }

    pub fn is_trash(&self) -> bool {
        self.folder == TRASH_DIR || self.folder.starts_with("/.Trash/")
    }

    pub fn current(&self) -> Option<&ViewEntry> {
        self.items.get(self.cursor?)
    }

    pub fn current_path(&self) -> Option<String> {
        Some(self.current()?.full_path.clone())
    }

    pub fn selected_paths(&self) -> Vec<String> {
        self.selected.iter().filter_map(|&i| self.items.get(i)).map(|v| v.full_path.clone()).collect()
    }

    pub fn selected_size(&self) -> u64 {
        self.selected
            .iter()
            .filter_map(|&i| self.items.get(i))
            .filter(|v| v.entry.stat.kind == Kind::File)
            .fold(0u64, |sum, v| sum.saturating_add(v.entry.stat.size))
    }

    pub fn select_only(&mut self, index: Option<usize>) {
        self.selected.clear();
        if let Some(i) = index {
            if i < self.items.len() {
                self.selected.insert(i);
                self.cursor = Some(i);
                self.anchor = Some(i);
                self.refresh_preview();
                return;
            }
        }
        self.cursor = None;
        self.anchor = None;
        self.preview = None;
    }

    pub fn toggle_select(&mut self, index: usize) {
        if index >= self.items.len() {
            return;
        }
        if !self.selected.remove(&index) {
            self.selected.insert(index);
            self.cursor = Some(index);
        } else if self.cursor == Some(index) {
            // Nothing may happen to a file that is not selected any more.
            self.cursor = self.selected.last().copied();
        }
        self.anchor = Some(index);
        self.refresh_preview();
    }

    pub fn select_range(&mut self, index: usize) {
        if index >= self.items.len() {
            return;
        }
        let anchor = self.anchor.unwrap_or(index).min(self.items.len() - 1);
        let (lo, hi) = if anchor <= index { (anchor, index) } else { (index, anchor) };
        self.selected.clear();
        for i in lo..=hi {
            self.selected.insert(i);
        }
        self.cursor = Some(index);
        self.refresh_preview();
    }

    pub fn select_all(&mut self) {
        self.selected = (0..self.items.len()).collect();
        if !self.items.is_empty() && self.cursor.is_none() {
            self.cursor = Some(0);
            self.anchor = Some(0);
        }
        self.refresh_preview();
    }

    pub fn navigate(&mut self, path: &str, push_history: bool, order: Order) -> Result<(), String> {
        let target = files::full_path(path);
        let entries = say(&target, files::list(&target))?;
        if push_history && !self.folder.is_empty() && self.folder != target {
            if self.back.len() >= MAX_HISTORY {
                self.back.remove(0);
            }
            self.back.push(self.folder.clone());
            self.forward.clear();
        }
        self.folder = target;
        self.raw = entries;
        self.search.clear();
        self.first = 0;
        self.selected.clear();
        self.cursor = None;
        self.anchor = None;
        self.preview = None;
        self.load_parent(order);
        self.rebuild(order);
        Ok(())
    }

    pub fn go_back(&mut self, order: Order) -> Option<Result<(), String>> {
        let prev = self.back.pop()?;
        let cur = self.folder.clone();
        match self.navigate(&prev, false, order) {
            Ok(()) => {
                self.forward.push(cur);
                Some(Ok(()))
            }
            Err(e) => {
                self.back.push(prev);
                Some(Err(e))
            }
        }
    }

    pub fn go_forward(&mut self, order: Order) -> Option<Result<(), String>> {
        let next = self.forward.pop()?;
        let cur = self.folder.clone();
        match self.navigate(&next, false, order) {
            Ok(()) => {
                self.back.push(cur);
                Some(Ok(()))
            }
            Err(e) => {
                self.forward.push(next);
                Some(Err(e))
            }
        }
    }

    pub fn refresh(&mut self, select_name: Option<&str>, order: Order) {
        let before = self.cursor;
        match files::list(&self.folder) {
            Ok(entries) => {
                self.raw = entries;
                self.load_parent(order);
            }
            Err(_) => {
                // It was moved or deleted: the nearest folder that is still there.
                while self.folder != "/" {
                    let parent = parent(&self.folder);
                    if self.navigate(&parent, false, order).is_ok() {
                        return;
                    }
                    self.folder = parent;
                }
                return;
            }
        }
        self.rebuild(order);
        let named = select_name.and_then(|name| self.items.iter().position(|v| v.entry.name == name));
        if named.is_some() {
            self.select_only(named);
        } else if self.selected.is_empty() && before.is_some() {
            // If it is gone, the one that took its place.
            self.select_only(before.and_then(|i| Some(i.min(self.items.len().checked_sub(1)?))));
        }
        if let Some(i) = self.cursor {
            self.reveal(i);
        }
        // The file may have changed.
        self.preview = None;
        self.refresh_preview();
    }

    pub fn load_parent(&mut self, order: Order) {
        self.parent_items.clear();
        if self.folder != "/" {
            let mut list = files::list(&parent(&self.folder)).unwrap_or_default();
            let here = file_name(&self.folder);
            list.retain(|e| order.hidden || !e.name.starts_with('.') || e.name == here);
            list.sort_by_key(|e| (e.stat.kind != Kind::Dir, sort_name(&e.name)));
            self.parent_items = list;
        }
    }

    /// What is selected stays selected, wherever it is now.
    pub fn rebuild(&mut self, order: Order) {
        let query = self.search.trim().to_lowercase();
        let mut items: Vec<ViewEntry> = Vec::new();
        let selected = self.selected_paths();
        let path_of = |i: Option<usize>| Some(self.items.get(i?)?.full_path.clone());
        let (cursor, anchor) = (path_of(self.cursor), path_of(self.anchor));

        if !query.is_empty() && self.search_recursive {
            search_dir(
                &self.folder,
                &self.folder,
                &query,
                order.hidden,
                0,
                &mut 0,
                &mut items,
            );
        } else {
            for e in &self.raw {
                if !order.hidden && e.name.starts_with('.') {
                    continue;
                }
                if !query.is_empty() && !e.name.to_lowercase().contains(&query) {
                    continue;
                }
                let full_path = join(&self.folder, &e.name);
                let kind = FileKind::of(e);
                items.push(ViewEntry {
                    entry: e.clone(),
                    full_path,
                    rel_dir: None,
                    kind,
                });
            }
        }

        items.sort_by(|a, b| {
            let is_file = |v: &ViewEntry| v.entry.stat.kind != Kind::Dir;
            if is_file(a) != is_file(b) {
                return is_file(a).cmp(&is_file(b));
            }
            let ord = match order.sort {
                SortBy::Name => sort_name(&a.entry.name).cmp(&sort_name(&b.entry.name)),
                SortBy::Type => {
                    let ta = extension_lower(&a.entry.name);
                    let tb = extension_lower(&b.entry.name);
                    ta.cmp(&tb)
                        .then_with(|| sort_name(&a.entry.name).cmp(&sort_name(&b.entry.name)))
                }
                SortBy::Size => a
                    .entry
                    .stat
                    .size
                    .cmp(&b.entry.stat.size)
                    .then_with(|| sort_name(&a.entry.name).cmp(&sort_name(&b.entry.name))),
            };
            if order.asc { ord } else { ord.reverse() }
        });

        self.items = items;
        let place = |path: &String| self.items.iter().position(|v| v.full_path == *path);
        self.selected = selected.iter().filter_map(place).collect();
        self.cursor = cursor.as_ref().and_then(place);
        self.anchor = anchor.as_ref().and_then(place);
        self.refresh_preview();
    }

    pub fn reveal(&mut self, index: usize) {
        let cols = self.grid_cols.max(1);
        let rows = (self.visible / cols).max(1);
        self.first = vayra_user::ui::scroll_to(self.first / cols, rows, index / cols) * cols;
    }

    pub fn refresh_preview(&mut self) {
        let Some(item) = self.current() else {
            self.preview = None;
            return;
        };
        let path = item.full_path.clone();
        if self.preview.as_ref().is_some_and(|p| p.path == path) {
            return;
        }
        let is_dir = item.entry.stat.kind == Kind::Dir;
        if is_dir {
            let mut file_count = 0usize;
            let mut dir_count = 0usize;
            let mut total_size = 0u64;
            let mut lines = Vec::new();
            if let Ok(entries) = files::list(&path) {
                for e in &entries {
                    if e.stat.kind == Kind::Dir {
                        dir_count = dir_count.saturating_add(1);
                    } else {
                        file_count = file_count.saturating_add(1);
                        total_size = total_size.saturating_add(e.stat.size);
                    }
                    if lines.len() < 12 {
                        let suffix = if e.stat.kind == Kind::Dir { "/" } else { "" };
                        lines.push(format!("{}{suffix}", e.name));
                    }
                }
            }
            self.preview = Some(PreviewData {
                path,
                is_dir: true,
                total_size,
                file_count,
                dir_count,
                truncated: file_count.saturating_add(dir_count) > lines.len(),
                lines,
                is_binary: false,
            });
            return;
        }

        let size = item.entry.stat.size;
        let is_img = pictures::is_picture(&item.entry.name);
        let data = files::read(&path, 0).unwrap_or_default();
        let is_binary = data.iter().take(512).any(|&b| b == 0);
        let mut lines = Vec::new();
        let mut truncated = size > data.len() as u64;
        if !is_binary && !is_img && !data.is_empty() {
            let text = String::from_utf8_lossy(&data);
            for line in text.lines() {
                if lines.len() >= 24 {
                    truncated = true;
                    break;
                }
                let clipped: String = line.chars().take(60).collect();
                lines.push(clipped);
            }
        }
        self.preview = Some(PreviewData {
            path,
            is_dir: false,
            total_size: size,
            file_count: 1,
            dir_count: 0,
            lines,
            truncated,
            is_binary,
        });
    }
}

fn search_dir(
    root: &str,
    dir: &str,
    query: &str,
    show_hidden: bool,
    depth: usize,
    seen: &mut usize,
    out: &mut Vec<ViewEntry>,
) {
    if depth > MAX_SEARCH_DEPTH || out.len() >= MAX_SEARCH_RESULTS {
        return;
    }
    let Ok(entries) = files::list(dir) else { return };
    for e in entries {
        *seen = seen.saturating_add(1);
        if out.len() >= MAX_SEARCH_RESULTS || *seen > MAX_SEARCHED {
            return;
        }
        if !show_hidden && e.name.starts_with('.') {
            continue;
        }
        let full = join(dir, &e.name);
        if e.name.to_lowercase().contains(query) {
            let rel = if dir == root {
                None
            } else {
                Some(
                    dir.strip_prefix(root)
                        .unwrap_or(dir)
                        .trim_start_matches('/')
                        .into(),
                )
            };
            let kind = FileKind::of(&e);
            out.push(ViewEntry {
                entry: e.clone(),
                full_path: full.clone(),
                rel_dir: rel,
                kind,
            });
        }
        if e.stat.kind == Kind::Dir {
            search_dir(root, &full, query, show_hidden, depth + 1, seen, out);
        }
    }
}

/// Computes total size and item count of a path (bounded to keep UI responsive).
pub fn measure_path(path: &str) -> (u64, usize, usize, bool) {
    let mut size = 0u64;
    let mut files_n = 0usize;
    let mut dirs_n = 0usize;
    let mut capped = false;
    let mut stack = alloc::vec![String::from(path)];
    while let Some(cur) = stack.pop() {
        if files_n.saturating_add(dirs_n) >= MAX_SIZE_WALK_ITEMS {
            capped = true;
            break;
        }
        let Ok(st) = files::stat(&cur) else { continue };
        if st.kind == Kind::File {
            size = size.saturating_add(st.size);
            files_n = files_n.saturating_add(1);
        } else {
            dirs_n = dirs_n.saturating_add((cur != path) as usize);
            if let Ok(list) = files::list(&cur) {
                for e in list {
                    stack.push(join(&cur, &e.name));
                }
            }
        }
    }
    (size, files_n, dirs_n, capped)
}
