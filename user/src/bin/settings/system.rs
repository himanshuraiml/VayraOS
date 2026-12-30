//! System pages: Password, App Permissions, Date & Time, Storage, Software Update and About.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use new_os_hal::keyboard::LAYOUTS;
use vayra_user::files::{DiskState, FileError, FsError};
use vayra_user::form::{self, Page};
use vayra_user::gfx::{Font, Rect};
use vayra_user::settings::{FileAccess, Name};
use vayra_user::ui::{self, key, Event, Field};
use vayra_user::updates::Phase;
use vayra_user::windows::{request, APPS};
use vayra_user::*;

use crate::{tell_desktop, Place, Settings, LOOK_MS};

const MIN_PASSWORD: usize = 4;
const MAX_NOTE_LINES: usize = 80;
const NOTE_LINE_H: i32 = 19;

pub(crate) fn empty_fields() -> [Field; 3] {
    [Field::secret(), Field::secret(), Field::secret()]
}

fn password_strength(pw: &str) -> (&'static str, i32, u32) {
    let chars = pw.chars().count();
    let has_upper = pw.chars().any(|c| c.is_ascii_uppercase());
    let has_lower = pw.chars().any(|c| c.is_ascii_lowercase());
    let has_digit = pw.chars().any(|c| c.is_ascii_digit());
    let has_other = pw.chars().any(|c| !c.is_ascii_alphanumeric());
    let classes = has_upper as u8 + has_lower as u8 + has_digit as u8 + has_other as u8;
    if chars < MIN_PASSWORD {
        ("Too short", 18, 0xDC_2626)
    } else if chars < 8 || classes <= 1 && chars < 10 {
        ("Weak", 35, 0xD9_7706)
    } else if chars >= 12 && classes >= 2 || chars >= 16 {
        ("Strong", 100, 0x05_9669)
    } else {
        ("Fair", 65, 0x25_63EB)
    }
}

impl Settings {
    pub(crate) fn password(&mut self, p: &mut Page) {
        let t = p.theme();
        let (state, icon_colors) = match self.disk {
            DiskState { encrypted: false, .. } => ("This disk is not encrypted", (0x94_A3B8, 0x47_5569)),
            DiskState { has_password: false, .. } => ("No password", (0xFB_BF24, 0xD9_7706)),
            _ => ("Protected with your password", (0x34_D399, 0x05_9669)),
        };
        let about = match self.disk {
            DiskState { encrypted: false, .. } => "So it cannot have a password.",
            DiskState { has_password: false, .. } => "Anyone can use this computer.",
            DiskState { open_to_changes: true, .. } => "Too full to notice changes by others. Make room and restart.",
            _ => "Your files are encrypted.",
        };
        let r = p.card(68);
        p.ui.canvas.tile(Rect::new(r.x, r.y, 40, 40), "lock", icon_colors);
        p.ui.canvas.label(Rect::new(r.x + 54, r.y, (r.w - 54).max(0), 20), state, Font::Strong, t.text);
        p.ui.canvas.label(Rect::new(r.x + 54, r.y + 20, (r.w - 54).max(0), 20), about, Font::Small, t.muted);
        if !self.disk.encrypted {
            return p.note("Disks from the first versions stay as they are. New ones are encrypted.");
        }
        let first = !self.disk.has_password as usize;
        self.active = self.active.max(first);
        let labels = ["Old password", "New password", "Once more"];
        let mut enter = false;
        let mut to = self.active;
        let last = labels.len() - 1;
        let is_typed_here = !self.search_focused;
        if let Some(k) = p.ui.key().filter(|k| is_typed_here && k.code == key::TAB) {
            to = match k.shift() {
                true if to <= first => last,
                true => to - 1,
                false if to >= last => first,
                false => to + 1,
            };
        }
        p.caption(if self.disk.has_password { "Change the password" } else { "Set a password" });
        p.group(labels.len() - first);
        for (i, label) in labels.iter().enumerate().skip(first) {
            let (row, _) = p.row();
            p.ui.canvas.label(Rect::new(row.x, row.y, 116, row.h), label, Font::Ui, t.text);
            let w = (row.w - 120).min(300).max(60);
            let r = Rect::new(row.right() - w, row.y + 6, w, 32);
            if p.ui.pressed(r).is_some() {
                to = i;
            }
            match i == self.active && to == i && is_typed_here {
                true => enter = p.ui.field(r, &mut self.fields[i]),
                false => p.ui.draw_field(r, &self.fields[i], i == to && is_typed_here),
            }
        }
        if enter && self.active < last {
            to = self.active + 1;
            enter = false;
        }
        self.active = to;

        // Live strength and mismatch hints.
        let new_pw = &self.fields[1].text;
        let again_pw = &self.fields[2].text;
        if !new_pw.is_empty() {
            let (word, pct, color) = password_strength(new_pw);
            let bar_row = p.button_row();
            let bar_w = (bar_row.w - 140).clamp(60, 180);
            let track = Rect::new(bar_row.x + 14, bar_row.y + 11, bar_w, 6);
            p.ui.canvas.round(track, 3, t.line);
            let fill_w = (track.w * pct / 100).max(6).min(track.w);
            p.ui.canvas.round(Rect { w: fill_w, ..track }, 3, color);
            p.ui.canvas.label(Rect::new(track.right() + 10, bar_row.y + 4, 100, 20), word, Font::Small, t.muted);
        }
        if !again_pw.is_empty() && again_pw != new_pw {
            p.note("The new passwords are different.");
        } else if !again_pw.is_empty() && again_pw == new_pw && new_pw.chars().count() >= MIN_PASSWORD {
            let row = p.button_row();
            p.ui.canvas.label(Rect::new(row.x + 14, row.y + 4, (row.w - 28).max(0), 20), "Passwords match.", Font::Small, t.green);
        }

        let row = p.button_row();
        let label = if self.disk.has_password { "Change" } else { "Set" };
        if p.ui.main_button(Rect::new(row.right() - 104, row.y, 104, 32), label, t.button) || enter {
            self.change_password();
        }
        p.note("It is asked for at the start and after Windows key + L. Nobody can recover a forgotten password.");
        if self.disk.has_password {
            p.group(2);
            if p.action("Lock now", false) {
                tell_desktop(request::LOCK, 0);
            }
            if p.action("Remove the password", true) {
                self.fields[1..].fill_with(Field::secret);
                self.apply("");
            }
            p.note("To remove it, enter the old password above first.");
        }
    }

    fn change_password(&mut self) {
        let new = self.fields[1].text.clone();
        if new != self.fields[2].text {
            self.message = "The new passwords are different.".into();
        } else if new.chars().count() < MIN_PASSWORD {
            self.message = format!("At least {MIN_PASSWORD} characters, please.");
        } else {
            self.apply(&new);
        }
    }

    fn apply(&mut self, new: &str) {
        self.message = match files::set_password(&self.fields[0].text, new) {
            Ok(()) if new.is_empty() => "The password was removed.".into(),
            Ok(()) => "The password was set.".into(),
            Err(FileError::Fs(FsError::Denied)) => "The old password is wrong.".into(),
            Err(e) => format!("Nothing was changed: {e}"),
        };
        self.disk = files::disk_state().unwrap_or_default();
        self.fields = empty_fields();
        self.active = 0;
    }

    pub(crate) fn apps(&mut self, p: &mut Page) {
        let Some(i) = self.app else { return self.app_list(p) };
        let mut access = self.access[i];
        p.caption("Files");
        p.group(FileAccess::CHOICES.len());
        let about = ["What you open with it", "Your folder Documents", "The whole disk"];
        for ((files, name), about) in FileAccess::CHOICES.into_iter().zip(about) {
            if p.choice(name, about, access.files == files) {
                access.files = files;
            }
        }
        p.caption("Network");
        p.group(1);
        if p.toggle("Internet", access.internet) {
            access.internet ^= true;
        }
        p.note("Changes count at once.");
        if APPS[i].name == "browser" {
            p.note("It can always save downloads in Documents/Downloads. Files that you send are chosen in Files; it sees no others.");
        }
        if access != self.access[i] {
            self.access[i] = access;
            self.keep(settings::save_access(&APPS[i], access));
            tell_desktop(request::ACCESS, i as i32);
        }
    }

    fn app_list(&mut self, p: &mut Page) {
        let offered = |a: &windows::AppInfo| a.access.files != FileAccess::Settings;
        p.group(APPS.iter().filter(|a| offered(a)).count());
        for (i, app) in APPS.iter().enumerate().filter(|a| offered(a.1)) {
            let access = self.access[i];
            let files = FileAccess::CHOICES.iter().find(|c| c.0 == access.files).map_or("", |c| c.1);
            let value = match access.internet {
                true => format!("{files}, Internet"),
                false => files.into(),
            };
            if p.link(|ui, r| ui.canvas.icon(r, app.icon, ui.theme), app.title, &value) {
                self.app = Some(i);
            }
        }
        p.note("Each app can use only the files and the network that it is allowed to.");
    }

    pub(crate) fn time(&mut self, p: &mut Page) {
        if p.ui.event == Event::None {
            p.ui.wake_in(1000);
        }
        let now = time::local(self.zone);
        let t = p.theme();
        let inside = p.card(108);
        p.ui.canvas.centered(Rect::new(inside.x, inside.y, inside.w, 52), &time::clock(now), Font::Huge, t.text);
        p.ui.canvas.centered(Rect::new(inside.x, inside.y + 54, inside.w, 22), &time::date(now), Font::Ui, t.muted);
        p.group(1);
        let at = time::ZONES.iter().position(|z| *z == self.zone).unwrap_or(0);
        let by = p.stepper("Time zone", &time::zone(self.zone), at > 0, at + 1 < time::ZONES.len());
        if by != 0 {
            self.zone = time::ZONES[at.saturating_add_signed(by as isize)];
            self.keep(settings::save_zone(self.zone));
            tell_desktop(request::ZONE, self.zone);
        }
        p.note("The difference to world time (UTC). Summer time is not added by itself.");
        p.caption("Keyboard");
        if let Some(i) = p.keyboards(self.keyboard) {
            self.keyboard = i;
            self.keep(settings::save_keyboard(i));
            self.second_keyboard = settings::load_second_keyboard();
            tell_desktop(request::KEYBOARD, 0);
        }
        p.group(1);
        let at = self.second_keyboard.map_or(0, |i| i + 1);
        let name = self.second_keyboard.map_or("None", |i| LAYOUTS[i].short);
        let by = p.stepper("Second keyboard", name, at > 0, at < LAYOUTS.len());
        if by != 0 {
            let next = |at: usize| at.saturating_add_signed(by as isize);
            let to = Some(next(at)).map(|to| if to == self.keyboard + 1 { next(to) } else { to });
            if let Some(to) = to.filter(|to| *to <= LAYOUTS.len()) {
                self.second_keyboard = to.checked_sub(1);
                self.keep(settings::save_second_keyboard(self.second_keyboard));
                tell_desktop(request::KEYBOARD, 0);
            }
        }
        p.note("Windows key + Space, or the sign in the bar, changes between the two. Windows key + K shows a keyboard on the screen.");
    }

    pub(crate) fn about(&mut self, p: &mut Page) {
        let t = p.theme();
        let r = p.card(156);
        p.ui.canvas.mark(Rect::new(r.x + r.w / 2 - 36, r.y, 72, 72), t);
        let device = if self.names[1].is_empty() { "VayraOS" } else { self.names[1].as_str() };
        p.ui.canvas.centered(Rect::new(r.x, r.y + 78, r.w, 28), device, Font::Title, t.text);
        let version = format!("VayraOS {}", system::RUNNING_VERSION);
        p.ui.canvas.centered(Rect::new(r.x, r.y + 108, r.w, 18), &version, Font::Small, t.muted);

        let (free, total) = memory();
        p.group(4);
        p.value("Version", system::RUNNING_VERSION);
        p.value("Processor", &format!("{} cores", cpu_count()));
        p.value("Memory", &format!("{} free of {}", ui::size(free), ui::size(total)));
        p.value("Disk encryption", if self.disk.encrypted { "On" } else { "Off" });

        p.group(2);
        for (name, value) in Name::ALL.into_iter().zip(&self.names) {
            let icon = if name == Name::User { "user" } else { "laptop" };
            if p.link(|ui, r| ui.canvas.tile(r, icon, Place::About.info().2), name.title(), value) {
                self.naming = Some((name, Field::new(value)));
            }
        }
        p.note("Your other devices see the name of this one.");
    }

    pub(crate) fn rename(&mut self, name: Name, text: &str) {
        self.keep(settings::save_name(name, text));
        self.names = Name::ALL.map(settings::load_name);
        if name == Name::Device {
            tell_desktop(request::DEVICE, 0);
        }
    }

    // --- Software Update ---

    pub(crate) fn look_at_update(&mut self) {
        match updates::status() {
            Ok(state) => {
                self.update = state;
                self.update_trouble.clear();
            }
            Err(e) => self.update_trouble = e,
        }
    }

    fn run_update_action(&mut self, result: Result<(), String>) {
        self.message = result.err().unwrap_or_default();
        self.look_at_update();
    }

    fn save_update_prefs(&mut self) {
        let saved = settings::save_update_check(self.update_auto_check)
            .and_then(|()| settings::save_update_download(self.update_auto_download));
        self.keep(saved);
        if let Err(e) = updates::set_prefs(self.update_auto_check, self.update_auto_download) {
            self.message = e;
        }
        self.look_at_update();
    }

    pub(crate) fn software_update(&mut self, p: &mut Page) {
        match p.ui.event {
            Event::Tick => self.look_at_update(),
            Event::None => p.ui.wake_in(LOOK_MS),
            _ => {}
        }
        let running = if self.update.running_version.is_empty() {
            String::from(system::RUNNING_VERSION)
        } else if self.update.running_number > 0 {
            format!("{} ({})", self.update.running_version, self.update.running_number)
        } else {
            self.update.running_version.clone()
        };
        if env::updates().is_none() {
            update_card(p, "softbus", Place::Update.info().2, "Not available", "Updates are not available on this device.", Some(system::RUNNING_VERSION), None, &[]);
            p.note("Automatic updates require an installed PC system with two copies of VayraOS.");
            return;
        }
        if !self.update_trouble.is_empty() && self.update.running_version.is_empty() {
            update_card(p, "alerts", (0xFB_BF24, 0xD9_7706), "Not available", &self.update_trouble, Some(system::RUNNING_VERSION), None, &[]);
            return;
        }
        if !self.update.has_key {
            update_card(p, "lock", (0x94_A3B8, 0x47_5569), "Not available", "No update key is built into this system.", Some(&running), None, &[]);
            return;
        }
        if self.update.given_up {
            let msg = match self.update.given_up_number {
                Some(n) => format!(
                    "Version {n} did not start and was not kept. You are using {}.",
                    self.update.running_version
                ),
                None => format!(
                    "The last update did not start and was not kept. You are using {}.",
                    self.update.running_version
                ),
            };
            update_card(p, "alerts", (0xFB_BF24, 0xD9_7706), "Previous update failed", &msg, None, None, &[]);
        }

        let (title, body, icon, colors, meter, actions): (&str, String, &str, (u32, u32), Option<i32>, &[(&str, bool)]) = match self.update.phase {
            Phase::Idle if self.update.trying => (
                "Checking this version",
                String::from("Waiting for this system to finish starting before updating."),
                "clock",
                (0xFB_923C, 0xEA_580C),
                None,
                &[("Check now", true)],
            ),
            Phase::Idle => (
                "Software Update",
                String::from("Press Check now to look for updates."),
                "softbus",
                Place::Update.info().2,
                None,
                &[("Check now", true)],
            ),
            Phase::Checking => (
                "Checking for updates ...",
                String::from("Contacting the update server."),
                "softbus",
                Place::Update.info().2,
                None,
                &[("Cancel", false)],
            ),
            Phase::UpToDate => {
                let checked = match self.update.checked_at {
                    Some(at) => {
                        let local = at.saturating_add_signed(self.zone as i64 * 60);
                        format!("Last checked: {}, {}", time::date(local), time::clock(local))
                    }
                    None if self.update.checked_clock_bad => {
                        String::from("Last checked just now (clock may be wrong).")
                    }
                    None => String::from("You have the latest version."),
                };
                ("Your computer is up to date", checked, "check", (0x34_D399, 0x05_9669), None, &[("Check now", true)])
            }
            Phase::Available => (
                "Update available",
                format!("Version {} is ready to download and install.", self.update.next_version),
                "softbus",
                Place::Update.info().2,
                None,
                &[("Download and install", true), ("Check now", false)],
            ),
            Phase::Downloading(pct) => (
                "Downloading update ...",
                format!("{}  -  {pct} %", self.update.next_version),
                "softbus",
                Place::Update.info().2,
                Some(pct as i32),
                &[("Cancel", false)],
            ),
            Phase::Ready => (
                "Update is ready",
                if self.update.next_version.is_empty() {
                    String::from("Restart to finish updating.")
                } else {
                    format!("VayraOS {} is ready. Restart to finish updating.", self.update.next_version)
                },
                "check",
                (0x34_D399, 0x05_9669),
                None,
                &[("Restart now", true)],
            ),
            Phase::Failed => {
                let why = if !self.update.reason.is_empty() {
                    self.update.reason.clone()
                } else if !self.update_trouble.is_empty() {
                    self.update_trouble.clone()
                } else {
                    String::from("Something went wrong.")
                };
                ("Update failed", why, "alerts", (0xFB_BF24, 0xD9_7706), None, &[("Check now", true)])
            }
        };

        let ver_line = format!("VayraOS {running}");
        let hit = update_card(p, icon, colors, title, &body, Some(&ver_line), meter, actions);
        match (self.update.phase, hit) {
            (Phase::Idle | Phase::UpToDate | Phase::Failed, Some(0)) => {
                self.run_update_action(updates::check());
            }
            (Phase::Available, Some(0)) => self.run_update_action(updates::install()),
            (Phase::Available, Some(1)) => self.run_update_action(updates::check()),
            (Phase::Checking | Phase::Downloading(_), Some(0)) => {
                self.run_update_action(updates::cancel());
            }
            (Phase::Ready, Some(0)) => tell_desktop(request::RESTART, 0),
            _ => {}
        }
        if self.update.phase == Phase::Ready {
            p.note("Otherwise, the new version is used the next time the computer starts.");
        }

        if !self.update.next_notes.is_empty()
            && matches!(self.update.phase, Phase::Available | Phase::Downloading(_) | Phase::Ready)
        {
            p.caption("Release notes");
            draw_notes(p, &self.update.next_notes);
        }

        p.caption("Automatic updates");
        p.group(2);
        if p.toggle("Check every day", self.update_auto_check) {
            self.update_auto_check = !self.update_auto_check;
            self.save_update_prefs();
        }
        if p.toggle("Download by itself", self.update_auto_download) {
            self.update_auto_download = !self.update_auto_download;
            self.save_update_prefs();
        }
        p.note("Checks 5 minutes after startup and once a day. Never restarts without asking.");
    }
}

pub(crate) fn storage(p: &mut Page) {
    let Ok(u) = files::usage() else {
        p.group(1);
        return p.value("Disk", "None");
    };
    let [free, total] = [u.free_blocks, u.total_blocks].map(|b| b * 4096);
    let used = total.saturating_sub(free);
    let percent = (used * 100 / total.max(1)) as i32;
    let t = p.theme();
    let r = p.card(116);
    p.ui.canvas.label(Rect { h: 22, ..r }, "Disk", Font::Strong, t.text);
    let text = format!("{} of {} used", ui::size(used), ui::size(total));
    let w = Font::Ui.width(&text).min((r.w - 48).max(0));
    p.ui.canvas.label(Rect::new(r.right() - w, r.y, w, 22), &text, Font::Ui, t.muted);
    p.meter(Rect::new(r.x, r.y + 34, r.w, 14), percent);

    // Legend with real used/free totals.
    let used_color = if percent > 90 { 0xF4_3F5E } else { t.button };
    let ly = r.y + 62;
    p.ui.canvas.circle(r.x + 5, ly + 8, 5, used_color);
    let used_lbl = format!("Used: {}", ui::size(used));
    let used_w = Font::Small.width(&used_lbl);
    p.ui.canvas.label(Rect::new(r.x + 15, ly, used_w, 16), &used_lbl, Font::Small, t.text);
    let fx = r.x + 15 + used_w + 18;
    if fx + 40 < r.right() {
        p.ui.canvas.circle(fx + 5, ly + 8, 5, t.line);
        let free_lbl = format!("Free: {}", ui::size(free));
        p.ui.canvas.label(Rect::new(fx + 15, ly, (r.right() - fx - 15).max(0), 16), &free_lbl, Font::Small, t.muted);
    }

    p.group(4);
    p.value("Used", &ui::size(used));
    p.value("Free", &ui::size(free));
    p.value("Files", &format!("{}", u.files));
    p.value("Folders", &format!("{}", u.dirs));
}

/// One rounded state card with icon, heading, optional version, wrapped detail, meter and actions.
#[allow(clippy::too_many_arguments)]
fn update_card(
    p: &mut Page,
    icon: &str,
    colors: (u32, u32),
    title: &str,
    body: &str,
    version: Option<&str>,
    meter: Option<i32>,
    actions: &[(&str, bool)],
) -> Option<usize> {
    let t = p.theme();
    let text_w = (p.width() - 28 - 54).max(40);
    let body_lines = form::lines(body, text_w);
    let ver_h = if version.is_some() { 18 } else { 0 };
    let text_h = 22 + ver_h + (body_lines.len().max(1) as i32) * NOTE_LINE_H;
    let meter_h = if meter.is_some() { 22 } else { 0 };
    let mut pressed = None;
    // Measure button rows so narrow windows wrap actions cleanly inside the card.
    let mut rows: Vec<Vec<(usize, &str, bool, i32)>> = Vec::new();
    let mut used = 0i32;
    for (i, &(label, main)) in actions.iter().enumerate() {
        let w = (Font::Ui.width(label) + 28).min(p.width().saturating_sub(28).max(40));
        let gap = if rows.last().is_none_or(Vec::is_empty) { 0 } else { 8 };
        if rows.is_empty() || (used + gap + w > p.width().saturating_sub(28) && !rows.last().is_none_or(Vec::is_empty)) {
            rows.push(Vec::new());
            used = 0;
        }
        let gap = if rows.last().is_none_or(Vec::is_empty) { 0 } else { 8 };
        if let Some(last) = rows.last_mut() {
            last.push((i, label, main, w));
        }
        used += gap + w;
    }
    let action_h = if rows.is_empty() { 0 } else { 14 + rows.len() as i32 * 32 + (rows.len() as i32 - 1) * 8 };
    let inner_h = text_h.max(40) + meter_h + action_h;
    let r = p.card(inner_h + 28);
    p.ui.canvas.tile(Rect::new(r.x, r.y, 40, 40), icon, colors);
    p.ui.canvas.label(Rect::new(r.x + 54, r.y, text_w, 22), title, Font::Strong, t.text);
    let mut ty = r.y + 22;
    if let Some(v) = version {
        p.ui.canvas.label(Rect::new(r.x + 54, ty, text_w, 18), v, Font::Small, t.muted);
        ty += 18;
    }
    for (i, line) in body_lines.iter().enumerate() {
        p.ui.canvas.label(Rect::new(r.x + 54, ty + i as i32 * NOTE_LINE_H, text_w, NOTE_LINE_H), line, Font::Ui, t.muted);
    }
    let mut next_y = r.y + text_h.max(40);
    if let Some(pct) = meter {
        p.meter(Rect::new(r.x, next_y + 8, r.w, 10), pct);
        next_y += meter_h;
    }
    if !rows.is_empty() {
        let mut y = next_y + 14;
        for row_items in rows {
            let mut x = r.x;
            for (i, label, main, w) in row_items {
                let br = Rect::new(x, y, w, 32);
                let hit = if main { p.ui.main_button(br, label, t.button) } else { p.ui.button(br, label, true) };
                if hit {
                    pressed = Some(i);
                }
                x += w + 8;
            }
            y += 40;
        }
    }
    pressed
}

/// Renders untrusted release notes as plain wrapped text only, with line cap.
fn draw_notes(p: &mut Page, raw: &str) {
    let clean: String = raw
        .chars()
        .filter_map(|c| match c {
            '\n' => Some('\n'),
            '\t' => Some(' '),
            '\r' => None,
            c if c.is_control() => None,
            c => Some(c),
        })
        .collect();
    let room = (p.width() - 28).max(40);
    let mut shown: Vec<&str> = Vec::new();
    let mut cut = false;
    'outer: for para in clean.split('\n') {
        if para.is_empty() {
            if shown.len() >= MAX_NOTE_LINES {
                cut = true;
                break;
            }
            shown.push("");
            continue;
        }
        for line in form::lines(para, room) {
            if shown.len() >= MAX_NOTE_LINES {
                cut = true;
                break 'outer;
            }
            shown.push(line);
        }
    }
    let t = p.theme();
    let r = p.card((shown.len().max(1) as i32) * NOTE_LINE_H + 28);
    for (i, line) in shown.iter().enumerate() {
        if !line.is_empty() {
            p.ui.canvas.label(Rect::new(r.x, r.y + i as i32 * NOTE_LINE_H, r.w, NOTE_LINE_H), line, Font::Ui, t.text);
        }
    }
    if cut {
        p.note("Release notes were shortened.");
    }
}
