//! Settings: a macOS-style sidebar of grouped pages, and the chosen page beside it.
//! On narrow screens the list and the page take turns.
#![no_std]
#![no_main]

extern crate alloc;

#[path = "settings/connections.rs"]
mod connections;
#[path = "settings/personal.rs"]
mod personal;
#[path = "settings/system.rs"]
mod system;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use vayra_user::files::DiskState;
use vayra_user::form::{self, matches, Page, Samples};
use vayra_user::gfx::{Font, Rect};
use vayra_user::settings::{Access, Name};
use vayra_user::trees::Outcome;
use vayra_user::ui::{self, key, App, Event, Field, Ui};
use vayra_user::windows::{decode, encode, request, APPS};
use vayra_user::*;

entry!(main);

/// How often to ask how things stand while Sutra Link or Software Update is visible.
pub(crate) const LOOK_MS: u64 = 500;
/// With less room, the list and the page do not fit beside each other.
const NARROW: i32 = 600;
const LIST_W: i32 = 236;
/// Labels on the reply endpoint passed to `ui::run`.
const NET_REPLY: u32 = 1;
const PREFS_REPLY: u32 = 2;
/// How long to wait before telling the user that `netd` did not answer.
const NET_TIMEOUT_MS: u64 = 5_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Place {
    Link,
    Network,
    Wifi,
    Bluetooth,
    Appearance,
    Wallpaper,
    Display,
    Sound,
    Focus,
    Password,
    Apps,
    Time,
    Storage,
    Update,
    About,
}

const ALL_PLACES: [Place; 15] = [
    Place::Link,
    Place::Network,
    Place::Wifi,
    Place::Bluetooth,
    Place::Appearance,
    Place::Wallpaper,
    Place::Display,
    Place::Sound,
    Place::Focus,
    Place::Password,
    Place::Apps,
    Place::Time,
    Place::Storage,
    Place::Update,
    Place::About,
];

/// Sidebar groups below the Sutra Link device card, separated by a small gap.
const GROUPS: [&[Place]; 4] = [
    &[Place::Network, Place::Wifi, Place::Bluetooth],
    &[Place::Appearance, Place::Wallpaper, Place::Display, Place::Sound, Place::Focus],
    &[Place::Password, Place::Apps],
    &[Place::Time, Place::Storage, Place::Update, Place::About],
];

impl Place {
    pub(crate) const fn index(self) -> usize {
        self as usize
    }

    fn from_arg(arg: &str) -> Option<Self> {
        ALL_PLACES.into_iter().find(|p| windows::SETTINGS_PAGES[p.index()].0.eq_ignore_ascii_case(arg))
    }

    /// Title, icon name, tile colors, and search keywords.
    pub(crate) const fn info(self) -> (&'static str, &'static str, (u32, u32), &'static str) {
        let (_, title, icon, colors, words) = windows::SETTINGS_PAGES[self.index()];
        (title, icon, colors, words)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum NetInfo {
    Checking,
    Unavailable,
    Disconnected,
    Connected {
        addresses: Vec<String>,
        routers: Vec<String>,
        dns: Vec<String>,
    },
    NoReply,
}

pub(crate) struct Settings {
    pub(crate) place: Place,
    /// On narrow screens: the list covers the page.
    pub(crate) in_list: bool,
    /// The app whose permissions are shown, as its number in `APPS`.
    pub(crate) app: Option<usize>,
    pub(crate) scroll: i32,
    pub(crate) list_scroll: i32,
    pub(crate) search: Field,
    pub(crate) search_focused: bool,
    pub(crate) zone: i32,
    pub(crate) keyboard: usize,
    pub(crate) second_keyboard: Option<usize>,
    pub(crate) volume: i32,
    pub(crate) muted: bool,
    pub(crate) volume_before_mute: Option<i32>,
    /// The volume slider is being dragged.
    pub(crate) sliding: bool,
    pub(crate) brightness: i32,
    /// The brightness slider is being dragged.
    pub(crate) brightness_sliding: bool,
    pub(crate) night_light: bool,
    pub(crate) focus: bool,
    pub(crate) screen_size: Option<(i32, i32)>,
    pub(crate) wallpaper: Option<usize>,
    pub(crate) samples: Samples,
    /// The state of each app, in the order of `APPS`.
    pub(crate) access: [Access; APPS.len()],
    pub(crate) disk: DiskState,
    /// Old password, new password, new password again.
    pub(crate) fields: [Field; 3],
    pub(crate) active: usize,
    pub(crate) message: String,
    pub(crate) link: link::State,
    /// The device whose code is being entered, its name, and digits so far.
    pub(crate) entering: Option<([u8; 4], String, String)>,
    /// Asking whether to end the pairing.
    pub(crate) forgetting: bool,
    /// Of the user and of the device, in the order of `Name::ALL`.
    pub(crate) names: [String; 2],
    /// The name currently being edited.
    pub(crate) naming: Option<(Name, Field)>,
    pub(crate) update: updates::State,
    pub(crate) update_trouble: String,
    pub(crate) update_auto_check: bool,
    pub(crate) update_auto_download: bool,
    pub(crate) net: NetInfo,
    pub(crate) net_asked_at: Option<u64>,
    replies: Option<(Cap, Cap, Cap)>,
}

fn main(_: u64) -> u32 {
    let replies = endpoint().ok().and_then(|both| {
        let rx = both.restrict(Rights::READ).ok()?;
        let net_tx = both.label(NET_REPLY).ok().and_then(|c| {
            let w = c.restrict(Rights::WRITE).ok();
            let _ = c.close();
            w
        });
        let prefs_tx = both.label(PREFS_REPLY).ok().and_then(|c| {
            let w = c.restrict(Rights::WRITE).ok();
            let _ = c.close();
            w
        });
        let _ = both.close();
        match (net_tx, prefs_tx) {
            (Some(n), Some(p)) => Some((rx, n, p)),
            (n, p) => {
                let _ = rx.close();
                if let Some(c) = n { let _ = c.close(); }
                if let Some(c) = p { let _ = c.close(); }
                None
            }
        }
    });
    let extra = replies.map(|(rx, _, _)| rx);
    let mut app = Settings {
        place: Place::Appearance,
        in_list: true,
        app: None,
        scroll: 0,
        list_scroll: 0,
        search: Field::default(),
        search_focused: false,
        zone: settings::load_zone(),
        keyboard: settings::load_keyboard(),
        second_keyboard: settings::load_second_keyboard(),
        names: Name::ALL.map(settings::load_name),
        naming: None,
        volume: settings::load_volume(),
        muted: false,
        volume_before_mute: None,
        sliding: false,
        brightness: settings::load_brightness(),
        brightness_sliding: false,
        night_light: settings::load_night_light(),
        focus: settings::load_focus(),
        screen_size: None,
        wallpaper: settings::load_wallpaper(),
        samples: Samples::default(),
        access: APPS.each_ref().map(settings::load_access),
        disk: files::disk_state().unwrap_or_default(),
        fields: system::empty_fields(),
        active: 0,
        message: String::new(),
        link: link::State::default(),
        entering: None,
        forgetting: false,
        update: updates::State::default(),
        update_trouble: String::new(),
        update_auto_check: settings::load_update_check(),
        update_auto_download: settings::load_update_download(),
        net: NetInfo::Checking,
        net_asked_at: None,
        replies,
    };
    if let (Some((_, _, prefs_tx)), Some(server)) = (app.replies, env::windows()) {
        let _ = server.try_send_with(&[request::WATCH_PREFS], prefs_tx);
    }
    if let Some(place) = env::args().get(1).and_then(|a| Place::from_arg(a)) {
        app.go(place);
    }
    let code = ui::run("settings", (860, 580), extra, &mut app);
    if let Some((rx, net_tx, prefs_tx)) = app.replies {
        let _ = (net_tx.close(), prefs_tx.close(), rx.close());
    }
    code
}

pub(crate) fn tell_desktop(op: u8, number: i32) {
    if let Some(server) = env::windows() {
        let _ = server.send(&encode(op, &[number], &[]));
    }
}

impl Settings {
    pub(crate) fn keep(&mut self, result: Outcome) {
        self.message = result.err().map_or(String::new(), |e| format!("This is not kept: {e}"));
    }

    pub(crate) fn reload_prefs(&mut self) {
        if !self.sliding {
            self.volume = settings::load_volume();
        }
        if !self.brightness_sliding {
            self.brightness = settings::load_brightness();
        }
        self.night_light = settings::load_night_light();
        self.focus = settings::load_focus();
    }

    pub(crate) fn ask_net_status(&mut self) {
        let (Some((_, net_tx, _)), Some(server)) = (self.replies, env::windows()) else {
            self.net = NetInfo::Unavailable;
            self.net_asked_at = None;
            return;
        };
        if matches!(self.net, NetInfo::Unavailable | NetInfo::NoReply) {
            self.net = NetInfo::Checking;
        }
        match server.try_send_with(&[request::NET_STATUS], net_tx) {
            Ok(()) => self.net_asked_at = Some(time_ms()),
            Err(_) => {
                self.net = NetInfo::NoReply;
                self.net_asked_at = None;
            }
        }
    }

    fn apply_prefs_msg(&mut self, data: &[u8]) -> bool {
        let ([b, night, focus, vol, muted, sw, sh], _) = decode::<7>(data);
        let mut changed = false;
        let new_b = b.clamp(30, 100);
        if !self.brightness_sliding && self.brightness != new_b {
            self.brightness = new_b;
            changed = true;
        }
        let new_night = night != 0;
        if self.night_light != new_night {
            self.night_light = new_night;
            changed = true;
        }
        let new_focus = focus != 0;
        if self.focus != new_focus {
            self.focus = new_focus;
            changed = true;
        }
        let new_vol = vol.clamp(0, 100);
        let new_muted = muted != 0;
        if !self.sliding && (self.volume != new_vol || self.muted != new_muted) {
            self.volume = new_vol;
            self.muted = new_muted;
            changed = true;
        }
        let new_size = (sw > 0 && sh > 0).then_some((sw, sh));
        if new_size != self.screen_size {
            self.screen_size = new_size;
            changed = true;
        }
        changed
    }

    fn visible_places(&self) -> Vec<Place> {
        let wanted = self.search.text.clone();
        if wanted.trim().is_empty() {
            let mut all = Vec::with_capacity(ALL_PLACES.len());
            all.push(Place::Link);
            for group in GROUPS {
                all.extend_from_slice(group);
            }
            return all;
        }
        ALL_PLACES
            .into_iter()
            .filter(|p| matches(&wanted, &[p.info().0, p.info().3]))
            .collect()
    }

    pub(crate) fn go(&mut self, place: Place) {
        self.place = place;
        self.in_list = false;
        self.app = None;
        self.scroll = 0;
        self.sliding = false;
        self.brightness_sliding = false;
        self.message.clear();
        self.fields = system::empty_fields();
        self.active = 0;
        self.entering = None;
        match place {
            Place::Link => self.look_at_link(),
            Place::Network => self.ask_net_status(),
            Place::Display | Place::Focus => self.reload_prefs(),
            Place::Sound => self.reload_prefs(),
            Place::Storage => self.disk = files::disk_state().unwrap_or_default(),
            Place::Update => {
                self.update_auto_check = settings::load_update_check();
                self.update_auto_download = settings::load_update_download();
                self.look_at_update();
            }
            _ => {}
        }
    }

    fn title(&self) -> &'static str {
        self.app.map_or(self.place.info().0, |i| APPS[i].title)
    }
}

impl App for Settings {
    fn message(&mut self, ui: &mut Ui, data: &[u8], cap: Option<Cap>, sender: &Received) {
        if let Some(c) = cap {
            let _ = c.close();
        }
        match sender.label {
            NET_REPLY => {
                self.net_asked_at = None;
                let parsed = connections::parse_net_status(data);
                if parsed == self.net && self.place != Place::Network {
                    ui.is_unchanged();
                    return;
                }
                self.net = parsed;
                if self.place != Place::Network {
                    ui.is_unchanged();
                }
            }
            PREFS_REPLY => {
                if !self.apply_prefs_msg(data) {
                    ui.is_unchanged();
                }
            }
            _ => ui.is_unchanged(),
        }
    }

    fn frame(&mut self, ui: &mut Ui) {
        if ui.event == Event::Focus {
            self.reload_prefs();
            if self.place == Place::Network {
                self.ask_net_status();
            }
        }
        let held = (self.forgetting || self.naming.is_some()).then(|| ui.hold_event());
        if held == Some(Event::Tick) {
            self.handle_tick();
        } else if ui.event == Event::Tick {
            self.handle_tick();
        }
        let narrow = ui.area.w < NARROW;
        let mut page = ui.area;
        if !narrow {
            let list = Rect { w: LIST_W, ..page };
            page = Rect::new(page.x + LIST_W, page.y, page.w - LIST_W, page.h);
            self.list(ui, list, false);
            ui.canvas.fill(Rect::new(page.x - 1, page.y, 1, page.h), ui.theme.line);
        } else if self.in_list {
            self.list(ui, page, true);
        } else {
            self.search_focused = false;
            ui.focus_search(None);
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

impl Settings {
    fn handle_tick(&mut self) {
        if let Some(at) = self.net_asked_at {
            if self.net == NetInfo::Checking && time_ms().saturating_sub(at) >= NET_TIMEOUT_MS {
                self.net = NetInfo::NoReply;
                self.net_asked_at = None;
            }
        }
        match self.place {
            Place::Link => self.look_at_link(),
            Place::Update => self.look_at_update(),
            _ => {}
        }
    }

    fn list_key(&mut self, ui: &mut Ui, search_r: Rect) {
        let Some(k) = ui.key() else { return };
        if k.shortcut() == Some(b'f') {
            ui.focus_search(Some(search_r));
            self.search_focused = true;
            ui.event = Event::None;
            return;
        }
        let all = self.visible_places();
        let at = all.iter().position(|p| *p == self.place);
        let searching = ui.is_search_focused(search_r);
        let to = match k.code {
            key::UP => at.map_or(all.first(), |i| all.get(i.saturating_sub(1))),
            key::DOWN => at.map_or(all.first(), |i| all.get(i + 1)),
            key::ENTER if searching => {
                ui.focus_search(None);
                self.search_focused = false;
                self.search = Field::default();
                at.map_or(all.first(), |i| all.get(i))
            }
            key::ESC if searching => {
                ui.focus_search(None);
                self.search_focused = false;
                self.search = Field::default();
                ui.event = Event::None;
                return;
            }
            _ => return,
        };
        let is_other = to.is_some_and(|p| *p != self.place);
        if let Some(place) = to.copied().filter(|_| is_other || (searching && k.code == key::ENTER)) {
            self.go(place);
            if k.code == key::ENTER {
                ui.focus_search(None);
                self.search_focused = false;
            }
            self.reveal_in_list(place);
        }
        ui.event = Event::None;
    }

    fn reveal_in_list(&mut self, place: Place) {
        // Approximate top offset of each row so keyboard navigation keeps it scrolled into view.
        if !self.search.text.trim().is_empty() {
            self.list_scroll = 0;
            return;
        }
        let mut y = 0;
        if place == Place::Link {
            self.list_scroll = 0;
            return;
        }
        y += 66;
        for group in GROUPS {
            for &p in group {
                if p == place {
                    self.list_scroll = (y - 120).max(0);
                    return;
                }
                y += 32;
            }
            y += 10;
        }
    }

    fn list(&mut self, ui: &mut Ui, area: Rect, narrow: bool) {
        let t = ui.theme;
        ui.canvas.fill(area, t.sidebar);
        let mut rest = area.inset(12);
        let search_r = rest.cut_top(34);

        // Handle Ctrl+F, list arrows, Enter and Escape in search before `ui.search`.
        self.list_key(ui, search_r);
        let _ = ui.search(search_r, &mut self.search, "Search");
        self.search_focused = ui.is_search_focused(search_r);
        // `ui.search` leaves the key event in place; consume it so it never acts on the page.
        if self.search_focused && ui.key().is_some() {
            ui.event = Event::None;
        }

        rest.cut_top(12);
        let clip = ui.canvas.clip();
        ui.canvas.set_clip(rest.intersect(clip));
        if let Event::Wheel(steps) = ui.event {
            if narrow || ui.is_over(area) {
                self.list_scroll += steps * 48;
                ui.event = Event::None;
            }
        }
        let row_h = if narrow { 44 } else { 32 };
        let mut y = rest.y - self.list_scroll;
        let mut chosen = None;
        let searching = !self.search.text.trim().is_empty();

        if !searching {
            let card_h = if narrow { 60 } else { 54 };
            let card = Rect::new(rest.x, y, rest.w, card_h);
            let card_hit = card.intersect(rest);
            let over = ui.is_over(card_hit);
            let selected = self.place == Place::Link && !narrow;
            let bg = if selected {
                t.selection
            } else if over {
                t.hover
            } else {
                form::grounds(t).1
            };
            ui.canvas.round(card, 12, bg);
            let mark_s = if narrow { 40 } else { 36 };
            ui.canvas.mark(Rect::new(card.x + 9, card.y + (card_h - mark_s) / 2, mark_s, mark_s), t);
            let text_x = card.x + 9 + mark_s + 10;
            let text_w = (card.right() - text_x - if narrow { 24 } else { 8 }).max(0);
            let head = if !self.names[0].is_empty() {
                self.names[0].as_str()
            } else if !self.names[1].is_empty() {
                self.names[1].as_str()
            } else {
                "VayraOS"
            };
            let sub = if !self.link.partner.is_empty() {
                self.link.partner.as_str()
            } else {
                "Sutra Link"
            };
            let text_top = card.y + (card_h - (Font::Strong.height() + Font::Small.height() + 2)) / 2;
            ui.canvas.label(Rect::new(text_x, text_top, text_w, Font::Strong.height()), head, Font::Strong, t.text);
            ui.canvas.label(
                Rect::new(text_x, text_top + Font::Strong.height() + 2, text_w, Font::Small.height()),
                sub,
                Font::Small,
                t.muted,
            );
            if narrow {
                let chevron = Rect::new(card.right() - 24, card.y + (card_h - 16) / 2, 16, 16);
                ui.canvas.symbol(chevron, "chevron-right", t.muted, t.muted);
            }
            if ui.pressed(card_hit).is_some() {
                chosen = Some(Place::Link);
            }
            y += card_h + 12;

            for (gi, group) in GROUPS.iter().enumerate() {
                if narrow {
                    let gcard = Rect::new(rest.x, y, rest.w, row_h * group.len() as i32);
                    ui.canvas.round(gcard, 12, form::grounds(t).1);
                }
                for (ri, &place) in group.iter().enumerate() {
                    if narrow && ri > 0 {
                        ui.canvas.fill(Rect::new(rest.x + 42, y, (rest.w - 54).max(0), 1), t.line);
                    }
                    let row = Rect::new(rest.x, y, rest.w, row_h);
                    if self.sidebar_row(ui, row, rest, place, row_h, narrow) {
                        chosen = Some(place);
                    }
                    y += row_h;
                }
                if gi + 1 < GROUPS.len() {
                    y += 10;
                }
            }
        } else {
            let found = self.visible_places();
            if found.is_empty() {
                let empty_r = Rect::new(rest.x, rest.y, rest.w, rest.h.min(220));
                ui.empty(empty_r, "search", "Nothing found", "Try another setting name.", None);
            } else {
                if narrow {
                    let gcard = Rect::new(rest.x, y, rest.w, row_h * found.len() as i32);
                    ui.canvas.round(gcard, 12, form::grounds(t).1);
                }
                for (ri, place) in found.into_iter().enumerate() {
                    if narrow && ri > 0 {
                        ui.canvas.fill(Rect::new(rest.x + 42, y, (rest.w - 54).max(0), 1), t.line);
                    }
                    let row = Rect::new(rest.x, y, rest.w, row_h);
                    if self.sidebar_row(ui, row, rest, place, row_h, narrow) {
                        chosen = Some(place);
                    }
                    y += row_h;
                }
            }
        }

        let height = y + self.list_scroll - rest.y + 12;
        self.list_scroll = self.list_scroll.clamp(0, (height - rest.h).max(0));
        ui.scrollbar(rest, self.list_scroll as usize, rest.h as usize, height.max(0) as usize);
        ui.canvas.set_clip(clip);
        if let Some(place) = chosen {
            self.go(place);
            if narrow {
                ui.focus_search(None);
                self.search_focused = false;
            }
            ui.event = Event::None;
        }
    }

    fn sidebar_row(&mut self, ui: &mut Ui, row: Rect, clip_r: Rect, place: Place, row_h: i32, narrow: bool) -> bool {
        let t = ui.theme;
        let (name, icon, colors, _) = place.info();
        let selected = place == self.place && !narrow;
        ui.row(row, selected);
        let tile_s = if narrow { 24 } else { 22 };
        ui.canvas.tile(Rect::new(row.x + 8, row.y + (row_h - tile_s) / 2, tile_s, tile_s), icon, colors);
        let label_x = row.x + 8 + tile_s + 10;
        let label_w = (row.right() - label_x - if narrow { 26 } else { 10 }).max(0);
        let font = if selected { Font::Strong } else { Font::Ui };
        ui.canvas.label(Rect::new(label_x, row.y, label_w, row_h), name, font, t.text);
        if narrow {
            let chevron = Rect::new(row.right() - 24, row.y + (row_h - 16) / 2, 16, 16);
            ui.canvas.symbol(chevron, "chevron-right", t.muted, t.muted);
        }
        ui.pressed(row.intersect(clip_r)).is_some()
    }

    fn page(&mut self, ui: &mut Ui, mut area: Rect, narrow: bool) {
        let t = ui.theme;
        if !self.message.is_empty() {
            let line = area.cut_bottom(40);
            ui.canvas.fill(line, form::grounds(t).0);
            ui.canvas.label(Rect::new(line.x + 24, line.y, (line.w - 48).max(0), 34), &self.message, Font::Ui, t.amber);
        }
        let title = self.title();
        let has_back = narrow || self.app.is_some();
        let is_entering = self.entering.is_some();
        let mut scroll = self.scroll;
        let (mut p, back) = Page::new(ui, area, &mut scroll, title, has_back);
        if back && !is_entering {
            p.ui.event = Event::None;
        }
        match self.place {
            Place::Link => self.devices(&mut p),
            Place::Network => self.network(&mut p),
            Place::Wifi => self.wifi(&mut p),
            Place::Bluetooth => self.bluetooth(&mut p),
            Place::Appearance => self.appearance(&mut p),
            Place::Wallpaper => self.wallpapers(&mut p),
            Place::Display => self.display(&mut p),
            Place::Sound => self.sound(&mut p),
            Place::Focus => self.focus_page(&mut p),
            Place::Password => self.password(&mut p),
            Place::Apps => self.apps(&mut p),
            Place::Time => self.time(&mut p),
            Place::Storage => system::storage(&mut p),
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
}
