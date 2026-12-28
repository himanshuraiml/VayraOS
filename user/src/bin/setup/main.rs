//! Setup, which covers the whole screen. Started from a USB stick it puts VayraOS on a drive
//! that the user chooses. At the first start of an installed system it asks for the basics:
//! place and keyboard, names and password, look, and privacy.
#![no_std]
#![no_main]

extern crate alloc;

mod install;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use install::{Job, Target};
use vayra_user::files::DiskState;
use vayra_user::form::{Page, Samples};
use vayra_user::gfx::theme::THEMES;
use vayra_user::gfx::{Font, Rect};
use vayra_user::settings::Name;
use vayra_user::trees::Outcome;
use vayra_user::ui::{self, key, App, Event, Field, Ui};
use vayra_user::windows::{app, encode, request};
use vayra_user::*;
use new_os_hal::keyboard::LAYOUTS;

entry!(main);

const BLUE: u32 = 0x25_63EB;
const RED: u32 = 0xDC_2626;
const MIN_PASSWORD: usize = 4;
/// How often to look at the cable.
const LOOK_MS: u64 = 1000;
/// What has to be typed before anything is erased.
const WORD: &str = "ERASE";
/// See `browser`: this file switches scripts off.
const NO_SCRIPTS: &str = "no-scripts";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    // Started from a stick.
    Welcome,
    Drives,
    Erase,
    Working,
    Installed,
    Failed,
    // The first start.
    Region,
    You,
    Look,
    Privacy,
    Ready,
}

/// What the user sees of how far it is.
const BASICS: [Step; 5] = [Step::Region, Step::You, Step::Look, Step::Privacy, Step::Ready];
const INSTALLATION: [Step; 5] = [Step::Welcome, Step::Drives, Step::Erase, Step::Working, Step::Installed];

struct Setup {
    step: Step,
    scroll: i32,
    /// What to bring into view: how far it is below the top of the page.
    show: Option<i32>,
    message: String,
    targets: Vec<Target>,
    target: Option<usize>,
    /// There is a drive with VayraOS: the stick may only have been forgotten.
    is_there: bool,
    typed: Field,
    job: Option<Job>,
    place: Option<usize>,
    keyboard: usize,
    try_out: Field,
    /// Name of the user and of the device, password, password again.
    fields: [Field; 4],
    active: usize,
    /// Asking whether to go on without a password.
    is_unsure: bool,
    disk: DiskState,
    samples: Samples,
    network: String,
    scripts: bool,
    /// `None`: there is no Sutra Link.
    clipboard: Option<bool>,
}

fn main(_: u64) -> u32 {
    let device = settings::load_name(Name::Device);
    let zone = settings::load_zone();
    let mut setup = Setup {
        step: if env::package().is_some() { Step::Welcome } else { Step::Region },
        scroll: 0,
        show: None,
        message: String::new(),
        targets: Vec::new(),
        target: None,
        is_there: install::targets().iter().any(|t| t.contents == "VayraOS"),
        typed: Field::default(),
        job: None,
        place: time::PLACES.iter().position(|p| p.1 == zone && zone != 0),
        keyboard: settings::load_keyboard(),
        try_out: Field::default(),
        fields: [
            Field::holding(&settings::load_name(Name::User), false),
            Field::holding(if device.is_empty() { "Laptop" } else { &device }, false),
            Field::secret(),
            Field::secret(),
        ],
        active: 0,
        is_unsure: false,
        disk: files::disk_state().unwrap_or_default(),
        samples: Samples::default(),
        network: String::new(),
        scripts: files::stat(&no_scripts()).is_err(),
        clipboard: link::state().ok().map(|s| s.clipboard),
    };
    ui::run("setup", (800, 600), None, &mut setup)
}

fn no_scripts() -> String {
    app("browser").map_or(String::new(), |a| files::join(&a.own_folder(), NO_SCRIPTS))
}

fn tell_desktop(op: u8, number: i32) {
    if let Some(server) = env::windows() {
        let _ = server.send(&encode(op, &[number], &[]));
    }
}

/// What the buttons at the bottom say. An empty one is not there.
struct Buttons {
    back: &'static str,
    next: &'static str,
    enabled: bool,
    color: u32,
}

impl App for Setup {
    fn frame(&mut self, ui: &mut Ui) {
        if ui.event == Event::Tick {
            self.tick(ui);
        }
        let held = self.is_unsure.then(|| ui.hold_event());
        let mut area = ui.area;
        ui.canvas.fill(area, form::grounds(ui.theme).0);
        let head = area.cut_top(if area.h < 500 { 52 } else { 76 });
        let foot = area.cut_bottom(72);
        self.head(ui, head);
        let buttons = self.buttons();
        let pressed = foot_buttons(ui, foot, &buttons);

        let step = self.step;
        let mut scroll = self.scroll;
        // The keys of the page are for its fields first.
        let (mut p, _) = Page::new(ui, area, &mut scroll, self.title(), false);
        let mut entered = p.ui.key().is_some_and(|k| k.code == key::ENTER);
        match step {
            Step::Welcome => self.welcome(&mut p),
            Step::Drives => self.drives(&mut p),
            Step::Erase => self.erase(&mut p),
            Step::Working => self.working(&mut p),
            Step::Installed => self.installed(&mut p),
            Step::Failed => self.failed(&mut p),
            Step::Region => self.region(&mut p),
            Step::You => entered &= self.you(&mut p),
            Step::Look => self.look(&mut p),
            Step::Privacy => self.privacy(&mut p),
            Step::Ready => self.ready(&mut p),
        }
        if !self.message.is_empty() {
            let (t, r) = (p.theme(), p.button_row());
            p.ui.canvas.label(r, &self.message, Font::Ui, t.amber);
        }
        p.end();
        self.scroll = match self.show.take() {
            Some(y) => (y - area.h / 2).max(0),
            None => scroll,
        };
        match pressed {
            Some(false) => self.back(ui),
            Some(true) => self.next(ui),
            None if entered && buttons.enabled && !buttons.next.is_empty() => self.next(ui),
            None => {}
        }
        if let Some(held) = held {
            ui.event = held;
            let text = "Anyone with this computer can read your files.";
            if let Some(answer) = ui.ask("Go on without a password?", text, &["Go on", "Set one"], false) {
                self.is_unsure = false;
                match answer {
                    0 => self.go(Step::Look),
                    _ => self.active = 2,
                }
            }
        }
    }

    /// Nobody may stop it half way.
    fn close(&mut self, _: &mut Ui) -> bool {
        self.step != Step::Working
    }
}

/// The buttons at the bottom. Returns whether the one that goes on was pressed.
fn foot_buttons(ui: &mut Ui, foot: Rect, b: &Buttons) -> Option<bool> {
    let w = (foot.w - 28).min(620);
    let row = Rect::new(foot.x + (foot.w - w) / 2, foot.y + 16, w, 38);
    let mut pressed = None;
    if !b.back.is_empty() && ui.button(Rect { w: 130.max(Font::Ui.width(b.back) + 32), ..row }, b.back, true) {
        pressed = Some(false);
    }
    if !b.next.is_empty() {
        let w = 130.max(Font::Ui.width(b.next) + 32);
        let r = Rect::new(row.right() - w, row.y, w, row.h);
        let is_pressed = match b.enabled {
            true => ui.main_button(r, b.next, b.color),
            false => ui.button(r, b.next, false),
        };
        pressed = if is_pressed { Some(true) } else { pressed };
    }
    pressed
}

impl Setup {
    fn go(&mut self, step: Step) {
        self.step = step;
        self.scroll = 0;
        self.message.clear();
        match step {
            Step::Drives => {
                self.targets = install::targets();
                self.target = None;
            }
            Step::Erase => self.typed = Field::default(),
            Step::Privacy => self.look_at_network(),
            _ => {}
        }
    }

    fn title(&self) -> &'static str {
        match self.step {
            Step::Welcome => "Welcome to VayraOS",
            Step::Drives => "Choose a drive",
            Step::Erase => "Erase this drive?",
            Step::Working => "Installing",
            Step::Installed => "VayraOS is installed",
            Step::Failed => "This did not work",
            Step::Region => "Where are you?",
            Step::You => "About you",
            Step::Look => "Choose a look",
            Step::Privacy => "Internet and privacy",
            Step::Ready => "Everything is ready",
        }
    }

    fn buttons(&self) -> Buttons {
        let (back, next, enabled, color) = match self.step {
            Step::Welcome => ("Try it", if self.is_there { "Install again" } else { "Install" }, true, BLUE),
            Step::Drives => ("Back", "Next", self.target.is_some(), BLUE),
            Step::Erase => ("Back", "Erase and install", self.typed.text == WORD, RED),
            Step::Working => ("", "", false, BLUE),
            Step::Installed => ("", "Restart", true, BLUE),
            Step::Failed => ("Back", "", false, BLUE),
            Step::Region => ("", "Next", self.place.is_some(), BLUE),
            Step::You | Step::Look => ("Back", "Next", true, BLUE),
            Step::Privacy => ("Back", "Next", true, BLUE),
            Step::Ready => ("Back", "Start", true, BLUE),
        };
        Buttons { back, next, enabled, color }
    }

    fn back(&mut self, ui: &mut Ui) {
        match self.step {
            Step::Welcome => ui.quit = true, // The desktop is there already.
            Step::Drives => self.go(Step::Welcome),
            Step::Erase | Step::Failed => self.go(Step::Drives),
            Step::You => self.go(Step::Region),
            Step::Look => self.go(Step::You),
            Step::Privacy => self.go(Step::Look),
            Step::Ready => self.go(Step::Privacy),
            _ => {}
        }
    }

    fn next(&mut self, ui: &mut Ui) {
        match self.step {
            Step::Welcome => self.go(Step::Drives),
            Step::Drives => self.go(Step::Erase),
            Step::Erase => {
                let target = self.target.and_then(|i| self.targets.get(i));
                self.job = target.and_then(Job::new);
                self.go(if self.job.is_some() { Step::Working } else { Step::Failed });
                if self.job.is_none() {
                    self.message = "There is not enough memory, or the drive is too small.".into();
                }
            }
            Step::Installed => tell_desktop(request::RESTART, 0),
            Step::Region => self.go(Step::You),
            Step::You => self.check_names(),
            Step::Look => self.go(Step::Privacy),
            Step::Privacy => self.go(Step::Ready),
            Step::Ready => match self.finish() {
                Ok(()) => ui.quit = true,
                Err(e) => self.message = e,
            },
            _ => {}
        }
    }

    fn tick(&mut self, ui: &mut Ui) {
        match (self.step, &mut self.job) {
            (Step::Working, Some(job)) => match job.work() {
                Ok(false) => ui.wake_in(0),
                Ok(true) => {
                    self.job = None;
                    self.go(Step::Installed);
                }
                Err(e) => {
                    self.job = None;
                    self.go(Step::Failed);
                    self.message = e.into();
                }
            },
            (Step::Privacy, _) => self.look_at_network(),
            _ => {}
        }
    }

    fn head(&self, ui: &mut Ui, head: Rect) {
        let t = ui.theme;
        let w = (head.w - 28).min(620);
        let row = Rect::new(head.x + (head.w - w) / 2, head.y + head.h / 2 - 16, w, 32);
        ui.canvas.mark(Rect::new(row.x, row.y, 32, 32), t);
        ui.canvas.label(Rect::new(row.x + 42, row.y, 120, 32), "VayraOS", Font::Ui, t.text);
        // One dot for each step.
        let steps = if INSTALLATION.contains(&self.step) || self.step == Step::Failed { INSTALLATION } else { BASICS };
        let now = steps.iter().position(|s| *s == self.step).unwrap_or(3);
        for i in 0..steps.len() {
            let x = row.right() - (steps.len() - i) as i32 * 18 + 9;
            ui.canvas.circle(x, row.y + 16, if i == now { 6 } else { 4 }, if i <= now { t.accent } else { t.border });
        }
    }

    // --- Installation ---

    fn welcome(&mut self, p: &mut Page) {
        p.note("");
        if self.is_there {
            p.group(1);
            p.value("VayraOS is already installed on this computer", "");
            p.note("To use it, take the USB stick out and turn the computer off and on again. Installing again erases the files on the drive.");
        }
        p.group(2);
        p.value("Try it", "Look around first");
        p.value("Install", "Put VayraOS on a drive");
        p.note("While you try it, nothing on this computer is changed. Files that you make are gone when it is turned off.");
        p.note("To install it later, choose \"Install VayraOS\" at the top of the screen.");
    }

    fn drives(&mut self, p: &mut Page) {
        if self.targets.is_empty() {
            p.group(1);
            p.value("No drive was found", "");
            p.note("VayraOS can use SATA drives so far. In many computers the drive is only visible after a change in the settings of the firmware (BIOS): look for \"SATA mode\" and change it from \"RAID\" or \"Intel RST\" to \"AHCI\".");
            p.note("Another system on this drive may not start any more after that change.");
            return;
        }
        let step = match p.ui.key().map(|k| k.code) {
            Some(key::UP) => -1,
            Some(key::DOWN) => 1,
            _ => 0,
        };
        let usable: Vec<usize> = (0..self.targets.len()).filter(|i| self.targets[*i].fits()).collect();
        if step != 0 && !usable.is_empty() {
            let at = self.target.and_then(|t| usable.iter().position(|u| *u == t));
            let to = at.map_or(0, |i| i.saturating_add_signed(step).min(usable.len() - 1));
            self.target = Some(usable[to]);
        }
        p.note("");
        p.group(self.targets.len());
        for (i, d) in self.targets.iter().enumerate() {
            let about = if d.fits() { format!("{}  -  {}", d.contents, d.size()) } else { format!("Too small  -  {}", d.size()) };
            if p.choice(&d.name, &about, self.target == Some(i)) && d.fits() {
                self.target = Some(i);
            }
        }
        p.note("VayraOS takes the whole drive. Nothing is changed before you have confirmed it on the next page.");
    }

    fn erase(&mut self, p: &mut Page) {
        let Some(d) = self.target.and_then(|i| self.targets.get(i)) else { return };
        p.note("");
        p.group(3);
        p.value("Drive", &d.name);
        p.value("Size", &d.size());
        p.value("On it now", d.contents);
        p.note("Everything on this drive will be erased, also other systems and their files. Nobody can bring it back.");
        p.caption(&format!("Type {WORD} to go on"));
        let r = p.card(64);
        p.ui.field(Rect { w: r.w.min(240), h: 36, ..r }, &mut self.typed);
        // Only this one word: it does not matter how it is written.
        self.typed.text.make_ascii_uppercase();
    }

    fn working(&mut self, p: &mut Page) {
        let Some(job) = &self.job else { return };
        if p.ui.event == Event::None {
            p.ui.wake_in(0);
        }
        let t = p.theme();
        let r = p.card(86);
        p.ui.canvas.label(Rect { h: 24, ..r }, job.about(), Font::Ui, t.text);
        let percent = job.percent();
        let text = format!("{percent} %");
        let w = Font::Ui.width(&text);
        p.ui.canvas.label(Rect::new(r.right() - w, r.y, w, 24), &text, Font::Ui, t.muted);
        let track = Rect::new(r.x, r.y + 38, r.w, 12);
        p.ui.canvas.round(track, 6, t.border);
        p.ui.canvas.round_across(Rect { w: (r.w * percent / 100).max(12), ..track }, 6, 0x1D_4ED8, 0x06_B6D4);
        p.note("Leave the computer on, and the stick in it. If the power fails, start again from the stick.");
    }

    fn installed(&mut self, p: &mut Page) {
        p.note("");
        p.group(2);
        p.value("1", "Take the USB stick out");
        p.value("2", "Choose Restart");
        p.note("After that, VayraOS asks a few questions and is ready.");
    }

    fn failed(&mut self, p: &mut Page) {
        p.note("");
        p.note("VayraOS is not on the drive, and it does not start from it. You can try again, or choose another drive.");
    }

    // --- The first start ---

    fn keep(&mut self, result: Outcome) {
        self.message = result.err().map_or(String::new(), |e| format!("This is not kept: {e}"));
    }

    fn region(&mut self, p: &mut Page) {
        // With the keyboard: the letter that a place begins with, or the next one.
        let count = time::PLACES.len();
        let mut to = match p.ui.key().map(|k| k.code) {
            Some(key::DOWN) => Some(self.place.map_or(0, |i| (i + 1).min(count - 1))),
            Some(key::UP) => Some(self.place.map_or(0, |i| i.saturating_sub(1))),
            _ => None,
        };
        // The keyboards, the field and the captions are above it.
        self.show = to.map(|i| (form::ROW * (LAYOUTS.len() as i32 + i as i32)) + 200);
        p.caption("Keyboard");
        if let Some(i) = p.keyboards(self.keyboard) {
            self.keyboard = i;
            self.keep(settings::save_keyboard(i));
            tell_desktop(request::KEYBOARD, i as i32);
        }
        let r = p.card(64);
        let hint = "Type here to try it";
        let field = Rect { h: 36, ..r };
        if p.ui.key().is_none_or(|k| k.code != key::ENTER) {
            p.ui.field(field, &mut self.try_out);
        } else {
            p.ui.draw_field(field, &self.try_out, true);
        }
        if self.try_out.text.is_empty() {
            let color = p.theme().muted;
            p.ui.canvas.label(Rect::new(field.x + 14, field.y, field.w - 20, field.h), hint, Font::Ui, color);
        }
        p.caption("Place, for the clock");
        p.group(count);
        for (i, (name, offset)) in time::PLACES.iter().enumerate() {
            if p.choice(name, &time::zone(*offset), self.place == Some(i)) {
                to = Some(i);
            }
        }
        p.note("Summer time is not added by itself. You can change this later in Settings.");
        if let Some(i) = to {
            self.place = Some(i);
            self.keep(settings::save_zone(time::PLACES[i].1));
            tell_desktop(request::ZONE, time::PLACES[i].1);
        }
    }

    /// Returns whether Enter was pressed in the last field.
    fn you(&mut self, p: &mut Page) -> bool {
        // It is there already if the power failed during these questions.
        let has_password = self.disk.has_password;
        let count = if has_password { 2 } else { 4 };
        let labels = ["Your name", "Device name", "Password", "Password again"];
        let mut to = self.active.min(count - 1);
        self.active = to;
        if let Some(k) = p.ui.key().filter(|k| k.code == key::TAB) {
            to = (to + if k.shift() { count - 1 } else { 1 }) % count;
        }
        if p.ui.key().is_some_and(|k| k.typed().is_some() || k.code == key::BACKSPACE) {
            self.message.clear();
        }
        let mut entered = false;
        for (first, caption) in [(0, "Names"), (2, "Password")].into_iter().filter(|g| g.0 < count) {
            p.caption(caption);
            p.group(2);
            for i in first..first + 2 {
                let (row, _) = p.row();
                let color = p.theme().text;
                p.ui.canvas.label(Rect::new(row.x, row.y, 130, row.h), labels[i], Font::Ui, color);
                let w = (row.w - 134).min(320);
                let r = Rect::new(row.right() - w, row.y + 6, w, 32);
                if p.ui.pressed(r).is_some() {
                    to = i;
                }
                match i == self.active && to == i {
                    true => entered |= p.ui.field(r, &mut self.fields[i]),
                    false => p.ui.draw_field(r, &self.fields[i], i == to),
                }
            }
            if first == 0 {
                p.note("Your other devices see the device name.");
            }
        }
        if !has_password {
            p.note("Your files are encrypted with the password. It is asked for at every start. Nobody can recover a forgotten one.");
        }
        let is_last = entered && self.active == count - 1;
        if entered && !is_last {
            to = self.active + 1;
        }
        if to != self.active && to < 2 && p.ui.key().is_some() {
            self.fields[to].select_all();
        }
        self.active = to;
        is_last
    }

    fn check_names(&mut self) {
        let [_, device, password, again] = &self.fields;
        if device.text.trim().is_empty() {
            self.message = "The device needs a name.".into();
            self.active = 1;
        } else if self.disk.has_password || !self.disk.encrypted {
            self.go(Step::Look);
        } else if password.text != again.text {
            self.message = "The passwords are different.".into();
            self.active = 3;
        } else if password.text.is_empty() {
            self.message.clear();
            self.is_unsure = true;
        } else if password.text.chars().count() < MIN_PASSWORD {
            self.message = format!("At least {MIN_PASSWORD} characters, please.");
            self.active = 2;
        } else {
            self.go(Step::Look);
        }
    }

    fn look(&mut self, p: &mut Page) {
        let now = THEMES.iter().position(|t| core::ptr::eq(t, p.theme())).unwrap_or(0);
        let by_key = match p.ui.key().map(|k| k.code) {
            Some(key::LEFT) => now.checked_sub(1),
            Some(key::RIGHT) => Some(now + 1).filter(|n| *n < THEMES.len()),
            _ => None,
        };
        p.note("");
        if let Some(i) = p.themes(&mut self.samples).or(by_key) {
            self.keep(settings::save_theme(i));
            tell_desktop(request::THEME, i as i32);
        }
        p.note("You can change it at any time in Settings, and choose another wallpaper there.");
    }

    fn look_at_network(&mut self) {
        self.network = match net::status() {
            Err(_) => "No network card that VayraOS knows".into(),
            Ok(s) => match s.lines().find_map(|l| l.strip_prefix("Address")) {
                Some(address) => format!("Connected, {}", address.trim()),
                None => "Not connected".into(),
            },
        };
    }

    fn privacy(&mut self, p: &mut Page) {
        if p.ui.event == Event::None {
            p.ui.wake_in(LOOK_MS);
        }
        p.caption("Internet");
        p.group(1);
        p.value("Cable", &self.network);
        p.note("Plug in a network cable. There is no Wi-Fi yet. You can also do this later.");
        p.caption("Privacy");
        p.group(1 + self.clipboard.is_some() as usize);
        if p.toggle("Web pages may run scripts", self.scripts) {
            self.scripts ^= true;
        }
        if let Some(on) = &mut self.clipboard {
            if p.toggle("Share the clipboard with your other device", *on) {
                *on ^= true;
            }
        }
        p.note("Many web pages need scripts, but scripts can also watch what you do. VayraOS itself sends nothing about you to anyone.");
    }

    fn ready(&mut self, p: &mut Page) {
        let [user, device, password, _] = &self.fields;
        p.note("");
        p.group(5 + !user.text.trim().is_empty() as usize);
        if !user.text.trim().is_empty() {
            p.value("Your name", user.text.trim());
        }
        p.value("Device name", device.text.trim());
        let has_password = self.disk.has_password || !password.text.is_empty();
        p.value("Password", if has_password { "Yes" } else { "None" });
        p.value("Keyboard", LAYOUTS[self.keyboard].name);
        p.value("Place", self.place.map_or("", |i| time::PLACES[i].0));
        p.value("Look", p.theme().name);
        p.note("Choose Start to begin. All of this can be changed in Settings.");
    }

    fn finish(&mut self) -> Outcome {
        let [user, device, password, _] = &self.fields;
        settings::save_name(Name::User, &user.text)?;
        settings::save_name(Name::Device, &device.text)?;
        tell_desktop(request::DEVICE, 0);
        let file = no_scripts();
        match (self.scripts, files::stat(&file).is_ok()) {
            (true, true) => trees::remove(&file)?,
            (false, false) => trees::save(&file, b"")?,
            _ => {}
        }
        if let Some(on) = self.clipboard {
            link::tell(link::request::SHARE_CLIPBOARD, &[on as u8])?;
        }
        if !password.text.is_empty() && !self.disk.has_password {
            files::set_password("", &password.text).map_err(|e| format!("The password was not set: {e}"))?;
            self.disk.has_password = true;
        }
        settings::finish_setup()?;
        files::sync().map_err(|e| format!("This is not kept: {e}"))
    }
}
