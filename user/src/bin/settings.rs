//! Settings: a list of pages in groups, and the page that was chosen beside it. On a phone
//! one covers the other.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use vayra_user::files::{DiskState, FileError, FsError};
use vayra_user::form::{self, matches, Page, Samples};
use vayra_user::gfx::theme::THEMES;
use vayra_user::gfx::{Font, Rect};
use vayra_user::settings::{Access, FileAccess, Name, WALLPAPERS};
use vayra_user::trees::Outcome;
use vayra_user::ui::{self, key, App, Event, Field, Ui};
use vayra_user::updates::Phase;
use vayra_user::windows::{encode, request, APPS};
use vayra_user::*;
use new_os_hal::keyboard::LAYOUTS;

entry!(main);

const CODE_DIGITS: usize = 6;
/// How often to ask how things stand while the page about the link is shown.
const LOOK_MS: u64 = 500;
const MIN_PASSWORD: usize = 4;
/// With less room, the list and the page do not fit beside each other.
const NARROW: i32 = 600;
const LIST_W: i32 = 236;
const BLUE: u32 = 0x25_63EB;
const MAX_NOTE_LINES: usize = 80;
const NOTE_LINE_H: i32 = 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    Link,
    Appearance,
    Wallpaper,
    Sound,
    Password,
    Apps,
    Time,
    Storage,
    Update,
    About,
}

/// What the list shows, from top to bottom.
const GROUPS: [(&str, &[Place]); 4] = [
    ("Connections", &[Place::Link]),
    ("Personal", &[Place::Appearance, Place::Wallpaper, Place::Sound]),
    ("Privacy", &[Place::Password, Place::Apps]),
    ("System", &[Place::Time, Place::Storage, Place::Update, Place::About]),
];

impl Place {
    /// The title, the icon with its colors, and what else it is found by.
    const fn info(self) -> (&'static str, &'static str, (u32, u32), &'static str) {
        match self {
            Self::Link => ("Sutra Link", "phone-link", (0x22_D3EE, 0x08_91B2), "devices phone laptop pair code clipboard"),
            Self::Appearance => ("Appearance", "appearance", (0x81_8CF8, 0x4F_46E5), "look theme dark light color"),
            Self::Wallpaper => ("Wallpaper", "wallpaper", (0x38_BDF8, 0x1D_4ED8), "background picture desktop"),
            Self::Sound => ("Sound", "audio", (0xF4_72B6, 0xDB_2777), "volume loud quiet"),
            Self::Password => ("Password", "lock", (0x34_D399, 0x05_9669), "lock login encryption security"),
            Self::Apps => ("App Permissions", "capabilities", (0x60_A5FA, 0x25_63EB), "apps access files internet privacy"),
            Self::Time => ("Date & Time", "clock", (0xFB_923C, 0xEA_580C), "zone clock hour keyboard language layout"),
            Self::Storage => ("Storage", "storage", (0x94_A3B8, 0x47_5569), "disk space free"),
            Self::Update => ("Software Update", "softbus", (0x38_BDF8, 0x25_63EB), "update software upgrade version download install restart"),
            Self::About => ("About", "info", (0x94_A3B8, 0x47_5569), "version memory processor system name device"),
        }
    }
}

struct Settings {
    place: Place,
    /// On a phone: the list covers the page.
    in_list: bool,
    /// The app whose permissions are shown, as its number in `APPS`.
    app: Option<usize>,
    scroll: i32,
    list_scroll: i32,
    search: Field,
    searching: bool,
    zone: i32,
    keyboard: usize,
    second_keyboard: Option<usize>,
    volume: i32,
    /// The volume is being changed with the mouse.
    sliding: bool,
    wallpaper: Option<usize>,
    samples: Samples,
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
    /// Of the user and of the device, in the order of `Name::ALL`.
    names: [String; 2],
    /// The one that is being changed.
    naming: Option<(Name, Field)>,
    update: updates::State,
    update_trouble: String,
    update_auto_check: bool,
    update_auto_download: bool,
}

fn main(_: u64) -> u32 {
    let mut app = Settings {
        place: Place::Appearance,
        in_list: true,
        app: None,
        scroll: 0,
        list_scroll: 0,
        search: Field::default(),
        searching: false,
        zone: settings::load_zone(),
        keyboard: settings::load_keyboard(),
        second_keyboard: settings::load_second_keyboard(),
        names: Name::ALL.map(settings::load_name),
        naming: None,
        volume: settings::load_volume(),
        sliding: false,
        wallpaper: settings::load_wallpaper(),
        samples: Samples::default(),
        access: APPS.each_ref().map(settings::load_access),
        disk: files::disk_state().unwrap_or_default(),
        fields: empty_fields(),
        active: 0,
        message: String::new(),
        link: link::State::default(),
        entering: None,
        forgetting: false,
        update: updates::State::default(),
        update_trouble: String::new(),
        update_auto_check: settings::load_update_check(),
        update_auto_download: settings::load_update_download(),
    };
    ui::run("settings", (860, 580), None, &mut app)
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
        let held = (self.forgetting || self.naming.is_some()).then(|| ui.hold_event());
        if held == Some(Event::Tick) {
            match self.place {
                Place::Link => self.look_at_link(),
                Place::Update => self.look_at_update(),
                _ => {}
            }
        }
        let narrow = ui.area.w < NARROW;
        let mut page = ui.area;
        if !narrow {
            let list = Rect { w: LIST_W, ..page };
            page = Rect::new(page.x + LIST_W, page.y, page.w - LIST_W, page.h);
            self.list(ui, list, false);
            ui.canvas.fill(Rect::new(page.x - 1, page.y, 1, page.h), ui.theme.border);
        } else if self.in_list {
            self.list(ui, page, true);
        }
        if !narrow || !self.in_list {
            self.page(ui, page, narrow);
        }
        if let Some(held) = held {
            ui.event = held;
            if let Some((name, field)) = &mut self.naming {
                if let Some(answer) = ui.ask_name(name.title(), field, "Save") {
                    let name = *name;
                    self.naming = None;
                    if let Some(text) = answer {
                        self.rename(name, &text);
                    }
                }
                return;
            }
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

/// The list.
impl Settings {
    fn found(&self) -> impl Iterator<Item = (&'static str, Vec<Place>)> + use<> {
        let wanted = self.search.text.clone();
        GROUPS.into_iter().filter_map(move |(caption, places)| {
            let fits = |p: &Place| matches(&wanted, &[p.info().0, p.info().3]);
            let places: Vec<_> = places.iter().copied().filter(fits).collect();
            (!places.is_empty()).then_some((caption, places))
        })
    }

    fn go(&mut self, place: Place) {
        self.place = place;
        self.in_list = false;
        self.app = None;
        self.scroll = 0;
        self.sliding = false;
        self.message.clear();
        self.fields = empty_fields();
        self.active = 0;
        self.entering = None;
        match place {
            Place::Link => self.look_at_link(),
            Place::Sound => self.volume = settings::load_volume(), // The keys change it, too.
            Place::Update => {
                self.update_auto_check = settings::load_update_check();
                self.update_auto_download = settings::load_update_download();
                self.look_at_update();
            }
            _ => {}
        }
    }

    /// Keys for the list. The page does not get those.
    fn list_key(&mut self, ui: &mut Ui) {
        let Some(k) = ui.key() else { return };
        let all: Vec<Place> = self.found().flat_map(|g| g.1).collect();
        let at = all.iter().position(|p| *p == self.place);
        let to = match k.code {
            _ if k.shortcut() == Some(b'f') => {
                self.searching = true;
                None
            }
            key::UP => at.map_or(all.first(), |i| all.get(i.saturating_sub(1))),
            key::DOWN => at.map_or(all.first(), |i| all.get(i + 1)),
            key::ENTER if self.searching => {
                self.searching = false;
                self.search = Field::default();
                at.map_or(all.first(), |i| all.get(i))
            }
            key::ESC if self.searching => {
                self.searching = false;
                self.search = Field::default();
                None
            }
            _ => return,
        };
        let is_other = to.is_some_and(|p| *p != self.place);
        if let Some(place) = to.copied().filter(|_| is_other || k.code == key::ENTER) {
            self.go(place);
        }
        ui.event = Event::None;
    }

    fn list(&mut self, ui: &mut Ui, area: Rect, narrow: bool) {
        let t = ui.theme;
        self.list_key(ui);
        ui.canvas.fill(area, t.sidebar);
        let mut rest = area.inset(12);
        let field = rest.cut_top(34);
        if let Event::Down { x, y, .. } = ui.event {
            self.searching = field.contains(x, y);
        }
        match self.searching {
            true => drop(ui.field(field, &mut self.search)),
            false => ui.draw_field(field, &self.search, false),
        }
        if self.search.text.is_empty() {
            ui.canvas.symbol(Rect::new(field.x + 10, field.y + 9, 16, 16), "search", t.muted, t.muted);
            let hint = Rect::new(field.x + 34, field.y, field.w - 40, field.h);
            ui.canvas.label(hint, "Search", Font::Ui, t.muted);
        }
        if self.searching && ui.key().is_some() {
            ui.event = Event::None; // Typed into the field.
        }
        rest.cut_top(10);

        let clip = ui.canvas.clip();
        ui.canvas.set_clip(rest.intersect(clip));
        if let Event::Wheel(steps) = ui.event {
            self.list_scroll += steps * 48;
        }
        let row_h = if narrow { 44 } else { 34 };
        let mut y = rest.y - self.list_scroll;
        let mut chosen = None;
        let is_seen = |y: i32| y >= rest.y;
        if self.search.text.is_empty() {
            let card = Rect::new(rest.x, y, rest.w, 56);
            ui.canvas.round(card, 10, form::grounds(t).1);
            ui.canvas.mark(Rect::new(card.x + 8, card.y + 8, 40, 40), t);
            let words = Rect::new(card.x + 56, card.y + 8, card.w - 60, 20);
            ui.canvas.label(words, "VayraOS", Font::Ui, t.text);
            ui.canvas.label(words.moved(0, 20), &format!("Version {}", system::RUNNING_VERSION), Font::Ui, t.muted);
            if ui.pressed(card).is_some() && is_seen(card.bottom()) {
                chosen = Some(Place::About);
            }
            y += 62;
        }
        for (caption, places) in self.found() {
            ui.canvas.label(Rect::new(rest.x + 8, y, rest.w - 8, 24), caption, Font::Ui, t.muted);
            y += 24;
            if narrow {
                let card = Rect::new(rest.x, y, rest.w, row_h * places.len() as i32);
                ui.canvas.round(card, 12, form::grounds(t).1);
            }
            for place in places {
                let row = Rect::new(rest.x, y, rest.w, row_h);
                let (name, icon, colors, _) = place.info();
                if place == self.place && !narrow {
                    ui.canvas.round(row.inset(1), 8, t.accent_soft);
                }
                ui.canvas.tile(Rect::new(row.x + 8, row.y + (row_h - 24) / 2, 24, 24), icon, colors);
                ui.canvas.label(Rect::new(row.x + 42, row.y, row.w - 60, row_h), name, Font::Ui, t.text);
                if narrow {
                    let chevron = Rect::new(row.right() - 26, row.y + (row_h - 16) / 2, 16, 16);
                    ui.canvas.symbol(chevron, "chevron-right", t.muted, t.muted);
                }
                if ui.pressed(row.intersect(rest)).is_some() {
                    chosen = Some(place);
                }
                y += row_h;
            }
            y += 6;
        }
        let height = y + self.list_scroll - rest.y;
        if height <= 6 {
            ui.canvas.label(Rect::new(rest.x + 8, rest.y, rest.w - 8, 30), "Nothing found", Font::Ui, t.muted);
        }
        self.list_scroll = self.list_scroll.clamp(0, (height - rest.h).max(0));
        ui.scrollbar(rest, self.list_scroll as usize, rest.h as usize, height.max(0) as usize);
        ui.canvas.set_clip(clip);
        if let Some(place) = chosen {
            self.go(place);
            ui.event = Event::None; // Not for the page below it.
        }
    }
}

/// The pages.
impl Settings {
    fn keep(&mut self, result: Outcome) {
        self.message = result.err().map_or(String::new(), |e| format!("This is not kept: {e}"));
    }

    fn page(&mut self, ui: &mut Ui, mut area: Rect, narrow: bool) {
        let t = ui.theme;
        if !self.message.is_empty() {
            let line = area.cut_bottom(40);
            ui.canvas.fill(line, form::grounds(t).0);
            ui.canvas.label(Rect::new(line.x + 24, line.y, line.w - 48, 34), &self.message, Font::Ui, t.amber);
        }
        let title = match self.app {
            Some(i) => APPS[i].title,
            None => self.place.info().0,
        };
        // Else its keys would also go back.
        let has_back = narrow || self.app.is_some();
        let is_entering = self.entering.is_some();
        let mut scroll = self.scroll;
        let (mut p, back) = Page::new(ui, area, &mut scroll, title, has_back);
        if back && !is_entering {
            p.ui.event = Event::None;
        }
        match self.place {
            Place::Link => self.devices(&mut p),
            Place::Appearance => self.appearance(&mut p),
            Place::Wallpaper => self.wallpapers(&mut p),
            Place::Sound => self.sound(&mut p),
            Place::Password => self.password(&mut p),
            Place::Apps => self.apps(&mut p),
            Place::Time => self.time(&mut p),
            Place::Storage => storage(&mut p),
            Place::Update => self.software_update(&mut p),
            Place::About => self.about(&mut p),
        }
        let (place, app) = (self.place, self.app);
        p.end();
        let is_same = (place, app, title) == (self.place, self.app, self.title());
        self.scroll = if is_same { scroll } else { 0 };
        if back && !is_entering {
            match self.app {
                Some(_) => (self.app, self.scroll) = (None, 0),
                None => self.in_list = true,
            }
            self.message.clear();
        }
    }

    fn title(&self) -> &'static str {
        self.app.map_or(self.place.info().0, |i| APPS[i].title)
    }

    fn appearance(&mut self, p: &mut Page) {
        p.caption("Theme");
        if let Some(i) = p.themes(&mut self.samples) {
            self.keep(settings::save_theme(i));
            tell_desktop(request::THEME, i as i32);
        }
        p.group(1);
        let name = self.wallpaper.map_or("Goes with the theme", |n| WALLPAPERS[n].1);
        let (_, icon, colors, _) = Place::Wallpaper.info();
        if p.link(|ui, r| ui.canvas.tile(r, icon, colors), "Wallpaper", name) {
            self.go(Place::Wallpaper);
        }
    }

    fn wallpapers(&mut self, p: &mut Page) {
        let t = p.theme();
        let own = settings::wallpaper_of(THEMES.iter().position(|x| core::ptr::eq(x, t)).unwrap_or(0));
        let mut to = self.wallpaper;
        p.group(1);
        if p.toggle("Use the wallpaper of the theme", self.wallpaper.is_none()) {
            to = if self.wallpaper.is_none() { Some(own) } else { None };
        }
        p.caption("Wallpapers");
        let columns = if p.width() < 440 { 2 } else { 3 };
        let w = (p.width() - 28 + 14) / columns;
        let (sample_h, step) = ((w - 14) * 9 / 16, (w - 14) * 9 / 16 + 40);
        let lines = (WALLPAPERS.len() as i32 + columns - 1) / columns;
        let inside = p.card(lines * step + 20);
        for (i, (_, name)) in WALLPAPERS.iter().enumerate() {
            let (x, y) = (i as i32 % columns * w, i as i32 / columns * step);
            let sample = Rect::new(inside.x + x, inside.y + y, w - 14, sample_h);
            self.samples.draw(p.ui, sample, i);
            let shown = self.wallpaper.unwrap_or(own) == i;
            form::frame_sample(p.ui, sample, shown);
            let color = if shown { t.accent } else { t.text };
            p.ui.canvas.centered(Rect::new(sample.x, sample.bottom() + 5, sample.w, 26), name, Font::Ui, color);
            if p.ui.pressed(Rect { h: step - 6, ..sample }).is_some() {
                to = Some(i);
            }
        }
        if to != self.wallpaper {
            self.wallpaper = to;
            self.keep(settings::save_wallpaper(to));
            tell_desktop(request::WALLPAPER, 0);
        }
    }

    fn sound(&mut self, p: &mut Page) {
        if env::sound().is_none() {
            p.group(1);
            p.value("Output", "No sound device");
            return;
        }
        let before = self.volume;
        if matches!(p.ui.event, Event::Focus) {
            self.volume = settings::load_volume(); // The keys change it, too.
        }
        let step = match p.ui.key().map(|k| k.code) {
            Some(key::LEFT) => -5,
            Some(key::RIGHT) => 5,
            _ => 0,
        };
        p.caption("Output");
        p.group(1);
        let mut volume = (self.volume + step).clamp(0, 100);
        let done = p.slider("Volume", &mut volume, &mut self.sliding);
        self.volume = volume;
        if volume != before {
            tell_desktop(request::VOLUME, volume);
        }
        if done || step != 0 {
            self.keep(settings::save_volume(volume));
        }
        p.note("The volume keys of the keyboard change it, too.");
    }

    fn time(&mut self, p: &mut Page) {
        if p.ui.event == Event::None {
            p.ui.wake_in(1000);
        }
        let now = time::local(self.zone);
        let t = p.theme();
        let inside = p.card(92);
        p.ui.canvas.centered(Rect::new(inside.x, inside.y, inside.w, 34), &time::clock(now), Font::Title, t.text);
        p.ui.canvas.centered(Rect::new(inside.x, inside.y + 34, inside.w, 26), &time::date(now), Font::Ui, t.muted);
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
        // 0 is none.
        let at = self.second_keyboard.map_or(0, |i| i + 1);
        let name = self.second_keyboard.map_or("None", |i| LAYOUTS[i].short);
        let by = p.stepper("Second keyboard", name, at > 0, at < LAYOUTS.len());
        if by != 0 {
            // The first one is left out.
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

    fn apps(&mut self, p: &mut Page) {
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

    fn password(&mut self, p: &mut Page) {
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
        p.ui.canvas.label(Rect::new(r.x + 54, r.y, r.w - 54, 20), state, Font::Ui, t.text);
        p.ui.canvas.label(Rect::new(r.x + 54, r.y + 20, r.w - 54, 20), about, Font::Ui, t.muted);
        if !self.disk.encrypted {
            return p.note("Disks from the first versions stay as they are. New ones are encrypted.");
        }
        let first = !self.disk.has_password as usize;
        self.active = self.active.max(first);
        let labels = ["Old password", "New password", "Once more"];
        let mut enter = false;
        let mut to = self.active;
        let last = labels.len() - 1;
        let is_typed_here = !self.searching;
        if let Some(k) = p.ui.key().filter(|k| k.code == key::TAB) {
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
            let w = (row.w - 120).min(300);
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
        p.space(-4);
        let row = p.button_row();
        let label = if self.disk.has_password { "Change" } else { "Set" };
        if p.ui.main_button(Rect::new(row.right() - 100, row.y, 100, 32), label, BLUE) || enter {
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

/// Sutra Link.
impl Settings {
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

    fn devices(&mut self, p: &mut Page) {
        match p.ui.event {
            Event::Tick => self.look_at_link(),
            Event::None => p.ui.wake_in(LOOK_MS),
            _ => {}
        }
        if !self.link.partner.is_empty() || !self.link.code.is_empty() {
            self.entering = None;
        }
        if !self.link.trouble.is_empty() {
            hero(p, "phone-link", "Not available", &self.link.trouble);
        } else if !self.link.partner.is_empty() {
            self.partner(p);
        } else if !self.link.code.is_empty() {
            self.show_code(p);
        } else if self.entering.is_some() {
            self.enter_code(p);
        } else {
            self.find_device(p);
        }
        let known = format!("Paired with {}", self.link.partner);
        if !self.link.message.is_empty() && self.link.message != known {
            let (t, r) = (p.theme(), p.button_row());
            p.ui.canvas.label(r, &self.link.message, Font::Ui, t.amber);
        }
    }

    fn partner(&mut self, p: &mut Page) {
        let state = if self.link.connected { "Connected" } else { "Looking for it ..." };
        let r = hero(p, "phone-link", &self.link.partner, state);
        let color = if self.link.connected { 0x10_B981 } else { p.theme().border };
        p.ui.canvas.circle(r.right() - 8, r.y + 20, 5, color);
        p.group(1);
        let on = self.link.clipboard;
        if p.toggle("Shared clipboard", on) {
            self.tell_link(link::request::SHARE_CLIPBOARD, &[!on as u8]);
        }
        p.note("What you copy on one device can be pasted on the other.");
        p.group(1);
        if p.action("Forget this device", true) {
            self.forgetting = true;
        }
        p.note("Files: \"Send\" copies a file to the other device, into Documents/Received.");
        p.note("Editor, Calculator: \"Continue\" at the top goes on there with what is open here.");
    }

    fn show_code(&mut self, p: &mut Page) {
        let t = p.theme();
        let inside = p.card(148);
        let words = Rect { h: 26, ..inside };
        p.ui.canvas.centered(words, "Enter this code on the other device", Font::Ui, t.text);
        draw_code(p.ui, Rect::new(inside.x, inside.y + 30, inside.w, 56), &self.link.code);
        let button = Rect::new(inside.x + inside.w / 2 - 50, inside.bottom() - 30, 100, 32);
        if p.ui.button(button, "Cancel", true) {
            self.tell_link(link::request::STOP, &[]);
        }
        p.note("There: Settings, Sutra Link. Both must be in the same network.");
    }

    fn find_device(&mut self, p: &mut Page) {
        hero(p, "phone-link", "Connect your devices", "One shows a code, the other enters it.");
        p.group(1);
        if p.action("Show a code", false) {
            self.tell_link(link::request::SHOW, &[]);
        }
        p.caption("Nearby");
        if self.link.found.is_empty() {
            p.group(1);
            let (r, _) = p.row();
            let color = p.theme().muted;
            return p.ui.canvas.label(r, "Devices that show a code appear here", Font::Ui, color);
        }
        let found = self.link.found.iter().take(4);
        p.group(found.len());
        for (address, name) in found {
            let [.., last] = address;
            let is_same = self.link.found.iter().filter(|f| f.1 == *name).count() > 1;
            let label = if is_same { format!("{name}  ({last})") } else { name.clone() };
            let colors = Place::Link.info().2;
            if p.link(|ui, r| ui.canvas.tile(r, "laptop", colors), &label, "Enter its code") {
                self.entering = Some((*address, name.clone(), String::new()));
            }
        }
    }

    fn enter_code(&mut self, p: &mut Page) {
        let Some((address, name, digits)) = &mut self.entering else { return };
        let t = p.theme();
        let inside = p.card(278);
        let words = Rect { h: 24, ..inside };
        p.ui.canvas.centered(words, &format!("The code that {name} shows"), Font::Ui, t.text);
        draw_code(p.ui, Rect::new(inside.x, inside.y + 26, inside.w, 56), digits);
        let mut typed = p.ui.key().filter(|_| !self.searching).and_then(|k| match k.code {
            key::BACKSPACE => Some('<'),
            key::ESC => Some('x'),
            _ => k.typed().filter(char::is_ascii_digit),
        });
        // For devices without a keyboard.
        let left = inside.x + (inside.w - 246) / 2;
        for (line, row) in ["123", "456", "789", "x0<"].iter().enumerate() {
            for (i, k) in row.chars().enumerate() {
                let label = match k {
                    'x' => "Cancel".into(),
                    '<' => "Delete".into(),
                    k => String::from(k),
                };
                let r = Rect::new(left + i as i32 * 84, inside.y + 88 + line as i32 * 42, 78, 36);
                if p.ui.button(r, &label, true) {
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
}

/// A card that says what the page is about. Returns the space in it.
fn hero(p: &mut Page, icon: &str, title: &str, about: &str) -> Rect {
    let (t, r) = (p.theme(), p.card(68));
    p.ui.canvas.tile(Rect::new(r.x, r.y, 40, 40), icon, Place::Link.info().2);
    p.ui.canvas.label(Rect::new(r.x + 54, r.y, r.w - 74, 20), title, Font::Ui, t.text);
    p.ui.canvas.label(Rect::new(r.x + 54, r.y + 20, r.w - 74, 20), about, Font::Ui, t.muted);
    r
}

/// A box for each digit, in the middle.
fn draw_code(ui: &mut Ui, area: Rect, code: &str) {
    let t = ui.theme;
    let mut digits = code.chars();
    let left = area.x + (area.w - 282) / 2;
    for i in 0..CODE_DIGITS as i32 {
        let r = Rect::new(left + i * 46 + i / 3 * 12, area.y + 4, 40, 48);
        ui.canvas.round(r, 8, t.sidebar);
        ui.canvas.outline(r, 8, t.border);
        if let Some(d) = digits.next() {
            ui.canvas.centered(r, d.encode_utf8(&mut [0; 4]), Font::Title, t.text);
        }
    }
}

fn storage(p: &mut Page) {
    let Ok(u) = files::usage() else {
        p.group(1);
        return p.value("Disk", "None");
    };
    let [free, total] = [u.free_blocks, u.total_blocks].map(|b| b * 4096);
    let used = total.saturating_sub(free);
    let percent = (used * 100 / total.max(1)) as i32;
    let t = p.theme();
    let r = p.card(82);
    p.ui.canvas.label(Rect { h: 22, ..r }, "Disk", Font::Ui, t.text);
    let text = format!("{} of {} used", ui::size(used), ui::size(total));
    let w = Font::Ui.width(&text);
    p.ui.canvas.label(Rect::new(r.right() - w, r.y, w, 22), &text, Font::Ui, t.muted);
    p.meter(Rect::new(r.x, r.y + 34, r.w, 12), percent);
    p.group(3);
    p.value("Free", &ui::size(free));
    p.value("Files", &format!("{}", u.files));
    p.value("Folders", &format!("{}", u.dirs));
}

impl Settings {
    fn about(&mut self, p: &mut Page) {
        let t = p.theme();
        let r = p.card(170);
        p.ui.canvas.mark(Rect::new(r.x + r.w / 2 - 44, r.y, 88, 88), t);
        p.ui.canvas.centered(Rect::new(r.x, r.y + 92, r.w, 28), "VayraOS", Font::Title, t.text);
        let version = &format!("Version {}", system::RUNNING_VERSION);
        p.ui.canvas.centered(Rect::new(r.x, r.y + 120, r.w, 22), version, Font::Ui, t.muted);
        let (free, total) = memory();
        p.group(3);
        p.value("Processor", &format!("{} cores", cpu_count()));
        p.value("Memory", &format!("{} free of {}", ui::size(free), ui::size(total)));
        p.value("Disk encryption", if self.disk.encrypted { "On" } else { "Off" });
        p.group(2);
        for (name, value) in Name::ALL.into_iter().zip(&self.names) {
            let icon = if name == Name::User { "appearance" } else { "laptop" };
            if p.link(|ui, r| ui.canvas.tile(r, icon, Place::About.info().2), name.title(), value) {
                self.naming = Some((name, Field::new(value)));
            }
        }
        p.note("Your other devices see the name of this one.");
    }

    fn rename(&mut self, name: Name, text: &str) {
        self.keep(settings::save_name(name, text));
        self.names = Name::ALL.map(settings::load_name);
        if name == Name::Device {
            tell_desktop(request::DEVICE, 0);
        }
    }
}

/// Software Update.
impl Settings {
    fn look_at_update(&mut self) {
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

    fn software_update(&mut self, p: &mut Page) {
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
            update_card(p, "softbus", Place::Update.info().2, "Not available", "Updates are not available on this device.", None);
            p.group(1);
            p.value("Current version", system::RUNNING_VERSION);
            p.note("Automatic updates require an installed PC system with two copies of VayraOS.");
            return;
        }
        if !self.update_trouble.is_empty() && self.update.running_version.is_empty() {
            update_card(p, "alerts", (0xFB_BF24, 0xD9_7706), "Not available", &self.update_trouble, None);
            p.group(1);
            p.value("Current version", system::RUNNING_VERSION);
            return;
        }
        if !self.update.has_key {
            update_card(p, "lock", (0x94_A3B8, 0x47_5569), "Not available", "No update key is built into this system.", None);
            p.group(1);
            p.value("Current version", &running);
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
            update_card(p, "alerts", (0xFB_BF24, 0xD9_7706), "Previous update failed", &msg, None);
        }

        let (title, body, icon, colors, meter) = match self.update.phase {
            Phase::Idle if self.update.trying => (
                String::from("Checking this version"),
                String::from("Waiting for this system to finish starting before updating."),
                "clock",
                (0xFB_923C, 0xEA_580C),
                None,
            ),
            Phase::Idle => (
                String::from("Software Update"),
                String::from("Press Check now to look for updates."),
                "softbus",
                Place::Update.info().2,
                None,
            ),
            Phase::Checking => (
                String::from("Checking for updates ..."),
                String::from("Contacting the update server."),
                "softbus",
                Place::Update.info().2,
                None,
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
                (String::from("Up to date"), checked, "check", (0x34_D399, 0x05_9669), None)
            }
            Phase::Available => (
                format!("Version {} is available", self.update.next_version),
                String::from("Ready to download and install."),
                "softbus",
                Place::Update.info().2,
                None,
            ),
            Phase::Downloading(pct) => (
                format!("Downloading {} ...", self.update.next_version),
                format!("{pct} %"),
                "softbus",
                Place::Update.info().2,
                Some(pct as i32),
            ),
            Phase::Ready => {
                let name = if self.update.next_version.is_empty() {
                    String::from("Update is ready")
                } else {
                    format!("VayraOS {} is ready", self.update.next_version)
                };
                (name, String::from("Restart to finish updating."), "check", (0x34_D399, 0x05_9669), None)
            }
            Phase::Failed => {
                let why = if !self.update.reason.is_empty() {
                    self.update.reason.clone()
                } else if !self.update_trouble.is_empty() {
                    self.update_trouble.clone()
                } else {
                    String::from("Something went wrong.")
                };
                (String::from("Update failed"), why, "alerts", (0xFB_BF24, 0xD9_7706), None)
            }
        };
        update_card(p, icon, colors, &title, &body, meter);

        match self.update.phase {
            Phase::Idle | Phase::UpToDate | Phase::Failed => {
                if update_buttons(p, &[("Check now", true)]) == Some(0) {
                    self.run_update_action(updates::check());
                }
            }
            Phase::Available => match update_buttons(p, &[("Download and install", true), ("Check now", false)]) {
                Some(0) => self.run_update_action(updates::install()),
                Some(1) => self.run_update_action(updates::check()),
                _ => {}
            },
            Phase::Checking | Phase::Downloading(_) => {
                if update_buttons(p, &[("Cancel", false)]) == Some(0) {
                    self.run_update_action(updates::cancel());
                }
            }
            Phase::Ready => {
                if update_buttons(p, &[("Restart now", true)]) == Some(0) {
                    tell_desktop(request::RESTART, 0);
                }
                p.note("Otherwise, the new version is used the next time the computer starts.");
            }
        }

        p.group(1);
        p.value("Current version", &running);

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

/// A status card that wraps long text so wide and narrow layouts stay legible.
fn update_card(p: &mut Page, icon: &str, colors: (u32, u32), title: &str, body: &str, meter: Option<i32>) {
    let t = p.theme();
    let text_w = (p.width() - 28 - 54).max(40);
    let body_lines = form::lines(body, text_w);
    let text_h = 22 + (body_lines.len().max(1) as i32) * NOTE_LINE_H;
    let meter_h = if meter.is_some() { 20 } else { 0 };
    let inner_h = text_h.max(40) + meter_h;
    let r = p.card(inner_h + 28);
    p.ui.canvas.tile(Rect::new(r.x, r.y, 40, 40), icon, colors);
    p.ui.canvas.label(Rect::new(r.x + 54, r.y, text_w, 22), title, Font::Ui, t.text);
    for (i, line) in body_lines.iter().enumerate() {
        p.ui.canvas.label(Rect::new(r.x + 54, r.y + 22 + i as i32 * NOTE_LINE_H, text_w, NOTE_LINE_H), line, Font::Ui, t.muted);
    }
    if let Some(pct) = meter {
        p.meter(Rect::new(r.x, r.y + text_h.max(40) + 8, r.w, 10), pct);
    }
}

fn update_buttons(p: &mut Page, items: &[(&str, bool)]) -> Option<usize> {
    let max_w = p.width();
    let mut row_items: Vec<(usize, &str, bool, i32)> = Vec::new();
    let mut used = 0i32;
    let mut pressed = None;
    let draw_row = |p: &mut Page, batch: &mut Vec<(usize, &str, bool, i32)>, hit: &mut Option<usize>| {
        let row = p.button_row();
        let mut x = row.x;
        for (idx, label, main, w) in batch.drain(..) {
            let r = Rect::new(x, row.y, w, 32);
            let clicked = if main { p.ui.main_button(r, label, BLUE) } else { p.ui.button(r, label, true) };
            if clicked {
                *hit = Some(idx);
            }
            x += w + 8;
        }
    };
    for (i, &(label, main)) in items.iter().enumerate() {
        let w = (Font::Ui.width(label) + 28).min(max_w);
        let gap = if row_items.is_empty() { 0 } else { 8 };
        if !row_items.is_empty() && used + gap + w > max_w {
            draw_row(p, &mut row_items, &mut pressed);
            used = 0;
        }
        let gap = if row_items.is_empty() { 0 } else { 8 };
        row_items.push((i, label, main, w));
        used += gap + w;
    }
    if !row_items.is_empty() {
        draw_row(p, &mut row_items, &mut pressed);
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
