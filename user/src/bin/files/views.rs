//! Rendering and hit-testing helpers for tabs, sidebar, navigation bar, views, and inspector.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use vayra_user::archives::Format;
use vayra_user::files::{file_name, join, Kind};
use vayra_user::gfx::{Font, Rect, MONO_H};
use vayra_user::pictures;
use vayra_user::ui::{self, Event, Field, Ui};

use crate::icons::{self, Way};
use crate::tab::{count, file_type_label, parent, FileKind, Order, SortBy, Tab, TRASH_DIR};

pub const ROW_H: i32 = 30;
pub const HEADER_H: i32 = 26;
pub const TAB_H: i32 = 32;
pub const NAV_H: i32 = 36;
pub const SIDEBAR_W: i32 = 168;
pub const INSPECTOR_W: i32 = 220;

/// Action returned from the tab bar.
pub enum TabBarAction {
    Switch(usize),
    Close(usize),
    NewTab,
}

/// Draws the multi-tab bar and returns any user action.
pub fn draw_tab_bar(ui: &mut Ui, area: &mut Rect, tabs: &[Tab], active: usize) -> Option<TabBarAction> {
    let t = ui.theme;
    let bar = area.cut_top(TAB_H);
    ui.canvas.fill(bar, t.sidebar);
    ui.canvas.fill(Rect::new(bar.x, bar.bottom() - 1, bar.w, 1), t.border);

    let plus_w = 30;
    let avail = (bar.w - plus_w - 14).max(80);
    let tab_w = (avail / tabs.len().max(1) as i32).min(190);
    let mut action = None;

    for (i, tab) in tabs.iter().enumerate() {
        let x = bar.x + 6 + i as i32 * tab_w;
        let w = tab_w - 4;
        let r = Rect::new(x, bar.y + 4, w, bar.h - 4);
        let is_active = i == active;

        if is_active {
            ui.canvas.round(r, 6, t.window);
            // Flatten bottom seam against content area
            ui.canvas.fill(Rect::new(r.x, r.bottom() - 6, r.w, 6), t.window);
            ui.canvas.fill(Rect::new(r.x + 6, r.y, r.w - 12, 2), t.accent);
        } else {
            ui.canvas.round(r, 6, t.card);
        }

        // Without room for more, the button is only on the tab that is shown.
        let can_close = tabs.len() > 1 && (w >= 80 || is_active && w >= 34);
        let close_r = Rect::new(r.right() - 22, r.y + (r.h - 18) / 2, 18, 18);
        if can_close && ui.pressed(close_r).is_some() {
            action = Some(TabBarAction::Close(i));
        } else if ui.pressed(r).is_some() {
            action = Some(TabBarAction::Switch(i));
        }

        let label_w = if can_close { r.w - 32 } else { r.w - 14 };
        let title = tab.title();
        let color = if is_active { t.text } else { t.muted };
        if label_w >= 14 {
            ui.canvas.label(Rect::new(r.x + 10, r.y, label_w, r.h), &title, Font::Ui, color);
        }

        if can_close {
            ui.canvas.centered(close_r, "x", Font::Ui, t.muted);
        }
    }

    let plus_x = (bar.x + 6 + tabs.len() as i32 * tab_w).min(bar.right() - plus_w - 6);
    let plus_r = Rect::new(plus_x, bar.y + 5, 24, 22);
    ui.canvas.round(plus_r, 5, t.card);
    ui.canvas.outline(plus_r, 5, t.border);
    ui.canvas.centered(plus_r, "+", Font::Ui, t.text);
    if ui.pressed(plus_r).is_some() {
        action = Some(TabBarAction::NewTab);
    }

    action
}

/// Actions from the navigation / breadcrumb / address bar.
pub enum NavAction {
    Back,
    Forward,
    Up,
    Refresh,
    Navigate(String),
    EditAddress,
    Places,
    Pin,
    FocusSearch,
    SubmitAddress,
    ToggleSearch,
    ToggleRecursive,
    ClearSearch,
}

/// Draws Back / Forward / Up / Refresh + Breadcrumb or Address input + Search button.
#[allow(clippy::too_many_arguments)]
pub fn draw_nav_bar(
    ui: &mut Ui,
    area: &mut Rect,
    folder: &str,
    can_back: bool,
    can_forward: bool,
    can_up: bool,
    narrow: bool,
    pinned: bool,
    editing_address: bool,
    address_field: &mut Field,
    search_open: bool,
    search_focus: bool,
    search_field: &mut Field,
    search_recursive: bool,
) -> Option<NavAction> {
    let t = ui.theme;
    let bar = area.cut_top(NAV_H);
    ui.canvas.fill(bar, t.window);
    ui.canvas.fill(Rect::new(bar.x, bar.bottom() - 1, bar.w, 1), t.border);

    let mut action = None;
    let mut x = bar.x + 8;
    let y = bar.y + 4;
    let bh = 27;

    if narrow {
        let r = Rect::new(x, y, 27, bh);
        if ui.button(r, "", true) {
            action = Some(NavAction::Places);
        }
        icons::menu(&mut ui.canvas, r, t.text);
        x += 31;
    }
    let ways = [(Some(Way::Left), can_back), (Some(Way::Right), can_forward), (Some(Way::Up), can_up), (None, true)];
    for (idx, (way, en)) in ways.into_iter().enumerate() {
        let r = Rect::new(x, y, 27, bh);
        if ui.button(r, "", en) {
            action = Some(match idx {
                0 => NavAction::Back,
                1 => NavAction::Forward,
                2 => NavAction::Up,
                _ => NavAction::Refresh,
            });
        }
        let color = if en { t.text } else { t.border };
        match way {
            Some(way) => icons::chevron(&mut ui.canvas, r, way, 5, color),
            None => icons::reload(&mut ui.canvas, r, t.card, color),
        }
        x += 31;
    }

    // Reserve right side for search toggle (or search box)
    let search_btn_w = 56;
    let search_r = Rect::new(bar.right() - search_btn_w - 8, y, search_btn_w, bh);
    if search_open {
        ui.canvas.round(search_r, 6, t.accent_soft);
        ui.canvas.outline(search_r, 6, t.accent);
        ui.canvas.centered(search_r, "Find", Font::Ui, t.accent);
    } else if ui.button(search_r, "Find", true) {
        action = Some(NavAction::ToggleSearch);
    }
    if search_open && ui.pressed(search_r).is_some() {
        action = Some(NavAction::ToggleSearch);
    }

    let mid_r = Rect::new(x + 4, y, (search_r.x - x - 12).max(60), bh);
    if editing_address {
        if ui.field(mid_r, address_field) {
            action = Some(NavAction::SubmitAddress);
        }
    } else {
        ui.canvas.round(mid_r, 6, t.sidebar);
        ui.canvas.outline(mid_r, 6, t.border);

        // Breadcrumb segments
        let mut bx = mid_r.x + 6;
        let pin_w = if narrow { 0 } else { 52 };
        let parts: Vec<&str> = folder.split('/').filter(|p| !p.is_empty()).collect();
        let mut built = String::from("/");
        let mut clicked_crumb = false;

        let root_w = (Font::Ui.width("/") + 12).min(mid_r.w - 16);
        let root_r = Rect::new(bx, mid_r.y + 2, root_w, mid_r.h - 4);
        if ui.pressed(root_r).is_some() {
            action = Some(NavAction::Navigate("/".into()));
            clicked_crumb = true;
        }
        ui.canvas.centered(root_r, "/", Font::Ui, if parts.is_empty() { t.text } else { t.accent });
        bx += root_w;

        for (i, part) in parts.iter().enumerate() {
            built = join(&built, part);
            let sep_r = Rect::new(bx, mid_r.y, 12, mid_r.h);
            icons::chevron(&mut ui.canvas, sep_r, Way::Right, 3, t.muted);
            bx += 12;

            let pw = Font::Ui.width(part) + 12;
            if bx + pw > mid_r.right() - pin_w - 4 {
                // The last part is the one that matters.
                let room = Rect::new(bx, mid_r.y, mid_r.right() - pin_w - 4 - bx, mid_r.h);
                ui.canvas.label(room, &format!(".. {}", parts[parts.len() - 1]), Font::Ui, t.text);
                break;
            }
            let pr = Rect::new(bx, mid_r.y + 2, pw, mid_r.h - 4);
            let is_last = i + 1 == parts.len();
            if is_last {
                ui.canvas.round(pr, 4, t.card);
            }
            if ui.pressed(pr).is_some() {
                action = Some(NavAction::Navigate(built.clone()));
                clicked_crumb = true;
            }
            ui.canvas.centered(pr, part, Font::Ui, if is_last { t.text } else { t.accent });
            bx += pw;
        }

        let pin_r = Rect::new(mid_r.right() - pin_w, mid_r.y + 2, pin_w - 4, mid_r.h - 4);
        if pin_w > 0 {
            ui.canvas.centered(pin_r, if pinned { "Unpin" } else { "Pin" }, Font::Ui, t.muted);
        }
        if pin_w > 0 && ui.pressed(pin_r).is_some() {
            action = Some(NavAction::Pin);
        } else if !clicked_crumb && ui.pressed(mid_r).is_some() {
            // Empty space: the address can be typed.
            action = Some(NavAction::EditAddress);
        }
    }

    // Optional Search / Filter strip right below nav bar
    if search_open {
        let sbar = area.cut_top(34);
        ui.canvas.fill(sbar, t.sidebar);
        ui.canvas.fill(Rect::new(sbar.x, sbar.bottom() - 1, sbar.w, 1), t.border);
        let lbl_w = 52;
        ui.canvas.label(Rect::new(sbar.x + 10, sbar.y, lbl_w, sbar.h), "Filter:", Font::Ui, t.muted);
        let rec_w = 88;
        let clr_w = 52;
        let rec_r = Rect::new(sbar.right() - rec_w - clr_w - 14, sbar.y + 4, rec_w, 25);
        let clr_r = Rect::new(sbar.right() - clr_w - 8, sbar.y + 4, clr_w, 25);
        let input_r = Rect::new(sbar.x + lbl_w + 8, sbar.y + 4, (rec_r.x - sbar.x - lbl_w - 16).max(60), 25);
        if search_focus {
            ui.field(input_r, search_field);
        } else {
            ui.draw_field(input_r, search_field, false);
            if ui.pressed(input_r).is_some() {
                action = Some(NavAction::FocusSearch);
            }
        }
        if search_recursive {
            ui.canvas.round(rec_r, 5, t.accent_soft);
            ui.canvas.outline(rec_r, 5, t.accent);
            ui.canvas.centered(rec_r, "Subfolders", Font::Ui, t.accent);
        } else {
            ui.canvas.round(rec_r, 5, t.card);
            ui.canvas.outline(rec_r, 5, t.border);
            ui.canvas.centered(rec_r, "Subfolders", Font::Ui, t.muted);
        }
        if ui.pressed(rec_r).is_some() {
            action = Some(NavAction::ToggleRecursive);
        }
        if ui.button(clr_r, "Clear", !search_field.text.is_empty()) {
            action = Some(NavAction::ClearSearch);
        }
    }

    action
}

/// Draws the collapsible sidebar (Places, Bookmarks, Trash, Storage usage).
/// Returns the path the user clicked, if any.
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
    ui.canvas.fill(Rect::new(r.right() - 1, r.y, 1, r.h), t.border);

    let mut chosen = None;
    let mut y = r.y + 10;

    let heading = |ui: &mut Ui, y: &mut i32, text: &str| {
        ui.canvas.label(Rect::new(r.x + 12, *y, r.w - 20, 18), text, Font::Ui, t.muted);
        *y += 22;
    };

    let item = |ui: &mut Ui, y: &mut i32, label: &str, path: &str, color: u32| -> bool {
        if *y + 26 > r.bottom() - 56 {
            return false;
        }
        let row = Rect::new(r.x + 6, *y, r.w - 13, 25);
        let is_cur = active_folder == path;
        if is_cur {
            ui.canvas.round(row, 6, t.accent_soft);
        }
        let main = if is_cur { t.text } else { t.muted };
        icons::draw_place(&mut ui.canvas, Rect::new(row.x + 5, row.y + 4, 17, 17), path, main, color);
        ui.canvas.label(
            Rect::new(row.x + 29, row.y, row.w - 34, row.h),
            label,
            Font::Ui,
            if is_cur { t.text } else { t.muted },
        );
        *y += 27;
        ui.pressed(row).is_some()
    };

    heading(ui, &mut y, "Places");
    for (label, path) in places {
        let color = if path == "/" { 0x60_A5FA } else if path == "/Documents" { 0x38_BDF8 } else { 0x94_A3B8 };
        if item(ui, &mut y, label, path, color) {
            chosen = Some(path.clone());
        }
    }

    y += 8;
    if !bookmarks.is_empty() && y + 40 < r.bottom() - 56 {
        heading(ui, &mut y, "Pinned");
        for bm in bookmarks {
            let lbl = if bm == "/" { "/" } else { file_name(bm) };
            if item(ui, &mut y, lbl, bm, 0xFB_BF24) {
                chosen = Some(bm.clone());
            }
        }
        y += 8;
    }

    if y + 46 < r.bottom() - 56 {
        heading(ui, &mut y, "Bin");
        if item(ui, &mut y, "Trash", TRASH_DIR, 0xF8_7171) {
            chosen = Some(TRASH_DIR.into());
        }
    }

    // Storage meter pinned to bottom of sidebar
    if total_bytes > 0 && r.h >= 120 {
        let box_r = Rect::new(r.x + 10, r.bottom() - 48, r.w - 20, 40);
        ui.canvas.fill(Rect::new(r.x + 10, box_r.y - 4, r.w - 20, 1), t.border);
        let pct = ((used_bytes as u128 * 100) / total_bytes as u128).min(100) as i32;
        ui.canvas.label(
            Rect::new(box_r.x, box_r.y, box_r.w, 16),
            &format!("Disk  {}%", pct),
            Font::Ui,
            t.muted,
        );
        let track = Rect::new(box_r.x, box_r.y + 19, box_r.w, 6);
        ui.canvas.round(track, 3, t.card);
        let fill_w = (track.w * pct / 100).max(if used_bytes > 0 { 4 } else { 0 });
        let bar_color = if pct > 90 { 0xEF_4444 } else if pct > 75 { t.amber } else { t.accent };
        if fill_w > 0 {
            ui.canvas.round(Rect::new(track.x, track.y, fill_w, track.h), 3, bar_color);
        }
        let free = total_bytes.saturating_sub(used_bytes);
        ui.canvas.label(
            Rect::new(box_r.x, box_r.y + 27, box_r.w, 14),
            &format!("{} free", ui::size(free)),
            Font::Ui,
            t.muted,
        );
    }

    chosen
}

/// Result of interacting with a file view (List, Grid, or Columns).
#[derive(Default)]
pub struct ViewHit {
    pub clicked: Option<(usize, i32)>,
    pub sort_clicked: Option<SortBy>,
    pub parent_clicked: Option<String>,
    /// Where there is no file.
    pub nothing: bool,
}

/// Draws List / Details view with sortable column headers.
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
    ui.canvas.fill(hdr, t.card);
    ui.canvas.fill(Rect::new(hdr.x, hdr.bottom() - 1, hdr.w, 1), t.border);

    let size_col_w = 88.min(hdr.w / 4);
    let type_col_w = if hdr.w >= 380 { 96 } else { 0 };
    let name_col_w = (hdr.w - size_col_w - type_col_w - 16).max(60);

    let name_hdr = Rect::new(hdr.x + 8, hdr.y, name_col_w, hdr.h);
    let type_hdr = Rect::new(name_hdr.right(), hdr.y, type_col_w, hdr.h);
    let size_hdr = Rect::new(hdr.right() - size_col_w - 12, hdr.y, size_col_w, hdr.h);

    if ui.pressed(name_hdr).is_some() {
        hit.sort_clicked = Some(SortBy::Name);
    }
    if type_col_w > 0 && ui.pressed(type_hdr).is_some() {
        hit.sort_clicked = Some(SortBy::Type);
    }
    if ui.pressed(size_hdr).is_some() {
        hit.sort_clicked = Some(SortBy::Size);
    }

    let mut heading = |r: Rect, text: &str, col: SortBy, right: bool| {
        let chosen = order.sort == col;
        let color = if chosen { t.accent } else { t.muted };
        let w = Font::Ui.width(text);
        let x = if right { r.right() - w } else { r.x };
        ui.canvas.label(Rect::new(x, r.y, w, r.h), text, Font::Ui, color);
        if chosen {
            let arrow = Rect::new(if right { x - 18 } else { x + w + 4 }, r.y, 14, r.h);
            icons::chevron(&mut ui.canvas, arrow, if order.asc { Way::Up } else { Way::Down }, 3, color);
        }
    };
    heading(name_hdr.moved(34, 0), "Name", SortBy::Name, false);
    if type_col_w > 0 {
        heading(type_hdr, "Type", SortBy::Type, false);
    }
    heading(size_hdr, "Size", SortBy::Size, true);

    tab.grid_cols = 1;
    tab.visible = (body.h / ROW_H).max(1) as usize;
    ui::scroll(ui, &mut tab.first, tab.visible, tab.items.len());

    let clip = ui.canvas.set_clip(body.intersect(ui.canvas.clip()));
    for (row, i) in (tab.first..tab.items.len()).take(tab.visible).enumerate() {
        let r = Rect::new(body.x, body.y + row as i32 * ROW_H, body.w, ROW_H);
        if let Some(clicks) = ui.pressed(r) {
            hit.clicked = Some((i, clicks));
        }
        let is_sel = tab.selected.contains(&i);
        if is_sel {
            let bg = if focused_pane { t.accent_soft } else { t.card };
            ui.canvas.round(r.inset(2), 5, bg);
            if tab.cursor == Some(i) && focused_pane {
                ui.canvas.outline(r.inset(2), 5, t.accent);
            }
        } else if row % 2 == 1 {
            ui.canvas.round_alpha(r.inset(1), 0, t.card, 70);
        }

        let item = &tab.items[i];
        icons::draw_entry_icon(&mut ui.canvas, Rect::new(r.x + 12, r.y + 6, 20, 18), item.kind, 20, t);

        let name_text = match &item.rel_dir {
            Some(rel) => format!("{}  ({})", item.entry.name, rel),
            None => item.entry.name.clone(),
        };
        ui.canvas.label(
            Rect::new(r.x + 42, r.y, name_col_w - 36, r.h),
            &name_text,
            Font::Ui,
            t.text,
        );

        if type_col_w > 0 {
            let ty = file_type_label(&item.entry);
            ui.canvas.label(
                Rect::new(type_hdr.x, r.y, type_col_w - 6, r.h),
                &ty,
                Font::Ui,
                t.muted,
            );
        }

        let sz = if item.entry.stat.kind == Kind::Dir {
            String::new()
        } else {
            ui::size(item.entry.stat.size)
        };
        let w = Font::Ui.width(&sz).min(size_col_w);
        ui.canvas.label(
            Rect::new(size_hdr.right() - w, r.y, w, r.h),
            &sz,
            Font::Ui,
            t.muted,
        );
    }

    hit.nothing = hit.clicked.is_none() && ui.pressed(body).is_some();
    if tab.items.is_empty() {
        let msg = if tab.search.is_empty() {
            "This folder is empty"
        } else {
            "No matching items"
        };
        ui.canvas.centered(body, msg, Font::Ui, t.muted);
    }
    ui.canvas.set_clip(clip);
    ui.scrollbar(body, tab.first, tab.visible, tab.items.len());
    hit
}

/// Draws Grid / Icon view with responsive multi-column cards.
pub fn draw_grid_view(ui: &mut Ui, area: Rect, tab: &mut Tab, focused_pane: bool) -> ViewHit {
    let t = ui.theme;
    let mut hit = ViewHit::default();

    const CARD_W: i32 = 104;
    const CARD_H: i32 = 90;
    const GAP: i32 = 8;

    let cols = ((area.w - GAP) / (CARD_W + GAP)).max(1) as usize;
    let rows = ((area.h - GAP) / (CARD_H + GAP)).max(1) as usize;
    tab.grid_cols = cols;
    tab.visible = cols * rows;
    // By whole rows.
    let mut row = tab.first / cols;
    let all_rows = tab.items.len().div_ceil(cols);
    if let Event::Wheel(steps) = ui.event {
        row = row.saturating_add_signed(steps as isize);
    }
    row = row.min(all_rows.saturating_sub(rows));
    tab.first = row * cols;

    let clip = ui.canvas.set_clip(area.intersect(ui.canvas.clip()));
    for (slot, i) in (tab.first..tab.items.len()).take(tab.visible).enumerate() {
        let col = (slot % cols) as i32;
        let row = (slot / cols) as i32;
        let r = Rect::new(
            area.x + GAP + col * (CARD_W + GAP),
            area.y + GAP + row * (CARD_H + GAP),
            CARD_W,
            CARD_H,
        );
        if let Some(clicks) = ui.pressed(r) {
            hit.clicked = Some((i, clicks));
        }
        let is_sel = tab.selected.contains(&i);
        if is_sel {
            let bg = if focused_pane { t.accent_soft } else { t.card };
            ui.canvas.round(r, 8, bg);
            if tab.cursor == Some(i) && focused_pane {
                ui.canvas.outline(r, 8, t.accent);
            }
        } else {
            ui.canvas.round_alpha(r, 8, t.card, 50);
        }

        let item = &tab.items[i];
        icons::draw_entry_icon(
            &mut ui.canvas,
            Rect::new(r.x + (r.w - 44) / 2, r.y + 8, 44, 42),
            item.kind,
            40,
            t,
        );
        let label = ellipsize(&item.entry.name, r.w - 12);
        ui.canvas.centered(
            Rect::new(r.x + 4, r.y + 54, r.w - 8, 18),
            &label,
            Font::Ui,
            t.text,
        );
        let sub = if item.entry.stat.kind == Kind::Dir {
            "Folder".into()
        } else {
            ui::size(item.entry.stat.size)
        };
        ui.canvas.centered(
            Rect::new(r.x + 4, r.y + 70, r.w - 8, 14),
            &sub,
            Font::Ui,
            t.muted,
        );
    }

    hit.nothing = hit.clicked.is_none() && ui.pressed(area).is_some();
    if tab.items.is_empty() {
        let msg = if tab.search.is_empty() {
            "This folder is empty"
        } else {
            "No matching items"
        };
        ui.canvas.centered(area, msg, Font::Ui, t.muted);
    }
    ui.canvas.set_clip(clip);
    ui.scrollbar(area, row, rows, all_rows);
    hit
}

/// Draws macOS Finder-style Miller Columns: Parent | Current | Preview.
pub fn draw_columns_view(ui: &mut Ui, area: Rect, tab: &mut Tab, focused_pane: bool) -> ViewHit {
    let t = ui.theme;
    let mut hit = ViewHit::default();

    // Without room for three, the preview is left out.
    let col_w = if area.w >= 420 { area.w / 3 } else { area.w / 2 };
    let c1 = Rect::new(area.x, area.y, col_w, area.h);
    let c2 = Rect::new(c1.right(), area.y, col_w, area.h);
    let c3 = Rect::new(c2.right(), area.y, (area.right() - c2.right()).max(0), area.h);

    // Column 1: Parent folder
    ui.canvas.fill(c1, t.sidebar);
    ui.canvas.fill(Rect::new(c1.right() - 1, c1.y, 1, c1.h), t.border);
    let cur_name = file_name(&tab.folder);
    let parent_path = parent(&tab.folder);
    let parent_hdr = Rect::new(c1.x, c1.y, c1.w - 1, HEADER_H);
    ui.canvas.fill(parent_hdr, t.card);
    ui.canvas.label(parent_hdr.moved(10, 0), if tab.folder == "/" { "Root" } else { file_name(&parent_path) }, Font::Ui, t.muted);

    let p_vis = ((c1.h - HEADER_H) / ROW_H).max(1) as usize;
    // So that this folder is among them.
    let p_first = tab.parent_items.iter().position(|e| e.name == cur_name).map_or(0, |i| (i + 1).saturating_sub(p_vis));
    let clip = ui.canvas.set_clip(Rect::new(c1.x, c1.y + HEADER_H, c1.w - 1, c1.h - HEADER_H));
    for (row, e) in tab.parent_items.iter().skip(p_first).take(p_vis).enumerate() {
        let r = Rect::new(c1.x, c1.y + HEADER_H + row as i32 * ROW_H, c1.w - 1, ROW_H);
        let is_cur = e.name == cur_name && e.stat.kind == Kind::Dir;
        if is_cur {
            ui.canvas.round(r.inset(2), 5, t.accent_soft);
        }
        if ui.pressed(r).is_some() && e.stat.kind == Kind::Dir {
            hit.parent_clicked = Some(join(&parent_path, &e.name));
        }
        icons::draw_entry_icon(&mut ui.canvas, Rect::new(r.x + 8, r.y + 6, 20, 18), FileKind::of(e), 20, t);
        ui.canvas.label(Rect::new(r.x + 34, r.y, r.w - 48, r.h), &e.name, Font::Ui, if is_cur { t.text } else { t.muted });
        if e.stat.kind == Kind::Dir {
            icons::chevron(&mut ui.canvas, Rect::new(r.right() - 18, r.y, 12, r.h), Way::Right, 4, t.muted);
        }
    }
    ui.canvas.set_clip(clip);

    // Column 2: Current folder
    ui.canvas.fill(c2, t.window);
    ui.canvas.fill(Rect::new(c2.right() - 1, c2.y, 1, c2.h), t.border);
    let cur_hdr = Rect::new(c2.x, c2.y, c2.w - 1, HEADER_H);
    ui.canvas.fill(cur_hdr, t.card);
    ui.canvas.label(cur_hdr.moved(10, 0), &tab.title(), Font::Ui, t.text);

    let list_r = Rect::new(c2.x, c2.y + HEADER_H, c2.w - 1, c2.h - HEADER_H);
    tab.grid_cols = 1;
    tab.visible = (list_r.h / ROW_H).max(1) as usize;
    ui::scroll(ui, &mut tab.first, tab.visible, tab.items.len());
    let clip = ui.canvas.set_clip(list_r.intersect(ui.canvas.clip()));
    for (row, i) in (tab.first..tab.items.len()).take(tab.visible).enumerate() {
        let r = Rect::new(list_r.x, list_r.y + row as i32 * ROW_H, list_r.w, ROW_H);
        if let Some(clicks) = ui.pressed(r) {
            hit.clicked = Some((i, clicks));
        }
        let is_sel = tab.selected.contains(&i);
        if is_sel {
            let bg = if focused_pane { t.accent_soft } else { t.card };
            ui.canvas.round(r.inset(2), 5, bg);
        }
        let item = &tab.items[i];
        icons::draw_entry_icon(&mut ui.canvas, Rect::new(r.x + 8, r.y + 6, 20, 18), item.kind, 20, t);
        ui.canvas.label(Rect::new(r.x + 34, r.y, r.w - 50, r.h), &item.entry.name, Font::Ui, t.text);
        if item.entry.stat.kind == Kind::Dir {
            icons::chevron(&mut ui.canvas, Rect::new(r.right() - 18, r.y, 12, r.h), Way::Right, 4, t.muted);
        }
    }
    hit.nothing = hit.clicked.is_none() && ui.pressed(list_r).is_some();
    if tab.items.is_empty() {
        ui.canvas.centered(list_r, "Empty", Font::Ui, t.muted);
    }
    ui.canvas.set_clip(clip);
    ui.scrollbar(list_r, tab.first, tab.visible, tab.items.len());

    // Column 3: Inline Inspector / Preview
    if c3.w > 40 {
        draw_inspector(ui, c3, tab);
    }
    hit
}

/// Draws the Inspector / Preview pane for the selected item.
pub fn draw_inspector(ui: &mut Ui, r: Rect, tab: &Tab) {
    let t = ui.theme;
    ui.canvas.fill(r, t.sidebar);
    ui.canvas.fill(Rect::new(r.x, r.y, 1, r.h), t.border);

    let hdr = Rect::new(r.x + 1, r.y, r.w - 1, HEADER_H);
    ui.canvas.fill(hdr, t.card);
    ui.canvas.fill(Rect::new(hdr.x, hdr.bottom() - 1, hdr.w, 1), t.border);
    ui.canvas.label(hdr.moved(10, 0), "Preview", Font::Ui, t.muted);

    let Some(item) = tab.current() else {
        ui.canvas.centered(r, "Select an item", Font::Ui, t.muted);
        return;
    };

    let clip = ui.canvas.set_clip(Rect::new(r.x + 1, r.y + HEADER_H, r.w - 1, r.h - HEADER_H));
    let mut y = r.y + HEADER_H + 14;
    let pad = r.x + 12;
    let inner_w = r.w - 24;

    icons::draw_entry_icon(&mut ui.canvas, Rect::new(r.x + (r.w - 44) / 2, y, 44, 38), item.kind, 44, t);
    y += 46;

    let name = ellipsize(&item.entry.name, inner_w);
    ui.canvas.centered(Rect::new(pad, y, inner_w, 20), &name, Font::Ui, t.text);
    y += 22;

    let kind_str = file_type_label(&item.entry);
    ui.canvas.centered(Rect::new(pad, y, inner_w, 16), &kind_str, Font::Ui, t.muted);
    y += 24;

    ui.canvas.fill(Rect::new(pad, y, inner_w, 1), t.border);
    y += 10;

    if let Some(p) = &tab.preview {
        if p.is_dir {
            let summary = format!("{}, {}", count(p.dir_count, "folder"), count(p.file_count, "file"));
            ui.canvas.label(Rect::new(pad, y, inner_w, 18), &summary, Font::Ui, t.text);
            y += 20;
            let sz = format!("Files here: {}", ui::size(p.total_size));
            ui.canvas.label(Rect::new(pad, y, inner_w, 18), &sz, Font::Ui, t.muted);
            y += 26;
            if !p.lines.is_empty() {
                ui.canvas.label(Rect::new(pad, y, inner_w, 18), "Contains:", Font::Ui, t.accent);
                y += 20;
                for line in &p.lines {
                    if y + 16 > r.bottom() - 10 {
                        break;
                    }
                    ui.canvas.label(Rect::new(pad + 4, y, inner_w - 4, 16), line, Font::Ui, t.muted);
                    y += 17;
                }
                if p.truncated && y + 16 < r.bottom() {
                    ui.canvas.label(Rect::new(pad + 4, y, inner_w - 4, 16), "...", Font::Ui, t.muted);
                }
            }
        } else {
            let sz = format!("Size: {}", ui::size(p.total_size));
            ui.canvas.label(Rect::new(pad, y, inner_w, 18), &sz, Font::Ui, t.text);
            y += 20;
            if p.total_size >= 1024 {
                let exact = format!("{} bytes", p.total_size);
                ui.canvas.label(Rect::new(pad, y, inner_w, 16), &exact, Font::Ui, t.muted);
                y += 20;
            }
            y += 6;

            let hint = match item.kind {
                FileKind::Audio => "Double-click to play in Music",
                FileKind::Film => "Double-click to play in Videos",
                FileKind::Image if pictures::is_picture(&item.entry.name) => "Double-click to see it in Pictures",
                FileKind::Archive if Format::of(&item.entry.name).is_some() => "Double-click to look inside",
                _ => "",
            };
            if !hint.is_empty() {
                ui.canvas.label(Rect::new(pad, y, inner_w, 18), hint, Font::Ui, t.accent);
            } else if p.is_binary {
                ui.canvas.label(Rect::new(pad, y, inner_w, 18), "Binary file (no text preview)", Font::Ui, t.muted);
            } else if p.lines.is_empty() {
                ui.canvas.label(Rect::new(pad, y, inner_w, 18), "(Empty file)", Font::Ui, t.muted);
            } else {
                let box_h = (r.bottom() - y - 10).max(40);
                let box_r = Rect::new(pad, y, inner_w, box_h);
                ui.canvas.round(box_r, 6, t.window);
                ui.canvas.outline(box_r, 6, t.border);
                let bclip = ui.canvas.set_clip(box_r.inset(6).intersect(ui.canvas.clip()));
                let mut ly = box_r.y + 6;
                for line in &p.lines {
                    if ly + MONO_H > box_r.bottom() - 4 {
                        break;
                    }
                    ui.canvas.text(box_r.x + 6, ly, line, Font::Mono, t.text);
                    ly += MONO_H;
                }
                if p.truncated && ly + MONO_H < box_r.bottom() {
                    ui.canvas.text(box_r.x + 6, ly, "...", Font::Mono, t.muted);
                }
                ui.canvas.set_clip(bclip);
            }
        }
    }

    ui.canvas.set_clip(clip);
}

/// Draws the bottom status bar.
pub fn draw_status_bar(
    ui: &mut Ui,
    r: Rect,
    status: &Result<String, String>,
    right_info: &str,
) {
    let t = ui.theme;
    ui.canvas.fill(r, t.sidebar);
    ui.canvas.fill(Rect::new(r.x, r.y, r.w, 1), t.border);

    let rw = Font::Ui.width(right_info) + 12;
    let (text, color) = match status {
        Ok(s) => (s.as_str(), t.muted),
        Err(s) => (s.as_str(), t.amber),
    };
    ui.canvas.label(
        Rect::new(r.x + 12, r.y, (r.w - rw - 24).max(40), r.h),
        text,
        Font::Ui,
        color,
    );
    ui.canvas.label(
        Rect::new(r.right() - rw - 8, r.y, rw, r.h),
        right_info,
        Font::Ui,
        t.muted,
    );
}

/// A button that shows whether it is switched on.
pub fn pill(ui: &mut Ui, r: Rect, label: &str, active: bool) -> bool {
    let t = ui.theme;
    if !active {
        return ui.button(r, label, true);
    }
    ui.canvas.round(r, 7, t.accent_soft);
    ui.canvas.outline(r, 7, t.accent);
    ui.canvas.centered(r, label, Font::Ui, t.text);
    ui.pressed(r).is_some()
}

pub fn ellipsize(text: &str, max_w: i32) -> String {
    if Font::Ui.width(text) <= max_w {
        return String::from(text);
    }
    let mut out = String::new();
    for c in text.chars() {
        out.push(c);
        if Font::Ui.width(&out) + Font::Ui.width("...") > max_w {
            out.pop();
            break;
        }
    }
    out.push_str("...");
    out
}
