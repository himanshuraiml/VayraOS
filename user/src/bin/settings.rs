//! Settings: look and time, what apps may use, the password, facts about this machine, and
//! the link to the user's other device.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::string::String;

use vayra_user::files::{DiskState, FileError, FsError};
use vayra_user::gfx::theme::THEMES;
use vayra_user::gfx::{Font, Rect};
use vayra_user::settings::{Access, FileAccess};
use vayra_user::trees::Outcome;
use vayra_user::ui::{self, key, App, Event, Field, Ui};
use vayra_user::windows::{encode, request, APPS};
use vayra_user::*;

entry!(main);

const TABS: [&str; 5] = ["Look", "Apps", "Password", "About", "Devices"];
const DEVICES: usize = 4;
const CODE_DIGITS: usize = 6;
/// How often to ask how things stand while the part about devices is shown.
const LOOK_MS: u64 = 500;
const MIN_PASSWORD: usize = 4;

struct Settings {
    tab: usize,
    zone: i32,
    volume: i32,
    /// The state of each app, in the order of `APPS`.
    access: [Access; APPS.len()],
    disk: DiskState,
    /// Old password, new password, new password again.
    fields: [Field; 3],
    active: usize,
    message: String,
    link: link::State,
    /// The device whose code is being entered, and the digits so far.
    entering: Option<([u8; 4], String, String)>,
    /// Asking whether to end the pairing.
    forgetting: bool,
}

fn main(_: u64) -> u32 {
    let mut app = Settings {
        tab: 0,
        zone: settings::load_zone(),
        volume: settings::load_volume(),
        access: APPS.each_ref().map(settings::load_access),
        disk: files::disk_state().unwrap_or_default(),
        fields: empty_fields(),
        active: 0,
        message: String::new(),
        link: link::State::default(),
        entering: None,
        forgetting: false,
    };
    ui::run("settings", (560, 480), None, &mut app)
}

fn empty_fields() -> [Field; 3] {
    [Field::secret(), Field::secret(), Field::secret()]
}

fn tell_desktop(op: u8, number: i32) {
    if let Some(server) = env::windows() {
        let _ = server.send(&encode(op, &[number], &[]));
    }
}

impl App for Settings {
    fn frame(&mut self, ui: &mut Ui) {
        let held = self.forgetting.then(|| ui.hold_event());
        if held == Some(Event::Tick) {
            self.look_at_link();
        }
        let mut area = ui.area.inset(18);
        let mut row = area.cut_top(36);
        // All of them fit on a phone.
        let (font, gap) = if area.w < 420 { (Font::Ui, 14) } else { (Font::Title, 22) };
        for (i, name) in TABS.iter().enumerate() {
            let w = font.width(name).max(20);
            let tab = Rect::new(row.x, row.y, w, 28);
            let color = if i == self.tab { ui.theme.text } else { ui.theme.muted };
            ui.canvas.label(tab, name, font, color);
            if i == self.tab {
                ui.canvas.fill(Rect::new(tab.x, tab.bottom(), w, 2), ui.theme.accent);
            }
            if ui.pressed(tab).is_some() && i != self.tab {
                self.tab = i;
                self.message.clear();
                self.fields = empty_fields();
                self.active = 0;
                self.entering = None;
                self.look_at_link();
                ui.event = Event::None; // Not for what is below.
            }
            row.x += w + gap;
        }
        match self.tab {
            0 => self.look(ui, &mut area),
            1 => self.apps(ui, &mut area),
            2 => self.password(ui, &mut area),
            DEVICES => self.devices(ui, &mut area),
            _ => about(ui, &mut area, self.zone),
        }
        let line = area.cut_top(30);
        ui.canvas.label(line, &self.message, Font::Ui, ui.theme.amber);
        if let Some(held) = held {
            ui.event = held;
            let question = format!("{} will not be connected any more.", self.link.partner);
            if let Some(answer) = ui.ask("Forget this device?", &question, &["Cancel", "Forget"], true) {
                self.forgetting = false;
                if answer == 1 {
                    self.tell_link(link::request::FORGET, &[]);
                }
            }
        }
    }
}

impl Settings {
    fn keep(&mut self, result: Outcome) {
        self.message = result.err().map_or(String::new(), |e| format!("This is not kept: {e}"));
    }

    fn look(&mut self, ui: &mut Ui, area: &mut Rect) {
        let t = ui.theme;
        let columns = if area.w < 420 { 2 } else { 4 };
        let w = area.w / columns;
        let rows = area.cut_top(104 * (4 / columns) + 8);
        for (i, theme) in THEMES.iter().enumerate() {
            let (x, y) = (i as i32 % columns * w, i as i32 / columns * 104);
            let r = Rect::new(rows.x + x, rows.y + y, w - 8, 96);
            ui.canvas.round(r, 10, t.card);
            let chosen = core::ptr::eq(theme, t);
            ui.canvas.outline(r, 10, if chosen { t.accent } else { t.border });
            let sample = Rect::new(r.x + 8, r.y + 8, r.w - 16, 48);
            ui.canvas.round_gradient(sample, 6, theme.wall_top, theme.wall_bottom);
            ui.canvas.round(sample.inset(12), 4, theme.window);
            ui.canvas.circle(sample.x + 24, sample.y + 24, 5, theme.accent);
            let label = Rect::new(r.x, r.y + 60, r.w, 30);
            ui.canvas.centered(label, theme.name, Font::Ui, t.text);
            if ui.pressed(r).is_some() && !chosen {
                self.keep(settings::save_theme(i));
                tell_desktop(request::THEME, i as i32);
            }
        }
        let row = area.cut_top(38);
        ui.canvas.label(Rect::new(row.x, row.y, 100, 30), "Time zone", Font::Ui, t.muted);
        let at = time::ZONES.iter().position(|z| *z == self.zone).unwrap_or(0);
        let mut to = at;
        if ui.button(Rect::new(row.x + 110, row.y, 36, 30), "<", at > 0) {
            to -= 1;
        }
        ui.canvas.centered(Rect::new(row.x + 150, row.y, 100, 30), &time::zone(self.zone), Font::Ui, t.text);
        if ui.button(Rect::new(row.x + 254, row.y, 36, 30), ">", at + 1 < time::ZONES.len()) {
            to += 1;
        }
        if to != at {
            self.zone = time::ZONES[to];
            self.keep(settings::save_zone(self.zone));
            tell_desktop(request::ZONE, self.zone);
        }
        let row = area.cut_top(38);
        ui.canvas.label(Rect::new(row.x, row.y, 100, 30), "Volume", Font::Ui, t.muted);
        if env::sound().is_none() {
            return ui.canvas.label(Rect::new(row.x + 110, row.y, 240, 30), "No sound device", Font::Ui, t.text);
        }
        let mut to = self.volume;
        if ui.button(Rect::new(row.x + 110, row.y, 36, 30), "<", to > 0) {
            to -= 10;
        }
        ui.canvas.centered(Rect::new(row.x + 150, row.y, 100, 30), &format!("{} %", self.volume), Font::Ui, t.text);
        if ui.button(Rect::new(row.x + 254, row.y, 36, 30), ">", to < 100) {
            to += 10;
        }
        if matches!(ui.event, Event::Focus) {
            self.volume = settings::load_volume(); // The keys change it, too.
        } else if to != self.volume {
            self.volume = to.clamp(0, 100);
            self.keep(settings::save_volume(self.volume));
            tell_desktop(request::VOLUME, self.volume);
        }
    }

    fn apps(&mut self, ui: &mut Ui, area: &mut Rect) {
        let t = ui.theme;
        let narrow = area.w < 420;
        let name_w = if narrow { 92 } else { 130 };
        let head = area.cut_top(28);
        let (files_x, net_x) = (head.x + name_w, head.right() - 76);
        ui.canvas.label(Rect::new(files_x, head.y, 120, 28), "Files", Font::Ui, t.muted);
        ui.canvas.label(Rect::new(net_x, head.y, 76, 28), "Internet", Font::Ui, t.muted);
        for (i, app) in APPS.iter().enumerate() {
            if app.access.files == FileAccess::Settings {
                continue;
            }
            let row = area.cut_top(38);
            let mut access = self.access[i];
            ui.canvas.label(Rect::new(row.x, row.y, name_w - 6, 30), app.title, Font::Ui, t.text);
            let w = if narrow { 140 } else { 200 };
            let at = FileAccess::CHOICES.iter().position(|c| c.0 == access.files).unwrap_or(0);
            if ui.button(Rect::new(files_x, row.y, w, 30), FileAccess::CHOICES[at].1, true) {
                access.files = FileAccess::CHOICES[(at + 1) % FileAccess::CHOICES.len()].0;
            }
            let label = if access.internet { "Yes" } else { "No" };
            if ui.button(Rect::new(net_x, row.y, 60, 30), label, true) {
                access.internet ^= true;
            }
            if access != self.access[i] {
                self.access[i] = access;
                self.keep(settings::save_access(app, access));
            }
        }
        area.cut_top(4);
        for text in ["Opened: only files that you open with the app.", "Changes count when an app is started again."] {
            ui.canvas.label(area.cut_top(24), text, Font::Ui, t.muted);
        }
    }

    fn password(&mut self, ui: &mut Ui, area: &mut Rect) {
        let t = ui.theme;
        let state = match self.disk {
            DiskState { encrypted: false, .. } => {
                "This disk is not encrypted, so it cannot have a password."
            }
            DiskState { has_password: false, .. } => "No password: anyone can use this computer.",
            _ => "Your files are encrypted with your password.",
        };
        ui.canvas.label(area.cut_top(32), state, Font::Ui, t.text);
        if !self.disk.encrypted {
            let text = "Disks from the first versions stay as they are. New ones are encrypted.";
            return ui.canvas.label(area.cut_top(26), text, Font::Ui, t.muted);
        }
        let first = !self.disk.has_password as usize;
        self.active = self.active.max(first);
        let labels = ["Old password", "New password", "Once more"];
        let mut enter = false;
        let mut to = self.active;
        if let Some(k) = ui.key().filter(|k| k.code == key::TAB) {
            let step = if k.shift() { labels.len() - 1 } else { 1 };
            to = (self.active + step) % labels.len();
            to = if to < first { if k.shift() { 2 } else { first } } else { to };
        }
        for (i, label) in labels.iter().enumerate().skip(first) {
            let row = area.cut_top(42);
            ui.canvas.label(Rect::new(row.x, row.y, 116, 34), label, Font::Ui, t.muted);
            let r = Rect::new(row.x + 120, row.y, (row.w - 120).min(280), 34);
            if ui.pressed(r).is_some() {
                to = i;
            }
            match i == self.active && to == i {
                true => enter = ui.field(r, &mut self.fields[i]),
                false => ui.draw_field(r, &self.fields[i], i == to),
            }
        }
        if enter && self.active < 2 {
            to = self.active + 1;
            enter = false;
        }
        if to != self.active {
            self.active = to;
        }
        area.cut_top(4);
        let row = area.cut_top(42);
        let save = Rect::new(row.x + 120, row.y, 90, 32);
        let label = if self.disk.has_password { "Change" } else { "Set" };
        if ui.main_button(save, label, 0x25_63EB) || enter {
            self.change_password();
        }
        if self.disk.has_password {
            if ui.button(Rect::new(save.right() + 8, row.y, 90, 32), "Remove", true) {
                self.fields[1..].fill_with(Field::secret);
                self.apply("");
            }
            if ui.button(Rect::new(save.right() + 106, row.y, 70, 32), "Lock", true) {
                tell_desktop(request::LOCK, 0);
            }
        }
        for text in ["It is asked for at the start and after Windows key + L.", "Nobody can recover a forgotten password."] {
            ui.canvas.label(area.cut_top(24), text, Font::Ui, t.muted);
        }
    }

    fn look_at_link(&mut self) {
        match link::state() {
            Ok(state) => self.link = state,
            Err(e) => self.link.trouble = e,
        }
    }

    fn tell_link(&mut self, op: u8, data: &[u8]) {
        self.message = link::tell(op, data).err().unwrap_or_default();
        self.look_at_link();
    }

    fn devices(&mut self, ui: &mut Ui, area: &mut Rect) {
        match ui.event {
            Event::Tick => self.look_at_link(),
            Event::None => ui.wake_in(LOOK_MS),
            _ => {}
        }
        if !self.link.partner.is_empty() || !self.link.code.is_empty() {
            self.entering = None;
        }
        if !self.link.trouble.is_empty() {
            let text = format!("Sutra Link: {}", self.link.trouble);
            ui.canvas.label(area.cut_top(32), &text, Font::Ui, ui.theme.text);
        } else if !self.link.partner.is_empty() {
            self.partner(ui, area);
        } else if !self.link.code.is_empty() {
            self.show_code(ui, area);
        } else if self.entering.is_some() {
            self.enter_code(ui, area);
        } else {
            self.find_device(ui, area);
        }
        let known = format!("Paired with {}", self.link.partner);
        if !self.link.message.is_empty() && self.link.message != known {
            ui.canvas.label(area.cut_top(28), &self.link.message, Font::Ui, ui.theme.amber);
        }
    }

    fn partner(&mut self, ui: &mut Ui, area: &mut Rect) {
        let t = ui.theme;
        let line = area.cut_top(36);
        let color = if self.link.connected { 0x28_C840 } else { t.border };
        ui.canvas.circle(line.x + 7, line.y + 15, 5, color);
        let text = match self.link.connected {
            true => format!("Connected to {} with Sutra Link", self.link.partner),
            false => format!("Looking for {} ...", self.link.partner),
        };
        ui.canvas.label(Rect::new(line.x + 22, line.y, line.w - 22, 30), &text, Font::Ui, t.text);
        let row = area.cut_top(40);
        ui.canvas.label(Rect::new(row.x, row.y, 140, 30), "Shared clipboard", Font::Ui, t.muted);
        let on = self.link.clipboard;
        if ui.button(Rect::new(row.x + 150, row.y, 60, 30), if on { "Yes" } else { "No" }, true) {
            self.tell_link(link::request::SHARE_CLIPBOARD, &[!on as u8]);
        }
        let row = area.cut_top(44);
        if ui.button(Rect::new(row.x, row.y, 160, 30), "Forget this device", true) {
            self.forgetting = true;
        }
        let hints = ["Files: \"Send\" copies a file to the other device,", "into Documents/Received.",
            "Editor, Calculator: \"Continue\" at the top goes on", "there with what is open here."];
        for text in hints {
            ui.canvas.label(area.cut_top(24), text, Font::Ui, t.muted);
        }
    }

    fn show_code(&mut self, ui: &mut Ui, area: &mut Rect) {
        let t = ui.theme;
        ui.canvas.label(area.cut_top(32), "Enter this code on the other device:", Font::Ui, t.text);
        draw_code(ui, area.cut_top(66), &self.link.code);
        let row = area.cut_top(42);
        if ui.button(Rect::new(row.x, row.y, 90, 32), "Cancel", true) {
            self.tell_link(link::request::STOP, &[]);
        }
        let text = "There: Settings, Devices. Both must be in the same network.";
        ui.canvas.label(area.cut_top(24), text, Font::Ui, t.muted);
    }

    fn find_device(&mut self, ui: &mut Ui, area: &mut Rect) {
        let t = ui.theme;
        for text in ["Sutra Link connects your phone and your laptop:", "show a code on one of them, enter it on the other."] {
            ui.canvas.label(area.cut_top(24), text, Font::Ui, t.text);
        }
        area.cut_top(8);
        let row = area.cut_top(48);
        if ui.main_button(Rect::new(row.x, row.y, 120, 34), "Show a code", 0x25_63EB) {
            self.tell_link(link::request::SHOW, &[]);
        }
        let text = match self.link.found.is_empty() {
            true => "Devices that show a code appear here.",
            false => "Enter the code of:",
        };
        ui.canvas.label(area.cut_top(28), text, Font::Ui, t.muted);
        for (address, name) in self.link.found.iter().take(4) {
            let [.., last] = address;
            let row = area.cut_top(40);
            let same = self.link.found.iter().filter(|f| f.1 == *name).count();
            let label = if same > 1 { format!("{name}  ({last})") } else { name.clone() };
            let w = (Font::Ui.width(&label) + 32).min(row.w);
            if ui.button(Rect::new(row.x, row.y, w, 34), &label, true) {
                self.entering = Some((*address, name.clone(), String::new()));
            }
        }
    }

    fn enter_code(&mut self, ui: &mut Ui, area: &mut Rect) {
        let Some((address, name, digits)) = &mut self.entering else { return };
        let text = format!("The code that {name} shows:");
        ui.canvas.label(area.cut_top(30), &text, Font::Ui, ui.theme.text);
        draw_code(ui, area.cut_top(62), digits);
        let mut typed = ui.key().and_then(|k| match k.code {
            key::BACKSPACE => Some('<'),
            key::ESC => Some('x'),
            _ => k.typed().filter(char::is_ascii_digit),
        });
        // For devices without a keyboard.
        for row in ["123", "456", "789", "x0<"] {
            let line = area.cut_top(42);
            for (i, k) in row.chars().enumerate() {
                let label = match k {
                    'x' => "Cancel".into(),
                    '<' => "Delete".into(),
                    k => String::from(k),
                };
                if ui.button(Rect::new(line.x + i as i32 * 84, line.y, 78, 36), &label, true) {
                    typed = Some(k);
                }
            }
        }
        match typed {
            Some('x') => self.entering = None,
            Some('<') => drop(digits.pop()),
            Some(digit) if digits.len() < CODE_DIGITS => {
                digits.push(digit);
                if digits.len() == CODE_DIGITS {
                    let data = [&address[..], digits.as_bytes()].concat();
                    self.entering = None;
                    self.tell_link(link::request::ENTER, &data);
                }
            }
            _ => {}
        }
    }

    fn change_password(&mut self) {
        let new = self.fields[1].text.clone();
        if new != self.fields[2].text {
            self.message = "The new passwords are different.".into();
        } else if new.len() < MIN_PASSWORD {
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
}

/// A box for each digit.
fn draw_code(ui: &mut Ui, area: Rect, code: &str) {
    let t = ui.theme;
    let mut digits = code.chars();
    for i in 0..CODE_DIGITS as i32 {
        let r = Rect::new(area.x + i * 46 + i / 3 * 12, area.y + 4, 40, 48);
        ui.canvas.round(r, 8, t.card);
        ui.canvas.outline(r, 8, t.border);
        if let Some(d) = digits.next() {
            ui.canvas.centered(r, d.encode_utf8(&mut [0; 4]), Font::Title, t.text);
        }
    }
}

fn about(ui: &mut Ui, area: &mut Rect, zone: i32) {
    let t = ui.theme;
    let (free, total) = memory();
    let storage = files::usage().map_or("none".into(), |u| {
        let [free, total] = [u.free_blocks, u.total_blocks].map(|b| ui::size(b * 4096));
        format!("{free} free of {total}")
    });
    let facts = [
        ("System", format!("VayraOS {}", env!("CARGO_PKG_VERSION"))),
        ("Processor", format!("{} cores", cpu_count())),
        ("Memory", format!("{} free of {}", ui::size(free), ui::size(total))),
        ("Storage", storage),
        ("Date", time::date(time::local(zone))),
    ];
    for (name, value) in facts {
        let line = area.cut_top(26);
        ui.canvas.label(Rect::new(line.x, line.y, 100, line.h), name, Font::Ui, t.muted);
        let room = Rect::new(line.x + 110, line.y, line.w - 110, line.h);
        ui.canvas.label(room, &value, Font::Ui, t.text);
    }
}
