//! Rendering and hit-testing helpers for toolbar, search strip, sidebar, views, inspector and status bar.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use vayra_user::archives::Format;
use vayra_user::files::{file_name, join, Kind};
use vayra_user::gfx::{Font, Rect, MONO_H};
use vayra_user::pictures;
use vayra_user::ui::{self, Event, Field, Ui};

use crate::icons;
use crate::tab::{count, file_type_label, parent, FileKind, Order, SortBy, Tab, ViewMode, TRASH_DIR};

pub const TOOLBAR_H: i32 = 46;
pub const SEARCH_BAR_H: i32 = 36;
pub const HEADER_H: i32 = 28;
pub const ROW_H: i32 = 32;
pub const SIDEBAR_W: i32 = 184;
pub const SIDEBAR_WIDE_W: i32 = 208;
pub const INSPECTOR_W: i32 = 240;
pub const INSPECTOR_WIDE_W: i32 = 264;
pub const STATUS_H: i32 = 24;

const BTN: i32 = 32;
const GAP: i32 = 4;
const PAD: i32 = 8;
const DIV_W: i32 = 13;
const VIEWS_W: i32 = 94;

/// Actions that appear in the toolbar and/or the More menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolAct {
    Back,
    Forward,
    Up,
    Sidebar,
    Places,
    NewFolder,
    NewFile,
    Rename,
    Copy,
    Cut,
    Paste,
    Delete,
    Compress,
    Send,
    Preview,
    Split,
    Hidden,
    Restore,
    EmptyTrash,
    Pin,
    View(ViewMode),
    Navigate(usize), // Marker only; actual path carried in ToolbarOut.
    EditAddress,
    ToggleSearchStrip,
    ToggleMore,
}

/// What happened in the unified toolbar this frame.
pub struct ToolbarOut {
    pub act: Option<ToolAct>,
    pub navigate: Option<String>,
    /// Where the inline search field was drawn (empty on narrow windows).
    pub search_r: Rect,
    pub search_changed: bool,
    pub search_had_focus: bool,
    /// Anchor rect for the More menu.
    pub more_r: Rect,
    /// Selection action icons that fit in the toolbar (hidden from More menu to avoid duplicates).
    pub shown_sel: Vec<ToolAct>,
    /// Whether Back/Forward/Up/Views/NewFolder/NewFile overflowed into More.
    pub compact_nav: bool,
    pub compact_tools: bool,
    pub inline_search: bool,
}

/// Inputs for [`draw_toolbar`].
pub struct ToolbarState<'a> {
    pub folder: &'a str,
    pub can_back: bool,
    pub can_forward: bool,
    pub can_up: bool,
    pub narrow: bool,
    pub is_trash: bool,
    pub trash_non_empty: bool,
    pub pinned: bool,
    pub has_sel: bool,
    pub one_sel: bool,
    pub busy_helper: bool,
    pub has_link: bool,
    pub view: ViewMode,
    pub show_inspector: bool,
    pub split: bool,
    pub show_hidden: bool,
    pub editing_address: bool,
    pub search_open: bool,
    pub more_open: bool,
    pub want_search_focus: bool,
    pub keep_search_focus: bool,
    pub last_search_r: Rect,
}

/// Draws the single 46 px toolbar: nav icons, breadcrumb pill (or editable path),
/// inline search, selection action icons (when something is selected), view picker,
/// new folder / new file, and More menu button.
pub fn draw_toolbar(
    ui: &mut Ui,
    area: &mut Rect,
    state: &ToolbarState<'_>,
    address_field: &mut Field,
    search_field: &mut Field,
) -> ToolbarOut {
    let t = ui.theme;
    let bar = area.cut_top(TOOLBAR_H);
    ui.canvas.fill(bar, t.window);
    ui.canvas.fill(Rect::new(bar.x, bar.bottom() - 1, bar.w, 1), t.line);

    let y = bar.y + (TOOLBAR_H - BTN) / 2;
    let mut act = None;
    let mut navigate = None;
    let mut shown_sel = Vec::new();

    // Very narrow windows (< 380 px) drop Forward and Up into the More menu so the folder name stays readable.
    let compact_nav = bar.w < 380;
    let compact_tools = state.narrow;
    let inline_search = !state.narrow;

    // 1. Left navigation icons.
    let mut lx = bar.x + PAD;
    if state.narrow {
        let r = Rect::new(lx, y, BTN, BTN);
        if ui.icon_button(r, "sidebar", "Places", true, false) {
            act = Some(ToolAct::Places);
        }
        lx += BTN + GAP;
    }
    let back_r = Rect::new(lx, y, BTN, BTN);
    if ui.icon_button(back_r, "arrow-left", "Back  Alt+Left", state.can_back, false) {
        act = Some(ToolAct::Back);
    }
    lx += BTN + GAP;
    if !compact_nav {
        let fwd_r = Rect::new(lx, y, BTN, BTN);
        if ui.icon_button(fwd_r, "arrow-right", "Forward  Alt+Right", state.can_forward, false) {
            act = Some(ToolAct::Forward);
        }
        lx += BTN + GAP;
        let up_r = Rect::new(lx, y, BTN, BTN);
        if ui.icon_button(up_r, "arrow-up", "Up  Alt+Up", state.can_up, false) {
            act = Some(ToolAct::Up);
        }
        lx += BTN + GAP;
    }
    lx += 4; // Extra breathing room before breadcrumbs.

    // 2. Right pinned controls: More, New folder/file (or Trash Restore/Delete), Views.
    let mut rx = bar.right() - PAD;
    let more_r = Rect::new(rx - BTN, y, BTN, BTN);
    if ui.icon_button(more_r, "more", "More actions", true, state.more_open) {
        act = Some(ToolAct::ToggleMore);
    }
    rx = more_r.x - GAP;

    if !compact_tools {
        if state.is_trash {
            // Keep Views aligned with normal folders by placing Delete and Restore here.
            let del_r = Rect::new(rx - BTN, y, BTN, BTN);
            if ui.icon_button(del_r, "trash", "Delete permanently  Del", state.has_sel, false) {
                act = Some(ToolAct::Delete);
            }
            shown_sel.push(ToolAct::Delete);
            rx = del_r.x - GAP;

            let res_r = Rect::new(rx - BTN, y, BTN, BTN);
            if ui.icon_button(res_r, "undo", "Restore", state.has_sel, false) {
                act = Some(ToolAct::Restore);
            }
            shown_sel.push(ToolAct::Restore);
            rx = res_r.x;
        } else {
            let nf_r = Rect::new(rx - BTN, y, BTN, BTN);
            if ui.icon_button(nf_r, "new-file", "New file", true, false) {
                act = Some(ToolAct::NewFile);
            }
            rx = nf_r.x - GAP;

            let nd_r = Rect::new(rx - BTN, y, BTN, BTN);
            if ui.icon_button(nd_r, "new-folder", "New folder  Ctrl+Shift+N", true, false) {
                act = Some(ToolAct::NewFolder);
            }
            rx = nd_r.x;
        }

        // Divider between create/trash actions and view switcher.
        rx -= DIV_W;
        ui.canvas.fill(Rect::new(rx + DIV_W / 2, bar.y + (TOOLBAR_H - 20) / 2, 1, 20), t.line);

        // View choice icons in a soft segmented track.
        let views_r = Rect::new(rx - VIEWS_W, y, VIEWS_W, BTN);
        draw_view_picker(ui, views_r, state.view, &mut act);
        rx = views_r.x - GAP;

        // In Trash, show an Empty Trash button when there is room.
        if state.is_trash && state.trash_non_empty && bar.w >= 680 {
            let label = "Empty Trash";
            let bw = Font::Ui.width(label) + 20;
            rx -= DIV_W;
            ui.canvas.fill(Rect::new(rx + DIV_W / 2, bar.y + (TOOLBAR_H - 20) / 2, 1, 20), t.line);
            let er = Rect::new(rx - bw, y, bw, BTN);
            if ui.button(er, label, true) {
                act = Some(ToolAct::EmptyTrash);
            }
            shown_sel.push(ToolAct::EmptyTrash);
            rx = er.x - GAP;
        }
    } else {
        // Narrow: show a Search toggle button right next to More.
        let sr = Rect::new(rx - BTN, y, BTN, BTN);
        if ui.icon_button(sr, "search", "Search  Ctrl+F", true, state.search_open) {
            act = Some(ToolAct::ToggleSearchStrip);
        }
        rx = sr.x - GAP;
    }

    // 3. Selection action icons (normal folders only; Trash already shows Restore/Delete).
    let search_w = if bar.w >= 1100 { 200 } else { 136 };
    let min_crumbs_w = 156;
    if !compact_tools && !state.is_trash && state.has_sel {
        let mut candidates: Vec<(ToolAct, &'static str, &'static str, bool, bool)> = Vec::new();
        candidates.push((ToolAct::Rename, "rename", "Rename  F2", state.one_sel, false));
        candidates.push((ToolAct::Copy, "copy", "Copy  Ctrl+C", state.has_sel, false));
        candidates.push((ToolAct::Cut, "cut", "Cut  Ctrl+X", state.has_sel, false));
        candidates.push((ToolAct::Delete, "trash", "Move to Trash  Del", state.has_sel, false));
        candidates.push((ToolAct::Compress, "archive", "Compress as zip", state.has_sel && !state.busy_helper, false));
        if state.has_link {
            candidates.push((ToolAct::Send, "send", "Send", state.one_sel && !state.busy_helper, false));
        }
        candidates.push((ToolAct::Paste, "paste", "Paste  Ctrl+V", true, false));
        candidates.push((ToolAct::Preview, "info", "Preview  Ctrl+I", true, state.show_inspector));
        candidates.push((ToolAct::Split, "split", "Split view  F3", true, state.split));
        let hidden_icon = if state.show_hidden { "eye" } else { "eye-off" };
        candidates.push((ToolAct::Hidden, hidden_icon, "Hidden files  Ctrl+H", true, state.show_hidden));

        let avail_for_sel = rx - DIV_W - (lx + min_crumbs_w + 8 + search_w + 8);
        let max_icons = if avail_for_sel >= BTN {
            ((avail_for_sel + GAP) / (BTN + GAP)).max(0) as usize
        } else {
            0
        };
        let count_fit = max_icons.min(candidates.len());
        if count_fit > 0 {
            rx -= DIV_W;
            ui.canvas.fill(Rect::new(rx + DIV_W / 2, bar.y + (TOOLBAR_H - 20) / 2, 1, 20), t.line);
            let group_w = count_fit as i32 * BTN + (count_fit as i32 - 1) * GAP;
            let mut sx = rx - group_w;
            for (kind, icon, tip, enabled, on) in candidates.into_iter().take(count_fit) {
                let r = Rect::new(sx, y, BTN, BTN);
                if ui.icon_button(r, icon, tip, enabled, on) {
                    act = Some(kind);
                }
                shown_sel.push(kind);
                sx += BTN + GAP;
            }
            rx = rx - group_w - GAP;
        }
    }

    // 4. Inline search pill (wide windows).
    let mut search_r = Rect::default();
    let mut search_changed = false;
    let mut search_had_focus = false;
    if inline_search {
        let sw = search_w.min((rx - lx - 96).max(80));
        search_r = Rect::new(rx - sw, y, sw, BTN);
        if state.want_search_focus || (state.keep_search_focus && search_r != state.last_search_r) {
            ui.focus_search(Some(search_r));
        }
        search_had_focus = ui.is_search_focused(search_r) || state.want_search_focus;
        search_changed = ui.search(search_r, search_field, "Search");
        rx = search_r.x - 8;
    }

    // 5. Soft rounded breadcrumb field (or inline path editor).
    let mid_r = Rect::new(lx, y, (rx - lx - 4).max(40), BTN);
    if state.editing_address {
        if ui.field(mid_r, address_field) {
            navigate = Some(address_field.text.clone());
        }
    } else if let Some(hit) = draw_breadcrumbs(ui, mid_r, state.folder, state.pinned, !state.narrow) {
        match hit {
            CrumbHit::Navigate(p) => navigate = Some(p),
            CrumbHit::Pin => act = Some(ToolAct::Pin),
            CrumbHit::Edit => act = Some(ToolAct::EditAddress),
        }
    }

    ToolbarOut {
        act,
        navigate,
        search_r,
        search_changed,
        search_had_focus,
        more_r,
        shown_sel,
        compact_nav,
        compact_tools,
        inline_search,
    }
}

fn draw_view_picker(ui: &mut Ui, r: Rect, current: ViewMode, act: &mut Option<ToolAct>) {
    let t = ui.theme;
    let track = if t.is_light() { t.card } else { t.sidebar };
    ui.canvas.round(r, 8, track);
    let inner = r.inset(2);
    let modes = [
        (ViewMode::List, "list", "List view"),
        (ViewMode::Grid, "grid", "Grid view"),
        (ViewMode::Columns, "columns", "Columns view"),
    ];
    let seg_w = (inner.w - 4) / 3;
    for (i, (mode, icon, tip)) in modes.iter().enumerate() {
        let seg = Rect::new(inner.x + i as i32 * (seg_w + 2), inner.y, seg_w, inner.h);
        if ui.icon_button(seg, icon, tip, true, current == *mode) {
            *act = Some(ToolAct::View(*mode));
        }
    }
}

enum CrumbHit {
    Navigate(String),
    Pin,
    Edit,
}

fn draw_breadcrumbs(ui: &mut Ui, r: Rect, folder: &str, pinned: bool, show_pin: bool) -> Option<CrumbHit> {
    let t = ui.theme;
    ui.canvas.round(r, 8, t.card);

    let mut hit = None;
    let mut clicked_part = false;
    let pin_room = if show_pin && r.w >= 140 { 30 } else { 0 };
    if pin_room > 0 {
        let pin_r = Rect::new(r.right() - pin_room, r.y + 3, 26, r.h - 6);
        let tip = if pinned { "Unpin folder  Ctrl+D" } else { "Pin folder  Ctrl+D" };
        if ui.icon_button(pin_r, "pin", tip, true, pinned) {
            hit = Some(CrumbHit::Pin);
            clicked_part = true;
        }
    }

    let right_limit = r.right() - pin_room - 6;
    let parts: Vec<&str> = folder.split('/').filter(|p| !p.is_empty()).collect();
    let clip = ui.canvas.set_clip(Rect::new(r.x + 2, r.y, (right_limit - r.x - 2).max(0), r.h).intersect(ui.canvas.clip()));

    // Compute how many leading segments to skip so the last segment always fits cleanly.
    let mut start = 0;
    let root_w = 24;
    let sep_w = 14;
    let measure = |from: usize| -> i32 {
        let mut w = root_w;
        if from > 0 {
            w += sep_w + Font::Ui.width("...") + 8;
        }
        for (idx, part) in parts.iter().enumerate().skip(from) {
            let font = if idx + 1 == parts.len() { Font::Strong } else { Font::Ui };
            w += sep_w + font.width(part) + 12;
        }
        w
    };
    let avail = (right_limit - (r.x + 6)).max(40);
    while start < parts.len().saturating_sub(1) && measure(start) > avail {
        start += 1;
    }

    let mut bx = r.x + 6;
    // Root button with storage icon (or `/` when inside root).
    let root_r = Rect::new(bx, r.y + 4, root_w, r.h - 8);
    let root_over = ui.is_over(root_r);
    if root_over {
        ui.canvas.round(root_r, 6, t.hover);
    }
    let root_color = if parts.is_empty() || root_over { t.text } else { t.muted };
    ui.canvas.symbol(Rect::new(root_r.x + 4, root_r.y + (root_r.h - 15) / 2, 15, 15), "storage", root_color, root_color);
    if ui.pressed(root_r).is_some() {
        hit = Some(CrumbHit::Navigate("/".into()));
        clicked_part = true;
    }
    bx += root_w;

    if start > 0 {
        let sep_r = Rect::new(bx, r.y + (r.h - 12) / 2, 12, 12);
        ui.canvas.symbol(sep_r, "chevron-right", t.muted, t.muted);
        bx += sep_w;
        let ell_w = Font::Ui.width("...") + 8;
        let ell_r = Rect::new(bx, r.y + 4, ell_w, r.h - 8);
        let over = ui.is_over(ell_r);
        if over {
            ui.canvas.round(ell_r, 6, t.hover);
        }
        ui.canvas.centered(ell_r, "...", Font::Ui, if over { t.text } else { t.muted });
        if ui.pressed(ell_r).is_some() {
            let parent_path = format!("/{}", parts[..start].join("/"));
            hit = Some(CrumbHit::Navigate(parent_path));
            clicked_part = true;
        }
        bx += ell_w;
    }

    let mut built = String::from("/");
    for (i, part) in parts.iter().enumerate() {
        built = join(&built, part);
        if i < start {
            continue;
        }
        let sep_r = Rect::new(bx, r.y + (r.h - 12) / 2, 12, 12);
        ui.canvas.symbol(sep_r, "chevron-right", t.muted, t.muted);
        bx += sep_w;

        let is_last = i + 1 == parts.len();
        let font = if is_last { Font::Strong } else { Font::Ui };
        let pw = (font.width(part) + 12).min((right_limit - bx).max(20));
        let pr = Rect::new(bx, r.y + 4, pw, r.h - 8);
        let over = ui.is_over(pr);
        if over && !is_last {
            ui.canvas.round(pr, 6, t.hover);
        }
        let color = if is_last || over { t.text } else { t.muted };
        ui.canvas.label(Rect::new(pr.x + 6, pr.y, (pr.w - 12).max(0), pr.h), part, font, color);
        if ui.pressed(pr).is_some() && !is_last {
            hit = Some(CrumbHit::Navigate(built.clone()));
            clicked_part = true;
        }
        bx += pw;
    }

    ui.canvas.set_clip(clip);

    // Clicking empty space inside the pill edits the path directly.
    if !clicked_part && ui.pressed(r).is_some() {
        hit = Some(CrumbHit::Edit);
    }
    hit
}

/// Optional slim strip below the toolbar when searching: hosts the search field on narrow
/// windows, a quiet match count, and the "This folder" / "Subfolders" segmented switch.
pub struct SearchStripOut {
    pub search_r: Rect,
    pub search_changed: bool,
    pub search_had_focus: bool,
    pub set_recursive: Option<bool>,
}

pub fn draw_search_strip(
    ui: &mut Ui,
    area: &mut Rect,
    inline_search: bool,
    search_field: &mut Field,
    recursive: bool,
    result_count: usize,
    want_search_focus: bool,
    keep_search_focus: bool,
    last_search_r: Rect,
) -> SearchStripOut {
    let t = ui.theme;
    let strip = area.cut_top(SEARCH_BAR_H);
    ui.canvas.fill(strip, t.sidebar);
    ui.canvas.fill(Rect::new(strip.x, strip.bottom() - 1, strip.w, 1), t.line);

    let mut search_r = Rect::default();
    let mut search_changed = false;
    let mut search_had_focus = false;

    let seg_w = if strip.w < 340 { 132 } else { 184 };
    let seg_r = Rect::new(strip.right() - seg_w - 8, strip.y + 4, seg_w, SEARCH_BAR_H - 8);
    let set_recursive = ui
        .segmented(seg_r, if strip.w < 340 { &["Here", "All"] } else { &["This folder", "Subfolders"] }, recursive as usize)
        .map(|i| i == 1);

    if !inline_search {
        search_r = Rect::new(strip.x + 8, strip.y + 4, (seg_r.x - strip.x - 16).max(60), SEARCH_BAR_H - 8);
        if want_search_focus || (keep_search_focus && search_r != last_search_r) {
            ui.focus_search(Some(search_r));
        }
        search_had_focus = ui.is_search_focused(search_r) || want_search_focus;
        search_changed = ui.search(search_r, search_field, "Search");
    } else {
        let info = if search_field.text.trim().is_empty() {
            String::from("Type to filter by name")
        } else {
            format!("{} found", count(result_count, "item"))
        };
        ui.canvas.label(
            Rect::new(strip.x + 12, strip.y, (seg_r.x - strip.x - 20).max(0), strip.h),
            &info,
            Font::Small,
            t.muted,
        );
    }

    SearchStripOut { search_r, search_changed, search_had_focus, set_recursive }
}

/// Draws the sidebar (Places, Pinned, Bin, thin bottom storage meter).
/// Returns the clicked path, if any.
pub fn draw_sidebar(
    ui: &mut Ui,
    r: Rect,
    active_folder: &str,
    places: &[(String, String)],
    bookmarks: &[String],
    used_bytes: u64,
    total_bytes: u64,
) -> Option<String> {
    let t = ui.theme;
    ui.canvas.fill(r, t.sidebar);
    ui.canvas.fill(Rect::new(r.right() - 1, r.y, 1, r.h), t.line);

    let has_meter = total_bytes > 0 && r.h >= 120;
    // Leave room for the storage meter and rounded lower-left corner.
    let list_bottom = if has_meter { r.bottom() - 52 } else { r.bottom() - 12 };
    let mut chosen = None;
    let mut y = r.y + 12;

    let heading = |ui: &mut Ui, y: &mut i32, text: &str| {
        if *y + 20 > list_bottom {
            return false;
        }
        ui.canvas.label(Rect::new(r.x + 16, *y, (r.w - 28).max(0), 18), text, Font::Small, t.muted);
        *y += 22;
        true
    };

    let item = |ui: &mut Ui, y: &mut i32, label: &str, path: &str, pinned: bool, tone: u32| -> bool {
        if *y + 30 > list_bottom {
            return false;
        }
        let row = Rect::new(r.x + 4, *y, (r.w - 9).max(0), 30);
        let is_cur = active_folder == path;
        ui.row(row, is_cur);
        let over = ui.is_over(row);
        let icon_color = if is_cur { t.accent } else { tone };
        icons::draw_place(&mut ui.canvas, Rect::new(row.x + 12, row.y + 7, 16, 16), path, pinned, icon_color, icon_color);
        let font = if is_cur { Font::Strong } else { Font::Ui };
        let text_color = if is_cur || over { t.text } else { t.muted };
        ui.canvas.label(
            Rect::new(row.x + 36, row.y, (row.w - 46).max(0), row.h),
            label,
            font,
            text_color,
        );
        *y += 32;
        ui.pressed(row).is_some()
    };

    if heading(ui, &mut y, "Places") {
        for (label, path) in places {
            let tone = if path == "/Documents" || path == "/" { t.accent } else { t.muted };
            if item(ui, &mut y, label, path, false, tone) {
                chosen = Some(path.clone());
            }
        }
    }

    if !bookmarks.is_empty() {
        y += 8;
        if heading(ui, &mut y, "Pinned") {
            for bm in bookmarks {
                let lbl = if bm == "/" { "/" } else { file_name(bm) };
                if item(ui, &mut y, lbl, bm, true, t.amber) {
                    chosen = Some(bm.clone());
                }
            }
        }
    }

    y += 8;
    if heading(ui, &mut y, "Other") {
        let trash_tone = if t.is_light() { 0xDC_2626 } else { 0xF8_7171 };
        if item(ui, &mut y, "Trash", TRASH_DIR, false, trash_tone) {
            chosen = Some(TRASH_DIR.into());
        }
    }

    if has_meter {
        // Keep clear of the rounded lower-left window corner (radius 12).
        let x = r.x + 16;
        let w = (r.w - 32).max(20);
        let bar_y = r.bottom() - 36;
        ui.canvas.fill(Rect::new(x, bar_y - 10, w, 1), t.line);
        let pct = ((used_bytes as u128 * 100) / total_bytes as u128).min(100) as i32;
        let track = Rect::new(x, bar_y, w, 4);
        ui.canvas.round(track, 2, t.line);
        let fill_w = (track.w * pct / 100).max(if used_bytes > 0 { 4 } else { 0 }).min(track.w);
        let fill_color = if pct > 90 {
            if t.is_light() { 0xDC_2626 } else { 0xFB_7185 }
        } else if pct > 75 {
            t.amber
        } else {
            t.accent
        };
        if fill_w > 0 {
            ui.canvas.round(Rect::new(track.x, track.y, fill_w, track.h), 2, fill_color);
        }
        let free = total_bytes.saturating_sub(used_bytes);
        let label = if w >= 140 {
            format!("{} free of {}", ui::size(free), ui::size(total_bytes))
        } else {
            format!("{} free", ui::size(free))
        };
        ui.canvas.label(Rect::new(x, bar_y + 8, w, 18), &label, Font::Small, t.muted);
    }

    chosen
}

/// Which empty state action the user pressed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EmptyAct {
    ClearSearch,
    GoHome,
    NewFolder,
}

/// Result of interacting with a file view (List, Grid, or Columns).
#[derive(Default)]
pub struct ViewHit {
    pub clicked: Option<(usize, i32)>,
    pub sort_clicked: Option<SortBy>,
    pub parent_clicked: Option<String>,
    pub empty_act: Option<EmptyAct>,
    /// Click landed on empty space inside the view.
    pub nothing: bool,
}

fn draw_empty_state(ui: &mut Ui, area: Rect, tab: &Tab) -> Option<EmptyAct> {
    let (icon, title, text, action, act) = if !tab.search.is_empty() {
        (
            "search",
            "No results",
            "Try another name or search subfolders.",
            Some("Clear search"),
            Some(EmptyAct::ClearSearch),
        )
    } else if tab.is_trash() {
        (
            "trash",
            "Trash is empty",
            "Items you delete stay here until you empty Trash.",
            Some("Go to Home"),
            Some(EmptyAct::GoHome),
        )
    } else {
        (
            "files",
            "This folder is empty",
            "Create a folder or file to get started.",
            Some("New folder"),
            Some(EmptyAct::NewFolder),
        )
    };
    ui.empty(area, icon, title, text, action).then_some(act).flatten()
}

/// Draws List view: Small sortable header, 32 px rows with coloured icons, quiet type/size,
/// hover pills, no zebra striping.
pub fn draw_list_view(
    ui: &mut Ui,
    area: Rect,
    tab: &mut Tab,
    order: Order,
    focused_pane: bool,
) -> ViewHit {
    let t = ui.theme;
    let mut hit = ViewHit::default();

    let mut body = area;
    let hdr = body.cut_top(HEADER_H);
    ui.canvas.fill(hdr, t.window);
    ui.canvas.fill(Rect::new(hdr.x, hdr.bottom() - 1, hdr.w, 1), t.line);

    let size_col_w = 88.min(hdr.w / 4);
    let type_col_w = if hdr.w >= 400 { 104 } else { 0 };
    let right_pad = 16;
    let name_left = hdr.x + 16;
    let size_hdr = Rect::new(hdr.right() - right_pad - size_col_w, hdr.y, size_col_w, hdr.h);
    let type_hdr = Rect::new(size_hdr.x - if type_col_w > 0 { type_col_w + 12 } else { 0 }, hdr.y, type_col_w, hdr.h);
    let name_hdr_end = if type_col_w > 0 { type_hdr.x - 12 } else { size_hdr.x - 12 };
    let name_hdr = Rect::new(name_left, hdr.y, (name_hdr_end - name_left).max(60), hdr.h);

    let mut heading = |r: Rect, text_x: i32, text: &str, col: SortBy, right: bool| {
        let over = ui.is_over(r);
        if over {
            ui.canvas.round(r.inset(2), 6, t.hover);
        }
        if ui.pressed(r).is_some() {
            hit.sort_clicked = Some(col);
        }
        let chosen = order.sort == col;
        let color = if chosen || over { t.text } else { t.muted };
        let w = Font::Small.width(text);
        let x = if right { r.right() - w } else { text_x };
        ui.canvas.label(Rect::new(x, r.y, w, r.h), text, Font::Small, color);
        if chosen {
            let arrow_x = if right { x - 14 } else { x + w + 4 };
            let arrow = Rect::new(arrow_x, r.y + (r.h - 12) / 2, 12, 12);
            ui.canvas.symbol(arrow, if order.asc { "chevron-up" } else { "chevron-down" }, t.muted, t.muted);
        }
    };
    heading(name_hdr, name_hdr.x + 24, "Name", SortBy::Name, false);
    if type_col_w > 0 {
        heading(type_hdr, type_hdr.x, "Type", SortBy::Type, false);
    }
    heading(size_hdr, size_hdr.x, "Size", SortBy::Size, true);

    tab.grid_cols = 1;
    tab.visible = (body.h / ROW_H).max(1) as usize;
    ui::scroll(ui, &mut tab.first, tab.visible, tab.items.len());

    let clip = ui.canvas.set_clip(body.intersect(ui.canvas.clip()));
    if tab.items.is_empty() {
        hit.empty_act = draw_empty_state(ui, body, tab);
    } else {
        for (row, i) in (tab.first..tab.items.len()).take(tab.visible).enumerate() {
            let r = Rect::new(body.x, body.y + row as i32 * ROW_H, body.w, ROW_H);
            if let Some(clicks) = ui.pressed(r) {
                hit.clicked = Some((i, clicks));
            }
            let is_sel = tab.selected.contains(&i);
            if is_sel && !focused_pane {
                let over = ui.is_over(r);
                let pill = Rect::new(r.x + 4, r.y + 1, (r.w - 8).max(0), (r.h - 2).max(0));
                ui.canvas.round(pill, 8, if over { t.hover } else { t.card });
            } else {
                ui.row(r, is_sel);
            }

            let item = &tab.items[i];
            icons::draw_entry_icon(&mut ui.canvas, Rect::new(r.x + 14, r.y + (ROW_H - 16) / 2, 16, 16), item.kind, 16, t);

            let name_x = r.x + 40;
            let name_w = (name_hdr_end - name_x).max(20);
            if let Some(rel) = &item.rel_dir {
                let nw = Font::Ui.width(&item.entry.name).min(name_w);
                ui.canvas.label(Rect::new(name_x, r.y, nw, r.h), &item.entry.name, Font::Ui, t.text);
                let rel_x = name_x + nw + 8;
                if rel_x + 24 < name_hdr_end {
                    ui.canvas.label(Rect::new(rel_x, r.y, name_hdr_end - rel_x, r.h), rel, Font::Small, t.muted);
                }
            } else {
                ui.canvas.label(Rect::new(name_x, r.y, name_w, r.h), &item.entry.name, Font::Ui, t.text);
            }

            if type_col_w > 0 {
                let ty = file_type_label(&item.entry);
                ui.canvas.label(Rect::new(type_hdr.x, r.y, type_col_w, r.h), &ty, Font::Small, t.muted);
            }

            if item.entry.stat.kind != Kind::Dir {
                let sz = ui::size(item.entry.stat.size);
                let w = Font::Small.width(&sz).min(size_col_w);
                ui.canvas.label(Rect::new(size_hdr.right() - w, r.y, w, r.h), &sz, Font::Small, t.muted);
            }
        }
        hit.nothing = hit.clicked.is_none() && ui.pressed(body).is_some();
    }
    ui.canvas.set_clip(clip);
    ui.scrollbar(body, tab.first, tab.visible, tab.items.len());
    hit
}

/// Breaks a filename into at most two lines for grid cards, ellipsizing the second line.
fn two_lines(text: &str, max_w: i32, font: Font) -> (String, Option<String>) {
    if font.width(text) <= max_w {
        return (String::from(text), None);
    }
    let first_fit = font.fitting(text, max_w.max(1));
    let mut split = text[..first_fit]
        .rfind([' ', '-', '_', '.'])
        .filter(|&i| i > 0)
        .map_or(first_fit, |i| i + text[i..].chars().next().map_or(1, char::len_utf8));
    if split == 0 {
        split = text.chars().next().map_or(0, char::len_utf8);
    }
    let line1 = text[..split].trim_end();
    let rest = text[split..].trim_start();
    if rest.is_empty() {
        return (String::from(line1), None);
    }
    if font.width(rest) <= max_w {
        return (String::from(line1), Some(String::from(rest)));
    }
    let ell_w = font.width("...");
    let end = font.fitting(rest, (max_w - ell_w).max(1));
    (String::from(line1), Some(format!("{}...", rest[..end].trim_end())))
}

/// Draws Grid / Icon view: large icons, name centred in up to two lines, soft hover/selection.
pub fn draw_grid_view(ui: &mut Ui, area: Rect, tab: &mut Tab, focused_pane: bool) -> ViewHit {
    let t = ui.theme;
    let mut hit = ViewHit::default();

    const CARD_W: i32 = 112;
    const CARD_H: i32 = 116;
    const GAP: i32 = 12;

    let cols = ((area.w - GAP) / (CARD_W + GAP)).max(1) as usize;
    let rows = ((area.h - GAP) / (CARD_H + GAP)).max(1) as usize;
    tab.grid_cols = cols;
    tab.visible = cols * rows;
    let mut row = tab.first / cols;
    let all_rows = tab.items.len().div_ceil(cols);
    if let Event::Wheel(steps) = ui.event {
        row = row.saturating_add_signed(steps as isize);
    }
    row = row.min(all_rows.saturating_sub(rows));
    tab.first = row * cols;

    let clip = ui.canvas.set_clip(area.intersect(ui.canvas.clip()));
    if tab.items.is_empty() {
        hit.empty_act = draw_empty_state(ui, area, tab);
    } else {
        for (slot, i) in (tab.first..tab.items.len()).take(tab.visible).enumerate() {
            let col = (slot % cols) as i32;
            let r_idx = (slot / cols) as i32;
            let r = Rect::new(
                area.x + GAP + col * (CARD_W + GAP),
                area.y + GAP + r_idx * (CARD_H + GAP),
                CARD_W,
                CARD_H,
            );
            if let Some(clicks) = ui.pressed(r) {
                hit.clicked = Some((i, clicks));
            }
            let is_sel = tab.selected.contains(&i);
            let over = ui.is_over(r);
            let bg = if is_sel {
                Some(if focused_pane { t.selection } else { t.card })
            } else if over {
                Some(t.hover)
            } else {
                None
            };
            if let Some(bg) = bg {
                ui.canvas.round(r, 10, bg);
            }

            let item = &tab.items[i];
            icons::draw_entry_icon(
                &mut ui.canvas,
                Rect::new(r.x + (r.w - 48) / 2, r.y + 8, 48, 48),
                item.kind,
                48,
                t,
            );
            let (l1, l2) = two_lines(&item.entry.name, r.w - 12, Font::Ui);
            let lh = Font::Ui.height();
            let ly = r.y + 60;
            ui.canvas.centered(Rect::new(r.x + 6, ly, r.w - 12, lh), &l1, Font::Ui, t.text);
            if let Some(l2) = &l2 {
                ui.canvas.centered(Rect::new(r.x + 6, ly + lh - 2, r.w - 12, lh), l2, Font::Ui, t.text);
            }
            let sub_y = if l2.is_some() { ly + lh * 2 - 2 } else { ly + lh };
            if sub_y + 14 <= r.bottom() - 2 {
                let sub = if item.entry.stat.kind == Kind::Dir {
                    String::from("Folder")
                } else {
                    ui::size(item.entry.stat.size)
                };
                ui.canvas.centered(Rect::new(r.x + 6, sub_y, r.w - 12, 14), &sub, Font::Small, t.muted);
            }
        }
        hit.nothing = hit.clicked.is_none() && ui.pressed(area).is_some();
    }
    ui.canvas.set_clip(clip);
    ui.scrollbar(area, row, rows, all_rows);
    hit
}

/// Draws Miller Columns separated by subtle hairlines, with chevron arrows for folders.
pub fn draw_columns_view(ui: &mut Ui, area: Rect, tab: &mut Tab, focused_pane: bool) -> ViewHit {
    let t = ui.theme;
    let mut hit = ViewHit::default();

    let cols_shown = if area.w >= 460 { 3 } else if area.w >= 300 { 2 } else { 1 };
    let col_w = area.w / cols_shown;
    let (c1, c2, c3) = match cols_shown {
        3 => (
            Some(Rect::new(area.x, area.y, col_w, area.h)),
            Rect::new(area.x + col_w, area.y, col_w, area.h),
            Some(Rect::new(area.x + 2 * col_w, area.y, (area.w - 2 * col_w).max(0), area.h)),
        ),
        2 => (
            Some(Rect::new(area.x, area.y, col_w, area.h)),
            Rect::new(area.x + col_w, area.y, (area.w - col_w).max(0), area.h),
            None,
        ),
        _ => (None, area, None),
    };

    // Column 1: Parent folder
    if let Some(c1) = c1 {
        ui.canvas.fill(c1, t.window);
        ui.canvas.fill(Rect::new(c1.right() - 1, c1.y, 1, c1.h), t.line);
        let cur_name = file_name(&tab.folder);
        let parent_path = parent(&tab.folder);
        let parent_hdr = Rect::new(c1.x, c1.y, c1.w - 1, HEADER_H);
        ui.canvas.fill(parent_hdr, t.window);
        ui.canvas.fill(Rect::new(parent_hdr.x, parent_hdr.bottom() - 1, parent_hdr.w, 1), t.line);
        let title = if tab.folder == "/" { "Root" } else { file_name(&parent_path) };
        ui.canvas.label(Rect::new(parent_hdr.x + 12, parent_hdr.y, (parent_hdr.w - 20).max(0), HEADER_H), title, Font::Small, t.muted);

        let p_list = Rect::new(c1.x, c1.y + HEADER_H, c1.w - 1, (c1.h - HEADER_H).max(0));
        let p_vis = (p_list.h / ROW_H).max(1) as usize;
        let p_first = tab.parent_items.iter().position(|e| e.name == cur_name).map_or(0, |i| (i + 1).saturating_sub(p_vis));
        let clip = ui.canvas.set_clip(p_list.intersect(ui.canvas.clip()));
        for (row, e) in tab.parent_items.iter().skip(p_first).take(p_vis).enumerate() {
            let r = Rect::new(p_list.x, p_list.y + row as i32 * ROW_H, p_list.w, ROW_H);
            let is_cur = e.name == cur_name && e.stat.kind == Kind::Dir;
            ui.row(r, is_cur);
            if ui.pressed(r).is_some() && e.stat.kind == Kind::Dir {
                hit.parent_clicked = Some(join(&parent_path, &e.name));
            }
            icons::draw_entry_icon(&mut ui.canvas, Rect::new(r.x + 12, r.y + (ROW_H - 16) / 2, 16, 16), FileKind::of(e), 16, t);
            let arrow_room = if e.stat.kind == Kind::Dir { 22 } else { 8 };
            ui.canvas.label(
                Rect::new(r.x + 36, r.y, (r.w - 36 - arrow_room).max(0), r.h),
                &e.name,
                if is_cur { Font::Strong } else { Font::Ui },
                if is_cur { t.text } else { t.muted },
            );
            if e.stat.kind == Kind::Dir {
                let ac = if is_cur { t.accent } else { t.muted };
                ui.canvas.symbol(Rect::new(r.right() - 22, r.y + (ROW_H - 14) / 2, 14, 14), "chevron-right", ac, ac);
            }
        }
        ui.canvas.set_clip(clip);
    }

    // Column 2: Current folder
    ui.canvas.fill(c2, t.window);
    if c3.is_some() {
        ui.canvas.fill(Rect::new(c2.right() - 1, c2.y, 1, c2.h), t.line);
    }
    let cur_w = if c3.is_some() { c2.w - 1 } else { c2.w };
    let cur_hdr = Rect::new(c2.x, c2.y, cur_w, HEADER_H);
    ui.canvas.fill(cur_hdr, t.window);
    ui.canvas.fill(Rect::new(cur_hdr.x, cur_hdr.bottom() - 1, cur_hdr.w, 1), t.line);
    ui.canvas.label(Rect::new(cur_hdr.x + 12, cur_hdr.y, (cur_hdr.w - 20).max(0), HEADER_H), &tab.title(), Font::Small, t.text);

    let list_r = Rect::new(c2.x, c2.y + HEADER_H, cur_w, (c2.h - HEADER_H).max(0));
    tab.grid_cols = 1;
    tab.visible = (list_r.h / ROW_H).max(1) as usize;
    ui::scroll(ui, &mut tab.first, tab.visible, tab.items.len());
    let clip = ui.canvas.set_clip(list_r.intersect(ui.canvas.clip()));
    if tab.items.is_empty() {
        hit.empty_act = draw_empty_state(ui, list_r, tab);
    } else {
        for (row, i) in (tab.first..tab.items.len()).take(tab.visible).enumerate() {
            let r = Rect::new(list_r.x, list_r.y + row as i32 * ROW_H, list_r.w, ROW_H);
            if let Some(clicks) = ui.pressed(r) {
                hit.clicked = Some((i, clicks));
            }
            let is_sel = tab.selected.contains(&i);
            if is_sel && !focused_pane {
                let pill = Rect::new(r.x + 4, r.y + 1, (r.w - 8).max(0), (r.h - 2).max(0));
                ui.canvas.round(pill, 8, t.card);
            } else {
                ui.row(r, is_sel);
            }
            let item = &tab.items[i];
            icons::draw_entry_icon(&mut ui.canvas, Rect::new(r.x + 12, r.y + (ROW_H - 16) / 2, 16, 16), item.kind, 16, t);
            let arrow_room = if item.entry.stat.kind == Kind::Dir { 22 } else { 8 };
            ui.canvas.label(
                Rect::new(r.x + 36, r.y, (r.w - 36 - arrow_room).max(0), r.h),
                &item.entry.name,
                Font::Ui,
                t.text,
            );
            if item.entry.stat.kind == Kind::Dir {
                let ac = if is_sel { t.accent } else { t.muted };
                ui.canvas.symbol(Rect::new(r.right() - 22, r.y + (ROW_H - 14) / 2, 14, 14), "chevron-right", ac, ac);
            }
        }
        hit.nothing = hit.clicked.is_none() && ui.pressed(list_r).is_some();
    }
    ui.canvas.set_clip(clip);
    ui.scrollbar(list_r, tab.first, tab.visible, tab.items.len());

    // Column 3: Inline Inspector / Preview
    if let Some(c3) = c3.filter(|r| r.w > 40) {
        draw_inspector(ui, c3, tab);
    }
    hit
}

/// Draws the Inspector / Preview pane: large icon or picture, Strong name, facts table, and excerpt.
pub fn draw_inspector(ui: &mut Ui, r: Rect, tab: &Tab) {
    let t = ui.theme;
    ui.canvas.fill(r, t.sidebar);
    ui.canvas.fill(Rect::new(r.x, r.y, 1, r.h), t.line);

    let hdr = Rect::new(r.x + 1, r.y, (r.w - 1).max(0), HEADER_H);
    ui.canvas.fill(Rect::new(hdr.x, hdr.bottom() - 1, hdr.w, 1), t.line);
    ui.canvas.label(Rect::new(hdr.x + 16, hdr.y, (hdr.w - 24).max(0), hdr.h), "Preview", Font::Small, t.muted);

    let body = Rect::new(r.x + 1, r.y + HEADER_H, (r.w - 1).max(0), (r.h - HEADER_H).max(0));
    let Some(item) = tab.current() else {
        ui.empty(body, "info", "No selection", "Select an item to see details.", None);
        return;
    };

    let clip = ui.canvas.set_clip(body.intersect(ui.canvas.clip()));
    let mut y = body.y + 16;
    let pad = body.x + 16;
    let inner_w = (body.w - 32).max(20);

    icons::draw_entry_icon(&mut ui.canvas, Rect::new(body.x + (body.w - 64) / 2, y, 64, 64), item.kind, 64, t);
    y += 72;

    // Name in Strong (up to 2 lines, centered).
    let (l1, l2) = two_lines(&item.entry.name, inner_w, Font::Strong);
    let sh = Font::Strong.height();
    ui.canvas.centered(Rect::new(pad, y, inner_w, sh), &l1, Font::Strong, t.text);
    y += sh;
    if let Some(l2) = l2 {
        ui.canvas.centered(Rect::new(pad, y - 1, inner_w, sh), &l2, Font::Strong, t.text);
        y += sh;
    }
    let kind_str = file_type_label(&item.entry);
    ui.canvas.centered(Rect::new(pad, y + 2, inner_w, 16), &kind_str, Font::Small, t.muted);
    y += 28;

    ui.canvas.fill(Rect::new(pad, y, inner_w, 1), t.line);
    y += 8;

    // Facts table.
    let fact = |ui: &mut Ui, y: &mut i32, label: &str, value: &str| {
        if *y + 20 > body.bottom() - 8 {
            return;
        }
        let lw = Font::Small.width(label) + 8;
        ui.canvas.label(Rect::new(pad, *y, lw, 20), label, Font::Small, t.muted);
        let vw = (inner_w - lw).max(0);
        let draw_w = Font::Small.width(value).min(vw);
        ui.canvas.label(Rect::new(pad + inner_w - draw_w, *y, draw_w, 20), value, Font::Small, t.text);
        *y += 22;
    };

    if let Some(p) = &tab.preview {
        fact(ui, &mut y, "Kind", &kind_str);
        if p.is_dir {
            let items = count(p.dir_count.saturating_add(p.file_count), "item");
            fact(ui, &mut y, "Items", &items);
            fact(ui, &mut y, "Size", &ui::size(p.total_size));
        } else {
            fact(ui, &mut y, "Size", &ui::size(p.total_size));
            if p.total_size >= 1024 {
                fact(ui, &mut y, "Bytes", &format!("{}", p.total_size));
            }
        }
        let loc = parent(&item.full_path);
        fact(ui, &mut y, "Where", &loc);

        y += 6;
        ui.canvas.fill(Rect::new(pad, y, inner_w, 1), t.line);
        y += 10;

        if p.is_dir {
            if !p.lines.is_empty() && y + 18 <= body.bottom() - 12 {
                ui.canvas.label(Rect::new(pad, y, inner_w, 16), "Contents", Font::Small, t.muted);
                y += 20;
                for line in &p.lines {
                    if y + 16 > body.bottom() - 12 {
                        break;
                    }
                    ui.canvas.label(Rect::new(pad, y, inner_w, 16), line, Font::Small, t.text);
                    y += 18;
                }
                if p.truncated && y + 16 <= body.bottom() - 12 {
                    ui.canvas.label(Rect::new(pad, y, inner_w, 16), "...", Font::Small, t.muted);
                }
            }
        } else {
            let hint = match item.kind {
                FileKind::Audio => "Double-click to play in Music",
                FileKind::Film => "Double-click to play in Videos",
                FileKind::Image if pictures::is_picture(&item.entry.name) => "Double-click to open in Pictures",
                FileKind::Archive if Format::of(&item.entry.name).is_some() => "Double-click to open in Archive",
                FileKind::Pdf => "Double-click to open in PDF",
                _ => "",
            };
            if !hint.is_empty() {
                ui.canvas.label(Rect::new(pad, y, inner_w, 18), hint, Font::Small, t.accent);
            } else if p.is_binary {
                ui.canvas.label(Rect::new(pad, y, inner_w, 18), "No text preview", Font::Small, t.muted);
            } else if p.lines.is_empty() {
                ui.canvas.label(Rect::new(pad, y, inner_w, 18), "Empty file", Font::Small, t.muted);
            } else if body.bottom() - y - 16 >= 40 {
                let box_r = Rect::new(pad, y, inner_w, (body.bottom() - y - 16).max(40));
                ui.canvas.round(box_r, 8, t.window);
                ui.canvas.outline(box_r, 8, t.line);
                let bclip = ui.canvas.set_clip(box_r.inset(8).intersect(ui.canvas.clip()));
                let mut ly = box_r.y + 8;
                for line in &p.lines {
                    if ly + MONO_H > box_r.bottom() - 4 {
                        break;
                    }
                    ui.canvas.text(box_r.x + 8, ly, line, Font::Mono, t.text);
                    ly += MONO_H;
                }
                if p.truncated && ly + MONO_H <= box_r.bottom() {
                    ui.canvas.text(box_r.x + 8, ly, "...", Font::Mono, t.muted);
                }
                ui.canvas.set_clip(bclip);
            }
        }
    }

    ui.canvas.set_clip(clip);
}

/// Quiet bottom status bar in Small. Keeps text 16 px away from the rounded lower corners.
pub fn draw_status_bar(
    ui: &mut Ui,
    r: Rect,
    status: &Result<String, String>,
    right_info: Option<&str>,
) {
    let t = ui.theme;
    ui.canvas.fill(r, t.sidebar);
    ui.canvas.fill(Rect::new(r.x, r.y, r.w, 1), t.line);

    let pad = 16;
    let rw = right_info.map_or(0, |s| Font::Small.width(s) + 12);
    let (text, color) = match status {
        Ok(s) => (s.as_str(), t.muted),
        Err(s) => (s.as_str(), t.amber),
    };
    ui.canvas.label(
        Rect::new(r.x + pad, r.y, (r.w - 2 * pad - rw).max(0), r.h),
        text,
        Font::Small,
        color,
    );
    if let Some(info) = right_info {
        let iw = Font::Small.width(info).min((r.w - 2 * pad).max(0));
        ui.canvas.label(
            Rect::new(r.right() - pad - iw, r.y, iw, r.h),
            info,
            Font::Small,
            t.muted,
        );
    }
}
