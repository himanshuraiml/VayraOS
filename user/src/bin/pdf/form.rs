//! Interactive AcroForm controls, keyboard focus, editing, and pending-fill queue.

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;
use vayra_user::gfx::{Font, Rect};
use vayra_user::pdf::{FieldKind, FillFailure, FormEntry, FormField, LookData, Place};
use vayra_user::ui::{self, key, Event, Field, Key, Ui};
use vayra_user::windows::Cursor;

use crate::coords::place_to_rect;

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Focus {
    pub page: usize,
    pub id: u32,
}

pub struct ChoiceMenu {
    pub field_id: u32,
    pub page: usize,
    pub place: Place,
    pub options: Vec<String>,
    pub selected: usize,
    pub first: usize,
}

pub struct TextEdit {
    pub field_id: u32,
    pub field: Field,
    pub orig: String,
    pub most: Option<usize>,
}

pub struct MultiEdit {
    pub field_id: u32,
    pub text: String,
    pub orig: String,
    pub cursor: usize,
    pub most: Option<usize>,
    pub name: String,
    pub scroll_y: i32,
    pub want_col: Option<i32>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum MultiAction {
    None,
    Done,
    Cancel,
    Save,
}

pub enum TabResult {
    Focused(Focus),
    NeedLook(usize),
    None,
}

pub struct FormState {
    pub focus: Option<Focus>,
    /// Single-line text editor overlaid on the focused text field (or `free` choice field).
    pub text_edit: Option<TextEdit>,
    /// Multi-line text editor dialog.
    pub multi_edit: Option<MultiEdit>,
    /// Choice popup menu.
    pub choice: Option<ChoiceMenu>,
    /// Queued entries waiting for an in-flight `FILL` or reader reload.
    pub pending: Vec<(u32, FormEntry)>,
    /// Field IDs sent in the current `FILL` request so failure/OOM reverts only those.
    pub in_flight_ids: Vec<u32>,
    pub filling: bool,
    pub dirty: bool,
    pub want_focus_scroll: Option<Focus>,
    /// Locally shown values paired with the `doc_gen` where they were applied (`0` = not yet applied).
    pub local_values: BTreeMap<u32, (u64, FormEntry)>,
}

impl Default for FormState {
    fn default() -> Self {
        Self::new()
    }
}

impl FormState {
    pub fn new() -> Self {
        Self {
            focus: None,
            text_edit: None,
            multi_edit: None,
            choice: None,
            pending: Vec::new(),
            in_flight_ids: Vec::new(),
            filling: false,
            dirty: false,
            want_focus_scroll: None,
            local_values: BTreeMap::new(),
        }
    }

    pub fn has_keyboard(&self) -> bool {
        self.text_edit.is_some() || self.multi_edit.is_some() || self.choice.is_some()
    }

    pub fn is_dirty_edit(&self) -> bool {
        let t_dirty = self.text_edit.as_ref().is_some_and(|e| {
            let cut = clip_most(&e.field.text, e.most);
            cut != e.orig
        });
        let m_dirty = self.multi_edit.as_ref().is_some_and(|e| {
            let cut = clip_most(&e.text, e.most);
            cut != e.orig
        });
        t_dirty || m_dirty
    }

    pub fn has_unsaved_work(&self, reloading: bool) -> bool {
        self.dirty || self.filling || reloading || !self.pending.is_empty() || self.is_dirty_edit()
    }

    pub fn queue(&mut self, id: u32, entry: FormEntry) {
        self.local_values.insert(id, (0, entry.clone()));
        self.pending.retain(|(fid, _)| *fid != id);
        self.pending.push((id, entry));
    }

    /// Stamps local values that were sent in the finished `FILL` with the new `doc_gen`.
    pub fn mark_applied_gen(&mut self, gen: u64) {
        for id in self.in_flight_ids.drain(..) {
            if let Some((g, _)) = self.local_values.get_mut(&id) {
                if *g == 0 {
                    *g = gen;
                }
            }
        }
        // Clear any radio On(false) stamps matching the same batch once applied at `gen`.
        for (g, entry) in self.local_values.values_mut() {
            if *g == 0 && matches!(entry, FormEntry::On(false)) {
                *g = gen;
            }
        }
    }

    /// Drops local values that were sent in the failed `FILL` (keeping newer queued edits).
    pub fn revert_in_flight(&mut self) {
        let queued: Vec<u32> = self.pending.iter().map(|(id, _)| *id).collect();
        for id in self.in_flight_ids.drain(..) {
            if !queued.contains(&id) {
                self.local_values.remove(&id);
            }
        }
    }

    /// Clears applied local values for fields belonging to a page that just redrew at `doc_gen`.
    pub fn clear_drawn_page(&mut self, look: &LookData, doc_gen: u64) {
        for f in &look.fields {
            let remove = self.local_values.get(&f.id).is_some_and(|&(g, _)| g != 0 && g <= doc_gen);
            if remove {
                self.local_values.remove(&f.id);
            }
        }
    }

    pub fn fill_error_message(why: FillFailure) -> &'static str {
        match why {
            FillFailure::Locked => "Forms in PDFs with a password cannot be filled in yet",
            FillFailure::Signed => "This PDF is signed. Filling it in would break the signature.",
            FillFailure::Damaged => "This PDF is damaged. Its form cannot be filled in.",
            FillFailure::ReadOnly => "This field cannot be changed.",
            FillFailure::TooLarge => "This entry was not kept. Save the file and open it again to go on.",
        }
    }

    pub fn blur(&mut self, commit: bool) {
        if let Some(ed) = self.text_edit.take() {
            if commit {
                let text = clip_most(&ed.field.text, ed.most);
                if text != ed.orig {
                    self.queue(ed.field_id, FormEntry::Text(text));
                }
            }
        }
        self.choice = None;
    }

    pub fn commit_multi(&mut self) {
        if let Some(ed) = self.multi_edit.take() {
            let text = clip_most(&ed.text, ed.most);
            if text != ed.orig {
                self.queue(ed.field_id, FormEntry::Text(text));
            }
        }
    }

    pub fn commit_active(&mut self) {
        self.blur(true);
        self.commit_multi();
    }

    pub fn activate_field(&mut self, page: usize, f: &FormField, same_group_radios: &[u32]) {
        if f.read_only {
            return;
        }
        let switching_text = self.text_edit.as_ref().is_some_and(|e| e.field_id != f.id);
        let switching_choice = self.choice.as_ref().is_some_and(|c| c.field_id != f.id);
        if switching_text || switching_choice {
            self.blur(true);
        }
        self.focus = Some(Focus { page, id: f.id });
        match &f.kind {
            FieldKind::Text { value, lines: true, most, .. } => {
                let cur = self.effective_text(f.id, value);
                let len = cur.len();
                self.multi_edit = Some(MultiEdit {
                    field_id: f.id,
                    orig: cur.clone(),
                    text: cur,
                    cursor: len,
                    most: *most,
                    name: f.name.clone(),
                    scroll_y: 0,
                    want_col: None,
                });
            }
            FieldKind::Text { value, lines: false, secret, most } => {
                // Clicking inside the field already being edited keeps the typed text.
                if self.text_edit.as_ref().is_none_or(|e| e.field_id != f.id) {
                    let cur = self.effective_text(f.id, value);
                    self.text_edit = Some(TextEdit {
                        field_id: f.id,
                        field: Field::holding(&cur, *secret),
                        orig: cur,
                        most: *most,
                    });
                }
            }
            FieldKind::Check { on } => {
                let cur = match self.local_values.get(&f.id) {
                    Some((_, FormEntry::On(v))) => *v,
                    _ => *on,
                };
                self.queue(f.id, FormEntry::On(!cur));
            }
            FieldKind::Radio { .. } => {
                for &other_id in same_group_radios {
                    if other_id != f.id {
                        self.local_values.insert(other_id, (0, FormEntry::On(false)));
                    }
                }
                self.queue(f.id, FormEntry::On(true));
            }
            FieldKind::Choice { options, chosen, value, free } => {
                if *free && self.text_edit.as_ref().is_none_or(|e| e.field_id != f.id) {
                    let cur = self.effective_text(f.id, value);
                    self.text_edit = Some(TextEdit {
                        field_id: f.id,
                        field: Field::holding(&cur, false),
                        orig: cur,
                        most: None,
                    });
                }
                if !options.is_empty() {
                    let sel = match self.local_values.get(&f.id) {
                        Some((_, FormEntry::Choose(i))) => (*i).min(options.len() - 1),
                        _ => chosen.unwrap_or(0).min(options.len() - 1),
                    };
                    self.choice = Some(ChoiceMenu {
                        field_id: f.id,
                        page,
                        place: f.place,
                        options: options.clone(),
                        selected: sel,
                        first: sel.saturating_sub(2),
                    });
                }
            }
        }
    }

    pub fn effective_text(&self, id: u32, fallback: &str) -> String {
        match self.local_values.get(&id) {
            Some((_, FormEntry::Text(s))) => s.clone(),
            _ => String::from(fallback),
        }
    }

    fn focus_field(&mut self, page: usize, f: &FormField) -> TabResult {
        let foc = Focus { page, id: f.id };
        self.focus = Some(foc);
        self.want_focus_scroll = Some(foc);
        if let FieldKind::Text { value, lines: false, secret, most } = &f.kind {
            let cur = self.effective_text(f.id, value);
            self.text_edit = Some(TextEdit {
                field_id: f.id,
                field: Field::holding(&cur, *secret),
                orig: cur,
                most: *most,
            });
        }
        TabResult::Focused(foc)
    }

    pub fn tab_next<'a>(
        &mut self,
        back: bool,
        current_page: usize,
        page_count: usize,
        mut get_look: impl FnMut(usize) -> Option<&'a LookData>,
        mut is_look_bad: impl FnMut(usize) -> bool,
    ) -> TabResult {
        self.blur(true);
        if page_count == 0 {
            return TabResult::None;
        }
        let start_page = self.focus.map_or(current_page, |f| f.page).min(page_count - 1);

        // 1. Remaining editable fields on the starting page.
        if let Some(l) = get_look(start_page) {
            let editable: Vec<&FormField> = l.fields.iter().filter(|f| !f.read_only).collect();
            let picked = match self.focus.filter(|f| f.page == start_page) {
                Some(foc) => match editable.iter().position(|f| f.id == foc.id) {
                    Some(i) if back => (i > 0).then(|| editable[i - 1]),
                    Some(i) => editable.get(i + 1).copied(),
                    None => if back { editable.last().copied() } else { editable.first().copied() },
                },
                None => if back { editable.last().copied() } else { editable.first().copied() },
            };
            if let Some(f) = picked {
                return self.focus_field(start_page, f);
            }
        } else if !is_look_bad(start_page) {
            return TabResult::NeedLook(start_page);
        }

        // 2. Walk subsequent pages, stopping to look at the first unlooked page before wrapping.
        for step in 1..page_count {
            let p = if back { (start_page + page_count - step) % page_count } else { (start_page + step) % page_count };
            if let Some(l) = get_look(p) {
                let f = if back {
                    l.fields.iter().rev().find(|f| !f.read_only)
                } else {
                    l.fields.iter().find(|f| !f.read_only)
                };
                if let Some(f) = f {
                    return self.focus_field(p, f);
                }
            } else if !is_look_bad(p) {
                return TabResult::NeedLook(p);
            }
        }

        // 3. Wrap back to the starting page if it has any editable field.
        if let Some(l) = get_look(start_page) {
            let f = if back {
                l.fields.iter().rev().find(|f| !f.read_only)
            } else {
                l.fields.iter().find(|f| !f.read_only)
            };
            if let Some(f) = f {
                return self.focus_field(start_page, f);
            }
        }
        TabResult::None
    }

    /// Continues a deferred Tab jump once `page` has been looked at.
    pub fn tab_continue<'a>(&mut self, page: usize, back: bool, look: &'a LookData) -> Option<Focus> {
        let f = if back {
            look.fields.iter().rev().find(|f| !f.read_only)
        } else {
            look.fields.iter().find(|f| !f.read_only)
        }?;
        match self.focus_field(page, f) {
            TabResult::Focused(foc) => Some(foc),
            _ => None,
        }
    }

    /// Draws the multiline editor dialog; returns what action closed it (if any).
    pub fn draw_multi_dialog(&mut self, ui: &mut Ui) -> MultiAction {
        let Some(mut ed) = self.multi_edit.take() else { return MultiAction::None };
        let title = if ed.name.is_empty() { "Edit field" } else { &ed.name };
        let mut inside = ui.dialog(260, title);
        let row = inside.cut_bottom(34);
        let box_r = inside.inset(2);
        let inner = box_r.inset(8);
        let lh = Font::Ui.height() + 2;
        let vis_lines = (inner.h / lh).max(1) as usize;
        let wrap_w = inner.w.max(40);

        let mut lines = wrap_lines(&ed.text, wrap_w);
        let mut moved_vertically = false;
        let mut action = MultiAction::None;

        if let Event::Wheel(steps) = ui.event {
            let max_scroll = lines.len().saturating_sub(vis_lines) as i32;
            ed.scroll_y = (ed.scroll_y + steps).clamp(0, max_scroll);
        }
        if let Event::Down { x, y, .. } = ui.event {
            if inner.contains(x, y) && !lines.is_empty() {
                let row_idx = ((y - inner.y) / lh + ed.scroll_y).clamp(0, lines.len().saturating_sub(1) as i32) as usize;
                let (s, e) = lines[row_idx];
                ed.cursor = s + byte_at_x(&ed.text[s..e], x - inner.x);
                ed.want_col = None;
            }
        }
        if let Some(k) = ui.key() {
            match k.code {
                key::ESC => action = MultiAction::Cancel,
                key::ENTER if k.ctrl() => action = MultiAction::Done,
                _ if k.shortcut() == Some(b's') => action = MultiAction::Save,
                key::ENTER => {
                    if ed.most.is_none_or(|m| ed.text.chars().count() < m) {
                        ed.text.insert(ed.cursor, '\n');
                        ed.cursor += 1;
                        ed.want_col = None;
                        lines = wrap_lines(&ed.text, wrap_w);
                    }
                }
                key::UP | key::DOWN => {
                    let (li, cx) = cursor_visual_pos(&ed.text, &lines, ed.cursor);
                    let target_x = ed.want_col.unwrap_or(cx);
                    ed.want_col = Some(target_x);
                    moved_vertically = true;
                    let next_li = if k.code == key::UP { li.saturating_sub(1) } else { (li + 1).min(lines.len().saturating_sub(1)) };
                    let (s, e) = lines[next_li];
                    ed.cursor = s + byte_at_x(&ed.text[s..e], target_x);
                }
                key::HOME => {
                    let (li, _) = cursor_visual_pos(&ed.text, &lines, ed.cursor);
                    ed.cursor = lines[li].0;
                    ed.want_col = None;
                }
                key::END => {
                    let (li, _) = cursor_visual_pos(&ed.text, &lines, ed.cursor);
                    ed.cursor = lines[li].1;
                    ed.want_col = None;
                }
                _ => {
                    let before = ed.cursor;
                    let before_len = ed.text.len();
                    edit_multi_key(&mut ed.text, &mut ed.cursor, k, ed.most);
                    if ed.cursor != before || ed.text.len() != before_len {
                        ed.want_col = None;
                        lines = wrap_lines(&ed.text, wrap_w);
                    }
                }
            }
        }

        // Keep the cursor line visible whenever the text or cursor changes.
        let (cur_li, cur_x) = cursor_visual_pos(&ed.text, &lines, ed.cursor);
        let max_scroll = lines.len().saturating_sub(vis_lines) as i32;
        if ui.key().is_some() || matches!(ui.event, Event::Down { .. }) || moved_vertically {
            if (cur_li as i32) < ed.scroll_y {
                ed.scroll_y = cur_li as i32;
            } else if cur_li as i32 >= ed.scroll_y + vis_lines as i32 {
                ed.scroll_y = cur_li as i32 - vis_lines as i32 + 1;
            }
        }
        ed.scroll_y = ed.scroll_y.clamp(0, max_scroll);

        ui.takes_text();
        ui.canvas.round(box_r, 6, ui.theme.sidebar);
        ui.canvas.outline(box_r, 6, ui.theme.accent);
        let clip = ui.canvas.clip();
        ui.canvas.set_clip(inner.intersect(clip));
        let start_li = ed.scroll_y as usize;
        for (row_i, &(s, e)) in lines.iter().enumerate().skip(start_li).take(vis_lines) {
            let y = inner.y + (row_i - start_li) as i32 * lh;
            ui.canvas.text(inner.x, y, &ed.text[s..e], Font::Ui, ui.theme.text);
            if row_i == cur_li {
                ui.canvas.fill(Rect::new(inner.x + cur_x, y, 2, Font::Ui.height()), ui.theme.accent);
            }
        }
        ui.canvas.set_clip(clip);

        if ui.main_button(Rect::new(row.right() - 104, row.y, 104, row.h), "Done", 0x25_63EB) {
            action = MultiAction::Done;
        }
        if ui.button(Rect::new(row.right() - 216, row.y, 104, row.h), "Cancel", true) {
            action = MultiAction::Cancel;
        }

        match action {
            MultiAction::Done | MultiAction::Save => {
                let text = clip_most(&ed.text, ed.most);
                if text != ed.orig {
                    self.queue(ed.field_id, FormEntry::Text(text));
                }
            }
            MultiAction::Cancel => {}
            MultiAction::None => self.multi_edit = Some(ed),
        }
        action
    }

    /// Draws fields on `page` and handles inline `ui::Field` / dropdown keyboard input.
    pub fn draw_page_fields(&mut self, ui: &mut Ui, look: &LookData, size: (f32, f32), page_r: Rect, scale: f32, turns: u8) {
        let t = ui.theme;
        for f in &look.fields {
            if f.read_only {
                continue;
            }
            let r = place_to_rect(size, page_r, scale, turns, f.place);
            ui.cursor(r, match f.kind {
                FieldKind::Text { .. } => Cursor::Text,
                _ => Cursor::Pointer,
            });
            let focused = self.focus == Some(Focus { page: look.page, id: f.id });
            let editing_here = self.text_edit.as_ref().is_some_and(|e| e.field_id == f.id);
            if editing_here {
                let mut commit = false;
                let mut cancel = false;
                if let Some(k) = ui.key() {
                    match k.code {
                        key::ENTER => commit = true,
                        key::ESC => cancel = true,
                        _ => {}
                    }
                }
                if commit {
                    self.blur(true);
                } else if cancel {
                    self.blur(false);
                } else if let Some(ref mut ed) = self.text_edit {
                    let blocked = ed.most.is_some_and(|m| ed.field.text.chars().count() >= m)
                        && ui.key().is_some_and(|k| k.typed().is_some());
                    if blocked {
                        let held = ui.hold_event();
                        let _ = ui.field(r, &mut ed.field);
                        ui.event = held;
                    } else {
                        let _ = ui.field(r, &mut ed.field);
                    }
                }
            } else {
                // Soft tint over interactive fields, outline on the keyboard-focused one.
                ui.canvas.round_alpha(r, 2, t.accent, 28);
                if focused {
                    ui.canvas.outline(r, 2, t.accent);
                }
                // Reflect locally pending check/radio toggles immediately before reload.
                match (&f.kind, self.local_values.get(&f.id)) {
                    (FieldKind::Check { .. } | FieldKind::Radio { .. }, Some((_, FormEntry::On(true)))) => {
                        let m = (r.w.min(r.h) / 5).max(2);
                        ui.canvas.round_alpha(r.inset(m), 2, t.accent, 160);
                    }
                    _ => {}
                }
            }
        }
    }

    pub fn choice_popup_rect(&self, area: Rect, size: (f32, f32), page_r: Rect, scale: f32, turns: u8) -> Option<(usize, Rect)> {
        let menu = self.choice.as_ref()?;
        let anchor = place_to_rect(size, page_r, scale, turns, menu.place);
        let row_h = 26;
        let vis = menu.options.len().clamp(1, 6);
        let popup_h = vis as i32 * row_h + 4;
        let popup_w = anchor.w.max(120);
        let py = if anchor.bottom() + popup_h <= area.bottom() { anchor.bottom() } else { (anchor.y - popup_h).max(area.y) };
        Some((menu.page, Rect::new(anchor.x, py, popup_w, popup_h)))
    }

    /// Draws the open choice popup menu and handles its keyboard/wheel/click input.
    pub fn draw_choice_menu(&mut self, ui: &mut Ui, size: (f32, f32), page_r: Rect, scale: f32, turns: u8, page: usize) -> bool {
        let Some((_, pr)) = self.choice_popup_rect(ui.area, size, page_r, scale, turns).filter(|&(p, _)| p == page) else {
            return false;
        };
        let Some(ref mut menu) = self.choice else { return false };
        let row_h = 26;
        let vis = menu.options.len().clamp(1, 6);

        let mut pick: Option<usize> = None;
        let mut close = false;
        if let Event::Wheel(steps) = ui.event {
            let by = steps as isize;
            menu.first = menu.first.saturating_add_signed(by).min(menu.options.len().saturating_sub(vis));
        }
        if let Some(k) = ui.key() {
            match k.code {
                key::UP => {
                    menu.selected = menu.selected.saturating_sub(1);
                    menu.first = ui::scroll_to(menu.first, vis, menu.selected);
                }
                key::DOWN => {
                    menu.selected = (menu.selected + 1).min(menu.options.len().saturating_sub(1));
                    menu.first = ui::scroll_to(menu.first, vis, menu.selected);
                }
                key::ENTER => pick = Some(menu.selected),
                key::ESC => close = true,
                _ => {}
            }
        }

        let t = ui.theme;
        ui.canvas.round(pr, 6, t.card);
        ui.canvas.outline(pr, 6, t.border);
        for i in 0..vis {
            let idx = menu.first + i;
            let Some(opt) = menu.options.get(idx) else { break };
            let rr = Rect::new(pr.x + 2, pr.y + 2 + i as i32 * row_h, pr.w - 4, row_h);
            if idx == menu.selected {
                ui.canvas.round(rr, 4, t.accent_soft);
            }
            ui.canvas.label(rr.inset(4), opt, Font::Ui, t.text);
            if ui.pressed(rr).is_some() {
                pick = Some(idx);
            }
        }
        if let Some(idx) = pick {
            let id = menu.field_id;
            self.choice = None;
            self.text_edit = None;
            self.queue(id, FormEntry::Choose(idx));
            return true;
        }
        if close {
            self.choice = None;
            return true;
        }
        false
    }
}

fn clip_most(text: &str, most: Option<usize>) -> String {
    match most {
        Some(m) => text.chars().take(m).collect(),
        None => String::from(text),
    }
}

/// Wraps paragraphs at word boundaries (or character boundaries for long words) to fit `max_w`.
fn wrap_lines(text: &str, max_w: i32) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut para_start = 0usize;
    loop {
        let rel_nl = text[para_start..].find('\n');
        let para_end = rel_nl.map_or(text.len(), |i| para_start + i);
        let mut s = para_start;
        if s == para_end {
            out.push((s, s));
        } else {
            while s < para_end {
                let slice = &text[s..para_end];
                let fit = Font::Ui.fitting(slice, max_w);
                if fit >= slice.len() {
                    out.push((s, para_end));
                    break;
                }
                let first_len = slice.chars().next().map_or(1, char::len_utf8);
                let mut take = fit.max(first_len);
                if let Some(sp) = slice[..take].rfind(' ') {
                    if sp > 0 {
                        take = sp + 1;
                    }
                }
                out.push((s, s + take));
                s += take;
            }
        }
        match rel_nl {
            Some(i) => para_start += i + 1,
            None => break,
        }
    }
    if out.is_empty() {
        out.push((0, 0));
    }
    out
}

fn cursor_visual_pos(text: &str, lines: &[(usize, usize)], cursor: usize) -> (usize, i32) {
    for (i, &(s, e)) in lines.iter().enumerate() {
        let next_start = lines.get(i + 1).map(|&(ns, _)| ns);
        let is_soft_wrap = next_start == Some(e);
        if cursor >= s && (cursor < e || (!is_soft_wrap && cursor == e)) {
            return (i, Font::Ui.width(&text[s..cursor]));
        }
    }
    let last = lines.len().saturating_sub(1);
    let (s, e) = lines[last];
    (last, Font::Ui.width(&text[s..cursor.clamp(s, e)]))
}

fn byte_at_x(line: &str, x: i32) -> usize {
    if x <= 0 {
        return 0;
    }
    let mut best = 0usize;
    let mut prev_w = 0i32;
    for (idx, ch) in line.char_indices() {
        let end = idx + ch.len_utf8();
        let w = Font::Ui.width(&line[..end]);
        if w >= x {
            return if x - prev_w <= w - x { idx } else { end };
        }
        prev_w = w;
        best = end;
    }
    best
}

fn edit_multi_key(text: &mut String, cursor: &mut usize, k: Key, most: Option<usize>) {
    let before = text[..*cursor].chars().next_back().map_or(0, char::len_utf8);
    let after = text[*cursor..].chars().next().map_or(0, char::len_utf8);
    match k.code {
        key::BACKSPACE if *cursor > 0 => {
            *cursor -= before;
            text.drain(*cursor..*cursor + before);
        }
        key::DELETE if *cursor < text.len() => {
            text.drain(*cursor..*cursor + after);
        }
        key::LEFT => *cursor -= before,
        key::RIGHT => *cursor += after,
        _ => {
            if let Some(c) = k.typed() {
                if most.is_none_or(|m| text.chars().count() < m) {
                    let mut utf8 = [0; 4];
                    let s = c.encode_utf8(&mut utf8);
                    text.insert_str(*cursor, s);
                    *cursor += s.len();
                }
            }
        }
    }
}
