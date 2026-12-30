//! The window server: owns the screen, the mouse and the keyboard, starts apps and shows
//! their windows. It never waits for an app; one that stops answering only harms itself.
#![no_std]
#![no_main]

extern crate alloc;

mod control;
mod draw;
mod keys;
mod launcher;
mod menu;
mod paint;
mod panel;

use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use control::Control;
use keys::{Keyboard, ScreenKeyboard};
use launcher::Launcher;
use menu::LogoMenu;
use new_os_hal::keyboard::{read_strokes, Stroke};
use new_os_hal::objects::QUEUE_LEN;
use paint::Screen;
use panel::{Panel, Tab, Toast};
use vayra_user::env::Command;
use new_os_hal::access::allowed;
use vayra_user::files::{FileError, FsError, Grant};
use vayra_user::gfx::theme::{theme, Theme, THEMES};
use vayra_user::gfx::{Font, Rect};
use vayra_link::message::Kind;
use vayra_user::link::role;
use vayra_user::settings::Name;
use vayra_user::ui::key;
use vayra_user::gfx::kit;
use vayra_user::windows::{AppInfo, Cursor, MAX_CURSORS, PRINT, SETUP};
use vayra_user::windows::{app, decode, encode, event, request, ALT, APPS, CHOOSE, DOCK_APPS, DOWNLOADS};
use vayra_user::*;

entry!(main);

const BAR: i32 = 34;
const DOCK: i32 = 72;
const NAVIGATION: i32 = 52;
const TITLE: i32 = 34;
const RADIUS: i32 = 12;
/// Covers the largest window shadow (`spread = 18`, `offset_y = 6`).
const SHADOW: i32 = 24;
const MIN_SIZE: (i32, i32) = (280, 220);
/// Screens narrower than this get the phone layout.
const PHONE_WIDTH: i32 = 600;
/// How close to its edge a window can be grabbed for resizing.
const EDGE: i32 = 6;
const DOUBLE_CLICK_MS: u64 = 400;
/// How long an app may take to notice that it should close.
const CLOSE_MS: u64 = 2000;
const NOTICE_MS: u64 = 5000;
const RETRY_MS: u64 = 10;
/// How often to look whether apps that were not started from here still run.
const LOOK_MS: u64 = 500;
/// How long a window must be out of sight before it sleeps if memory is short.
const SHORT_SLEEP_MS: u64 = 10_000;
/// Each window needs a capability, and this program can hold 64.
const MAX_WINDOWS: usize = 16;
/// Events kept for an app that is busy.
const MAX_BACKLOG: usize = 200;
/// Label of messages from the server for the link to the other device.
const LINK: u32 = 1;
/// Label of messages from `updated`.
const UPDATER: u32 = 2;
/// Label of asynchronous `request::STATUS` replies from `netd`.
const NET_STATUS: u32 = 3;
/// Longest name of the other device in the bar.
const MAX_PARTNER: usize = 16;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum BarItem {
    Logo,
    Focus,
    Network,
    Volume,
    Search,
    Control,
    Bell,
    Clock,
}

pub struct Window {
    pid: u64,
    /// One of [`APPS`]' names, or something else.
    app: String,
    title: String,
    /// `None` while no program is there to get them.
    events: Option<Cap>,
    backlog: VecDeque<Vec<u8>>,
    /// With title bar.
    frame: Rect,
    /// Where it was before it was maximized.
    normal: Rect,
    maximized: bool,
    minimized: bool,
    pixels: *mut u8,
    /// Size of the content in memory.
    drawn: (i32, i32),
    /// The size last asked for, and whether its content has not arrived yet.
    asked: (i32, i32),
    resizing: bool,
    /// When to end it if it does not react.
    close_by: Option<u64>,
    /// The app does not listen any more: it has ended.
    gone: bool,
    sleep: Sleep,
    /// Whether it was ever asked to sleep: only then may it say that it does.
    asked_to_sleep: bool,
    /// Parts of the content where the mouse looks different.
    cursors: Vec<(Rect, Cursor)>,
    /// Since when nobody can see it, or when it was last asked to sleep.
    hidden_at: Option<u64>,
    /// It covers the whole screen, and where it was before.
    full: bool,
    before: Rect,
    /// It is always in front of everything else.
    is_setup: bool,
    /// Whether what is typed goes into a text.
    typing: bool,
    /// It wants to know where the mouse is.
    follows: bool,
}

/// A window that nobody sees needs no program: it ends, and is started again when needed.
#[derive(Clone, Copy, PartialEq)]
enum Sleep {
    Awake,
    /// It was asked, but may have a reason to go on.
    Asked,
    /// What the program needs to go on, and its length.
    Asleep(Cap, u32),
    /// Started, but it has not said so yet.
    Waking,
}

impl Window {
    fn shown(&self) -> bool {
        !self.minimized && !self.pixels.is_null()
    }

    /// The edges that can be moved from there.
    fn edges_at(&self, x: i32, y: i32) -> Option<Edges> {
        let f = self.frame;
        let edges = Edges {
            left: x < f.x + EDGE,
            right: x >= f.right() - EDGE,
            bottom: y >= f.bottom() - EDGE,
        };
        (!self.maximized && !self.full && (edges.left || edges.right || edges.bottom)).then_some(edges)
    }

    fn can_sleep(&self) -> bool {
        matches!(self.sleep, Sleep::Awake | Sleep::Asked) && self.app == "browser" && self.close_by.is_none()
    }

    fn content_area(&self, phone: bool) -> Rect {
        let mut area = self.frame;
        if !phone && !self.full {
            area.cut_top(TITLE);
            if !self.maximized {
                area = Rect::new(area.x + 1, area.y, area.w - 2, area.h - 1);
            }
        }
        area
    }

    fn send(&mut self, message: Vec<u8>) {
        if matches!(self.sleep, Sleep::Asleep(..) | Sleep::Waking) {
            return;
        }
        // Only the newest position matters to an app that is behind.
        let is_move = |m: &[u8]| m[0] == event::MOUSE && [event::MOUSE_DRAG, event::MOUSE_MOVE].contains(&(m[1] as i32));
        if is_move(&message) && self.backlog.back().is_some_and(|last| last[..2] == message[..2]) {
            self.backlog.pop_back();
        }
        if self.backlog.len() < MAX_BACKLOG {
            self.backlog.push_back(message);
        }
        self.send_backlog();
    }

    fn send_backlog(&mut self) {
        while let (Some(m), Some(events)) = (self.backlog.front(), self.events) {
            match events.try_send(m) {
                Err(SysError::WouldBlock) => return,
                result => self.gone |= result == Err(SysError::Closed),
            }
            self.backlog.pop_front();
        }
    }
}

#[derive(Clone, Copy)]
enum Grab {
    /// The mouse position belongs to the app until the button is released.
    Content(u64),
    /// Distance from the top left corner.
    Move(u64, i32, i32),
    /// Which edges, and how far the mouse is from them.
    Resize(u64, Edges, i32, i32),
}

#[derive(Clone, Copy, PartialEq)]
struct Edges {
    left: bool,
    right: bool,
    bottom: bool,
}

pub struct Desktop {
    screen: Screen,
    theme: &'static Theme,
    theme_number: usize,
    phone: bool,
    /// A Files in which the user chooses a file, and the app that gets it.
    choosing: Option<(u64, u64)>,
    /// From back to front. The last one gets the keyboard unless it is minimized.
    windows: Vec<Window>,
    /// The window that was told it has the keyboard.
    focused: Option<u64>,
    /// Programs started from here.
    children: Vec<Child>,
    /// The newest last.
    permits: VecDeque<Permit>,
    /// Not confirmed yet, and when to try again.
    unconfirmed: Vec<Change>,
    try_again_at: u64,
    /// Whether what the apps of an earlier desktop could use has ended: files, network.
    /// Until then new ones get nothing.
    earlier_ended: (bool, bool),
    /// The selected app while the launcher is open.
    launcher: Option<usize>,
    launcher_state: Launcher,
    notice: Option<Toast>,
    panel: Panel,
    control: Control,
    menu: LogoMenu,
    focus: bool,
    night_light: bool,
    brightness: i32,
    settings_net: Option<(Cap, u64)>,
    settings_prefs: Option<(u64, Cap)>,
    sent_prefs: (i32, bool, bool, i32, bool, i32, i32),
    bar_hover: Option<BarItem>,
    dock_hover: Option<usize>,
    traffic_hover: Option<u64>,
    mouse: (i32, i32),
    cursor: Cursor,
    grab: Option<Grab>,
    /// The program that was last told where the mouse is.
    under_mouse: Option<u64>,
    last_click: (u64, i32, i32, i32),
    keyboard: Keyboard,
    /// The one on the screen.
    keys: ScreenKeyboard,
    clipboard: Option<(Cap, i32)>,
    opened: i32,
    super_held: bool,
    /// Minutes from UTC.
    zone: i32,
    lock: Option<Lock>,
    link: Option<Link>,
    updater: Option<Updater>,
    update_announced: bool,
    /// For apps: they may play, but not change the volume.
    player: Option<Cap>,
    /// 0 to 100, and whether nothing is heard for now.
    volume: i32,
    muted: bool,
    /// See [`settings::load_sleep_after`]; in milliseconds.
    sleep_after: u64,
    /// Numbers for windows without a program.
    asleep: u64,
    /// Once every window is closed, turn the computer off, or start it anew.
    leaving: Option<bool>,
    user: String,
    /// Started from a USB stick: VayraOS can be installed.
    live: bool,
}

/// Below the apps in the launcher.
pub const EXITS: [&str; 3] = ["Lock", "Restart", "Shut down"];
pub const INSTALL: &str = "Install VayraOS";

/// The online update server (`updated`), present only on systems with two copies.
struct Updater {
    server: Cap,
    /// Restricted `SETTINGS` capability passed only to Settings.
    settings: Option<Cap>,
    prefs_sent: bool,
}

/// The link to the user's other device.
struct Link {
    server: Cap,
    /// Where it sends its events, and what the other device calls this one.
    events: Cap,
    name: String,
    /// For Files, which may only send.
    sender: Option<Cap>,
    /// For Settings.
    owner: Option<Cap>,
    /// Its name while it is connected.
    pub partner: Option<String>,
    /// Whether this device is paired with a partner (even if currently disconnected).
    pub paired: bool,
    /// The clipboard was changed, but the server was busy.
    unshared: bool,
    /// The app that was asked what it is doing.
    asked: Option<u64>,
}

/// A program started from here.
struct Child {
    pid: u64,
    title: &'static str,
    /// The files it may use.
    grants: Vec<Grant>,
}

/// What a started app was allowed, to change it later. Kept after its end, because programs that
/// it has started may go on.
struct Permit {
    pid: u64,
    app: &'static AppInfo,
    /// Files it was opened with.
    opened: Vec<Grant>,
    files: Option<u32>,
    network: Option<u32>,
}

/// What an app may use from now on, by its label.
enum Change {
    Files(u32, Vec<Grant>),
    Network(u32, bool),
}

impl Change {
    /// `false`: not certain.
    fn make(&self) -> bool {
        match self {
            Self::Files(label, grants) => files::grant_changed(*label, grants),
            Self::Network(label, allowed) => net::allow(*label, *allowed),
        }
    }

    fn replaces(&self, old: &Self) -> bool {
        match (self, old) {
            (Self::Files(a, _), Self::Files(b, _)) | (Self::Network(a, _), Self::Network(b, _)) => a == b,
            _ => false,
        }
    }
}

/// How soon to try again what a server did not confirm.
const TRY_AGAIN_MS: u64 = 500;

/// More than run at a time. What the oldest allowed ends.
const MAX_PERMITS: usize = 64;

/// What an app may use of the files: with what it may pass on, and in all.
fn file_grants(info: &AppInfo, access: settings::Access, opened: &[Grant]) -> (Vec<Grant>, Vec<Grant>) {
    let mut grants = access.files.grants(opened);
    if info.name == "browser" {
        grants.push(Grant { path: DOWNLOADS.into(), write: true });
    }
    let mut all = grants.clone();
    if info.keeps_data {
        all.push(Grant { path: info.own_folder(), write: true });
    }
    (grants, all)
}

/// The screen is locked: nothing but this is shown or can be used.
#[derive(Default)]
pub struct Lock {
    /// The keys, because it is not certain which keyboard this is.
    typed: Vec<Stroke>,
    /// The password is about to be checked, which takes a moment.
    checking: bool,
    message: &'static str,
}

fn main(_: u64) -> u32 {
    match run() {
        Ok(never) => never,
        Err(e) => {
            eprintln!("wm: {e}");
            1
        }
    }
}

fn run() -> Result<u32, String> {
    let fail = |e: SysError| format!("cannot start: {e:?}");
    let screen = Screen::open().ok_or("no screen")?;
    // Only the kernel sends to `system`, only apps to `clients`.
    let (system, clients) = (endpoint().map_err(fail)?, endpoint().map_err(fail)?);
    watch_children(system).map_err(fail)?;
    if let Some((device, _)) = env::screen() {
        device.listen_to_input(system).map_err(fail)?;
    }
    env::set_windows(clients.restrict(Rights::WRITE).map_err(fail)?);

    let phone = screen.area.w < PHONE_WIDTH;
    let mut d = Desktop {
        mouse: (screen.area.w / 2, screen.area.h / 2),
        cursor: Cursor::Default,
        screen,
        theme: theme(0),
        theme_number: 0,
        phone,
        choosing: None,
        windows: Vec::new(),
        focused: None,
        children: Vec::new(),
        permits: VecDeque::new(),
        unconfirmed: Vec::new(),
        try_again_at: 0,
        earlier_ended: (false, false),
        launcher: phone.then_some(0),
        launcher_state: Launcher::default(),
        notice: None,
        panel: Panel::default(),
        control: Control::new(env::network().and_then(|_| clients.label(NET_STATUS).ok())),
        menu: LogoMenu::default(),
        focus: false,
        night_light: false,
        brightness: 100,
        settings_net: None,
        settings_prefs: None,
        sent_prefs: (100, false, false, 0, false, 0, 0),
        bar_hover: None,
        dock_hover: None,
        traffic_hover: None,
        grab: None,
        under_mouse: None,
        last_click: (0, 0, 0, 0),
        keyboard: Keyboard::default(),
        keys: ScreenKeyboard::new(),
        clipboard: None,
        opened: 0,
        super_held: false,
        zone: 0,
        lock: None,
        link: start_link(clients, phone),
        updater: start_updater(clients),
        update_announced: false,
        player: sound::player(),
        volume: 0,
        muted: false,
        sleep_after: 0,
        asleep: 0,
        leaving: None,
        user: String::new(),
        live: env::has_option("live"),
    };
    d.end_earlier();
    d.lock();
    d.load_settings();
    d.ask_net_status(true);
    if d.live {
        d.start(&SETUP, &[], &[], None);
    }
    paint::paint(&mut d);
    println!("Desktop ready.");

    let mut buf = [0; MAX_MESSAGE];
    let mut minute = unix_time() / 60;
    let mut look_at = 0;
    loop {
        d.try_again();
        let mut wait = d.next_wait(look_at);
        if !d.unconfirmed.is_empty() {
            let ms = d.try_again_at.saturating_sub(time_ms());
            wait = Wait::Ms(match wait {
                Wait::Ms(other) => other.min(ms),
                _ => ms,
            });
        }
        // Everything that is waiting is handled before the screen is drawn once.
        for _ in 0..64 {
            match receive_any(system, clients, &mut buf, wait) {
                Ok((r, false)) => {
                    // What an app said just before it ended comes first: the file chosen in Files, for example.
                    if ended_child(r.sender, &buf[..r.len]).is_some() {
                        let mut said = [0; MAX_MESSAGE];
                        for _ in 0..QUEUE_LEN {
                            let Ok((r, _)) = receive_any(clients, clients, &mut said, Wait::Never) else { break };
                            d.client_message(&said[..r.len], r);
                        }
                    }
                    d.system_message(&buf[..r.len], r.sender)
                }
                Ok((r, true)) => d.client_message(&buf[..r.len], r),
                Err(SysError::TimedOut) => break,
                Err(e) => return Err(format!("{e:?}")),
            }
            wait = Wait::Never;
        }
        let now = time_ms();
        if now >= look_at {
            look_at = now + LOOK_MS;
            d.look_after_strangers();
        }
        d.windows.iter_mut().for_each(Window::send_backlog);
        d.share_clipboard();
        while let Some(i) = d.windows.iter().position(|w| w.gone) {
            d.remove(i);
        }
        d.end_unresponsive(now);
        if let Some(restart) = d.leaving.take_if(|_| d.windows.is_empty()) {
            paint::paint(&mut d);
            let problem = services::power(restart);
            d.show_notice(problem);
        }
        if let Some(toast) = d.notice.as_mut() {
            if toast.until <= now {
                d.damage_notice();
                d.notice = None;
            } else if toast.motion.is_active() {
                toast.motion.tick(now);
                d.damage_notice();
            }
        }
        d.control_tick(now);
        if d.settings_net.as_ref().is_some_and(|(_, since)| now.saturating_sub(*since) >= 5_000) {
            if let Some((reply, _)) = d.settings_net.take() {
                let _ = reply.close();
            }
        }
        d.sync_settings_prefs();
        d.panel_tick(now);
        d.menu_tick(now);
        d.launcher_tick(now);
        if unix_time() / 60 != minute {
            minute = unix_time() / 60;
            d.damage_bar();
            // Check Ethernet state along with the clock so idle wake-ups stay unchanged.
            d.ask_net_status(true);
            if d.lock.is_some() {
                d.screen.add_damage(d.screen.area);
            }
        }
        d.keep_full_in_front();
        d.look_after_sleep(now);
        d.repeat_key(now);
        d.update_focus();
        d.update_keys();
        d.update_cursor();
        paint::paint(&mut d);
        if d.lock.as_ref().is_some_and(|l| l.checking) {
            d.check_password();
            paint::paint(&mut d);
        }
    }
}

impl Desktop {
    /// How long nothing will happen by itself.
    fn next_wait(&self, look_at: u64) -> Wait {
        let now = time_ms();
        let mut ms = (60 - unix_time() % 60) * 1000;
        let mut until = |at: u64| ms = ms.min(at.saturating_sub(now));
        self.windows.iter().filter_map(|w| w.close_by).for_each(&mut until);
        if let Some(toast) = &self.notice {
            until(toast.until);
            if toast.motion.is_active() {
                until(now + draw::FRAME_MS);
            }
        }
        let animating = self.control.motion.is_active()
            || self.panel.motion.is_active()
            || self.menu.motion.is_active()
            || self.launcher_state.motion.is_active();
        if animating {
            until(now + draw::FRAME_MS);
        }
        if let Some(at) = self.control_next_wait(now) {
            until(at);
        }
        if let Some((_, since)) = self.settings_net {
            until(since.saturating_add(5_000).max(now + 100));
        }
        for at in self.windows.iter().filter(|w| w.can_sleep()).filter_map(|w| w.hidden_at) {
            [SHORT_SLEEP_MS, self.sleep_after].map(|ms| at + ms).into_iter().filter(|t| *t > now).for_each(&mut until);
        }
        if self.has_strangers() {
            until(look_at);
        }
        self.keys_repeat_at().into_iter().for_each(&mut until);
        let unshared = self.link.as_ref().is_some_and(|l| l.unshared);
        if unshared || self.windows.iter().any(|w| !w.backlog.is_empty()) {
            until(now + RETRY_MS);
        }
        Wait::Ms(ms)
    }

    fn load_settings(&mut self) {
        self.zone = settings::load_zone();
        self.set_theme(settings::load_theme());
        self.volume = settings::load_volume();
        self.focus = settings::load_focus();
        self.night_light = settings::load_night_light();
        self.brightness = settings::load_brightness();
        self.screen.set_color_adjust(self.brightness, self.night_light);
        self.sleep_after = settings::load_sleep_after() * 1000;
        sound::set_volume(self.volume);
        self.keyboard.load();
        self.user = settings::load_name(Name::User);
        self.tell_device_name();
        self.tell_updates();
        if settings::needs_setup() {
            self.start(&SETUP, &[], &[], None);
        }
    }

    /// For the keys that many keyboards have for this. They work on a locked screen, too.
    fn volume_key(&mut self, code: i32) {
        match code {
            keys::MUTE => self.muted ^= true,
            _ => {
                self.muted = false;
                let by = if code == keys::LOUDER { 10 } else { -10 };
                self.volume = (self.volume + by).clamp(0, 100);
                if self.lock.is_none() {
                    let _ = settings::save_volume(self.volume);
                }
            }
        }
        sound::set_volume(if self.muted { 0 } else { self.volume });
        self.damage_bar();
        if self.control.open {
            self.damage_control();
        }
        let text = match (env::sound(), self.muted) {
            (None, _) => "No sound device".into(),
            (_, true) => "Sound off".into(),
            _ => format!("Volume {} %", self.volume),
        };
        self.show_briefly(text);
    }

    // --- Lock ---

    fn lock(&mut self) {
        if self.lock.is_none() && files::needs_password() {
            self.set_panel(None);
            self.set_control(false);
            self.set_menu(false);
            self.set_launcher(self.phone.then_some(0));
            self.bar_hover = None;
            self.dock_hover = None;
            self.traffic_hover = None;
            self.release();
            self.lock = Some(Lock::default());
            self.screen.add_damage(self.screen.area);
        }
    }

    fn check_password(&mut self) {
        let Some(lock) = &mut self.lock else { return };
        // The chosen keyboard is in the settings, which are locked as well: at the start any of
        // them may be the right one. Most passwords are the same on all.
        let mut tried: Vec<String> = Vec::new();
        let mut result = Err(FileError::Fs(FsError::Denied));
        for layout in self.keyboard.all() {
            let password = read_strokes(&lock.typed, layout);
            if result != Err(FileError::Fs(FsError::Denied)) || tried.contains(&password) {
                continue;
            }
            result = files::unlock(&password);
            tried.push(password);
        }
        self.screen.add_damage(self.screen.area);
        if result.is_ok() {
            self.lock = None;
            self.load_settings();
            return;
        }
        *lock = Lock {
            message: match result {
                Err(FileError::Fs(FsError::Denied)) => "Wrong password",
                Err(FileError::Fs(FsError::NoMemory)) => "Not enough memory, try again",
                _ => "The disk cannot be read",
            },
            ..Lock::default()
        };
    }

    fn set_theme(&mut self, number: usize) {
        self.theme_number = number.min(THEMES.len() - 1);
        self.theme = theme(self.theme_number);
        self.set_wallpaper();
        for w in &mut self.windows {
            w.send(encode(event::THEME, &[self.theme_number as i32], &[]));
        }
    }

    // --- Layout ---

    /// Where windows can be.
    fn work_area(&self) -> Rect {
        let bottom = if self.phone { NAVIGATION } else { DOCK };
        let s = self.screen.area;
        let keys = if self.keys.shown { self.keys_area().h } else { 0 };
        Rect::new(0, BAR, s.w, s.h - BAR - bottom - keys)
    }

    fn dock_area(&self) -> Rect {
        let shown = DOCK_APPS.min(APPS.len());
        let w = (shown as i32 + 1) * 54 + 14;
        let s = self.screen.area;
        Rect::new((s.w - w) / 2, s.h - DOCK + 4, w, DOCK - 8)
    }

    fn dock_icon(&self, i: usize) -> Rect {
        let r = self.dock_area();
        Rect::new(r.x + 12 + i as i32 * 54, r.y + 7, 44, 44)
    }

    fn navigation_button(&self, i: usize) -> Rect {
        let s = self.screen.area;
        let left = |i: usize| s.w * i as i32 / 3;
        Rect::new(left(i), s.h - NAVIGATION, left(i + 1) - left(i), NAVIGATION)
    }

    pub fn clock_button(&self) -> Rect {
        let w = self.screen.area.w;
        if self.phone {
            let text = time::clock(time::local(self.zone));
            let cw = Font::Ui.width(&text) + 12;
            Rect::new(w - 4 - cw, 4, cw, BAR - 8)
        } else {
            // Fixed desktop slot keeps the bell at (1042..1076) on 1280 px screens.
            Rect::new(w - 198, 4, 192, BAR - 8)
        }
    }

    pub fn control_button(&self) -> Rect {
        let bell = self.bell();
        Rect::new(bell.x - 34, 4, 32, BAR - 8)
    }

    pub fn search_button(&self) -> Option<Rect> {
        (!self.phone).then(|| {
            let ctrl = self.control_button();
            Rect::new(ctrl.x - 34, 4, 32, BAR - 8)
        })
    }

    pub fn volume_button(&self) -> Option<Rect> {
        (!self.phone).then(|| {
            let prev = self.search_button().unwrap_or_else(|| self.control_button());
            Rect::new(prev.x - 34, 4, 32, BAR - 8)
        })
    }

    pub fn network_button(&self) -> Rect {
        let prev = if self.phone {
            self.control_button()
        } else {
            self.volume_button().unwrap_or_else(|| self.control_button())
        };
        Rect::new(prev.x - 34, 4, 32, BAR - 8)
    }

    pub fn focus_button(&self) -> Option<Rect> {
        self.focus.then(|| {
            let net = self.network_button();
            Rect::new(net.x - 32, 4, 30, BAR - 8)
        })
    }

    pub fn bar_left_icon_edge(&self) -> i32 {
        self.focus_button().unwrap_or_else(|| self.network_button()).x
    }

    pub fn bar_opens_control(&self, x: i32, y: i32) -> bool {
        self.control_button().contains(x, y)
            || self.network_button().contains(x, y)
            || self.volume_button().is_some_and(|r| r.contains(x, y))
            || self.focus_button().is_some_and(|r| r.contains(x, y))
    }

    fn bar_item_at(&self, x: i32, y: i32) -> Option<BarItem> {
        if y < 0 || y >= BAR {
            return None;
        }
        if self.logo_button().contains(x, y) {
            return Some(BarItem::Logo);
        }
        if self.clock_button().contains(x, y) {
            return Some(BarItem::Clock);
        }
        if self.bell().contains(x, y) {
            return Some(BarItem::Bell);
        }
        if self.control_button().contains(x, y) {
            return Some(BarItem::Control);
        }
        if self.search_button().is_some_and(|r| r.contains(x, y)) {
            return Some(BarItem::Search);
        }
        if self.volume_button().is_some_and(|r| r.contains(x, y)) {
            return Some(BarItem::Volume);
        }
        if self.network_button().contains(x, y) {
            return Some(BarItem::Network);
        }
        if self.focus_button().is_some_and(|r| r.contains(x, y)) {
            return Some(BarItem::Focus);
        }
        None
    }

    fn leave(&mut self, i: usize) {
        if i == 0 {
            self.set_launcher(self.phone.then_some(0));
            if !files::needs_password() {
                self.show_briefly("Set a password in Settings first".into());
            }
            return self.lock();
        }
        self.close_all(i == 1);
    }

    /// The computer goes off, or starts anew, once all windows are closed.
    fn close_all(&mut self, restart: bool) {
        self.leaving = Some(restart);
        self.set_launcher(None);
        self.set_control(false);
        self.set_menu(false);
        self.set_panel(None);
        // The one in front is asked last, so that it stays there if it has a question.
        for i in 0..self.windows.len() {
            self.close(i);
        }
    }

    fn damage_bar(&mut self) {
        self.screen.add_damage(Rect::new(0, 0, self.screen.area.w, BAR));
    }

    fn damage_dock(&mut self) {
        if !self.phone {
            let s = self.screen.area;
            self.screen.add_damage(Rect::new(0, s.h - DOCK - 38, s.w, DOCK + 38));
        }
    }

    fn damage_window(&mut self, i: usize) {
        if self.windows[i].shown() {
            self.screen.add_damage(self.windows[i].frame.inset(-SHADOW));
        }
    }

    fn damage_notice(&mut self) {
        self.screen.add_damage(self.toast_damage_rect());
    }

    /// Something that is worth seeing later, too.
    fn show_notice(&mut self, text: String) {
        self.notify(String::new(), 0, text);
    }

    /// `from`: the app that says it, if it is not the desktop.
    fn notify(&mut self, from: String, pid: u64, text: String) {
        // Focus mode suppresses pop-ups while still keeping notices behind the bell.
        if !self.focus {
            self.show_toast(from.clone(), pid, text.clone());
        }
        self.panel.remember(from, pid, text);
        self.damage_panel();
    }

    fn show_toast(&mut self, from: String, pid: u64, text: String) {
        let mut motion = draw::Motion::default();
        motion.start(time_ms());
        self.damage_notice();
        self.notice = Some(Toast { from, pid, text, until: time_ms() + NOTICE_MS, motion });
        self.damage_notice();
    }

    fn show_briefly(&mut self, text: String) {
        self.show_toast(String::new(), 0, text);
    }

    // --- Windows ---

    fn find(&self, pid: u64) -> Option<usize> {
        self.windows.iter().position(|w| w.pid == pid)
    }

    /// The window that has the keyboard.
    fn top(&self) -> Option<&Window> {
        let covered = self.lock.is_some() || self.launcher.is_some() && self.phone;
        self.windows.last().filter(|w| w.shown() && !covered)
    }

    fn update_focus(&mut self) {
        let is_covered = self.launcher.is_some() || self.panel.open.is_some() || self.control.open || self.menu.open;
        let top = self.top().map(|w| w.pid).filter(|_| !is_covered);
        if top == self.focused {
            return;
        }
        for (pid, has) in [(self.focused, 0), (top, 1)] {
            if let Some(i) = pid.and_then(|pid| self.find(pid)) {
                self.windows[i].send(encode(event::FOCUS, &[has, (self.sleep_after / 1000) as i32], &[]));
                self.damage_window(i);
            }
        }
        self.focused = top;
        self.damage_bar();
        self.damage_dock();
    }

    /// Shows a window in front of all others.
    fn raise(&mut self, i: usize) {
        self.set_launcher(None);
        self.set_panel(None);
        self.set_control(false);
        self.set_menu(false);
        self.windows[i].minimized = false;
        let w = self.windows.remove(i);
        if self.settings_prefs.is_some_and(|(pid, _)| pid == w.pid) {
            if let Some((_, cap)) = self.settings_prefs.take() {
                let _ = cap.close();
            }
        }
        self.windows.push(w);
        self.damage_window(self.windows.len() - 1);
        self.damage_bar();
        self.damage_dock();
    }

    /// Puts a window behind all others.
    fn lower(&mut self, i: usize) {
        self.damage_window(i);
        let w = self.windows.remove(i);
        if self.settings_prefs.is_some_and(|(pid, _)| pid == w.pid) {
            if let Some((_, cap)) = self.settings_prefs.take() {
                let _ = cap.close();
            }
        }
        self.windows.insert(0, w);
        self.damage_bar();
        self.damage_dock();
    }

    fn minimize(&mut self, i: usize) {
        self.lower(i);
        self.windows[0].minimized = true;
    }

    /// Brings the backmost window to the front, so repeating it visits all.
    fn switch(&mut self) {
        if !self.windows.is_empty() {
            self.raise(0);
        }
    }

    fn set_frame(&mut self, i: usize, frame: Rect) {
        if self.windows[i].frame != frame {
            self.damage_window(i);
            self.windows[i].frame = frame;
            self.damage_window(i);
            self.ask_size(i);
        }
    }

    /// Tells an app its new size, but only after it has drawn the previous one.
    fn ask_size(&mut self, i: usize) {
        let (phone, theme) = (self.phone, self.theme_number as i32);
        let w = &mut self.windows[i];
        let area = w.content_area(phone);
        if !w.resizing && w.asked != (area.w, area.h) {
            w.asked = (area.w, area.h);
            w.resizing = true;
            w.send(encode(event::RESIZE, &[area.w, area.h, theme, w.full as i32], &[]));
        }
    }

    /// Makes it cover the whole screen, or be a window again.
    fn set_full(&mut self, i: usize, on: bool) {
        let (full, work, phone) = (self.full_area(), self.work_area(), self.phone);
        let w = &mut self.windows[i];
        if w.full == on || w.is_setup {
            return;
        }
        w.full = on;
        let frame = if on {
            w.before = w.frame;
            full
        } else if phone || w.maximized {
            work
        } else {
            w.before
        };
        w.frame = frame;
        self.ask_size(i);
        self.screen.add_damage(self.screen.area);
        self.grab = None;
    }

    fn toggle_maximized(&mut self, i: usize) {
        self.damage_window(i);
        let work = self.work_area();
        let w = &mut self.windows[i];
        w.maximized = !w.maximized;
        let frame = if w.maximized {
            w.normal = w.frame;
            work
        } else {
            w.normal
        };
        self.set_frame(i, frame);
    }

    fn close(&mut self, i: usize) {
        let w = &mut self.windows[i];
        w.close_by.get_or_insert(time_ms() + CLOSE_MS);
        w.send(encode(event::CLOSE, &[], &[]));
    }

    fn remove(&mut self, i: usize) {
        self.damage_window(i);
        let w = self.windows.remove(i);
        if self.settings_prefs.is_some_and(|(pid, _)| pid == w.pid) {
            if let Some((_, cap)) = self.settings_prefs.take() {
                let _ = cap.close();
            }
        }
        if let Some(events) = w.events {
            let _ = events.close();
        }
        if let Sleep::Asleep(state, _) = w.sleep {
            let _ = state.close();
        }
        if !w.pixels.is_null() {
            let _ = unsafe { unmap(w.pixels) };
        }
        self.damage_bar();
        self.damage_dock();
        if self.phone && self.windows.is_empty() {
            self.set_launcher(Some(0));
        }
    }

    fn end_unresponsive(&mut self, now: u64) {
        while let Some(i) = self.windows.iter().position(|w| w.close_by.is_some_and(|t| t <= now)) {
            let (pid, title) = (self.windows[i].pid, self.windows[i].title.clone());
            let _ = kill(pid);
            self.remove(i);
            self.show_notice(format!("{title} did not respond and was ended"));
        }
    }

    // --- Programs ---

    fn is_child(&self, pid: u64) -> bool {
        self.children.iter().any(|c| c.pid == pid)
    }

    fn is_app(&self, pid: u64, title: &str) -> bool {
        self.children.iter().any(|c| c.pid == pid && c.title == title)
    }

    fn is_system_app(&self, pid: u64) -> bool {
        self.is_app(pid, "Settings") || self.is_app(pid, SETUP.title)
    }

    /// The files among `args`, with the access that `sender` has to them itself, so that
    /// an app cannot have others open what it may not use. `None` if there is such a file.
    fn passed_on(&self, args: &[String], sender: u64) -> Option<Vec<Grant>> {
        let mut paths = args.iter().filter(|a| a.starts_with('/')).peekable();
        if paths.peek().is_none() {
            return Some(Vec::new());
        }
        // What an app starts has at most the access of that app.
        let from = self.children.iter().find(|c| c.pid == sender || descends(sender, c.pid))?;
        paths
            .map(|p| allowed(&from.grants, p).map(|write| Grant { path: p.clone(), write }))
            .collect()
    }

    fn has_strangers(&self) -> bool {
        self.windows.iter().any(|w| self.is_strange(w))
    }

    fn is_strange(&self, w: &Window) -> bool {
        !matches!(w.sleep, Sleep::Asleep(..)) && !self.is_child(w.pid)
    }

    /// The end of a child is announced, that of a child's child is not.
    fn look_after_strangers(&mut self) {
        if !self.has_strangers() {
            return;
        }
        let Ok(running) = processes() else { return };
        while let Some(i) = self.windows.iter().position(|w| {
            self.is_strange(w) && !running.iter().any(|p| p.pid as u64 == w.pid)
        }) {
            self.remove(i);
        }
    }

    /// Starts an app, or shows it if it is one that needs only one window.
    fn launch(&mut self, name: &str, args: &[String], opened: &[Grant]) {
        let _ = self.launch_with(name, args, opened, None);
    }

    /// `state`: what the app was doing on the other device.
    fn launch_with(&mut self, name: &str, args: &[String], opened: &[Grant], state: Option<(Cap, u32)>) -> Option<u64> {
        self.set_launcher(None);
        let info = app(name)?;
        let mut single = self.phone && args.is_empty()
            || matches!(info.name, "calc" | "activity")
            || args.is_empty() && matches!(info.name, "settings" | "music" | "video");
        single &= state.is_none();
        if info.name == "settings" && !args.is_empty() {
            // Reopen Settings directly on the requested page without duplicating it.
            if let Some(i) = self.windows.iter().rposition(|w| w.app == "settings") {
                self.close(i);
            }
        }
        if let Some(i) = self.windows.iter().rposition(|w| single && w.app == name) {
            self.raise(i);
            return None;
        }
        // Nobody wants to hear two songs at once.
        if let Some(i) = self.windows.iter().position(|w| matches!(info.name, "music" | "video") && w.app == name) {
            self.close(i);
        }
        self.start(info, args, opened, state)
    }

    fn start(&mut self, info: &'static AppInfo, args: &[String], opened: &[Grant], state: Option<(Cap, u32)>) -> Option<u64> {
        let is_setup = info.name == SETUP.name;
        let access = settings::load_access(info);
        // Without files if there is no disk, or it is locked.
        let (grants, mut all) = file_grants(info, access, opened);
        if info.keeps_data {
            let _ = trees::make_folders(&info.own_folder());
        }
        // It may say whether pages can have scripts, which the Browser keeps there.
        for browser in app("browser").filter(|b| is_setup && trees::make_folders(&b.own_folder()).is_ok()) {
            all.push(Grant { path: browser.own_folder(), write: true });
        }
        self.end_earlier();
        let files = self.earlier_ended.0.then(|| files::grant_for_app(&all).ok()).flatten();
        let network = self.earlier_ended.1.then(|| net::for_app(access.internet || is_setup)).flatten();
        let started = Command {
            files: files.map(|f| f.0),
            network: network.map(|n| n.0),
            installs: is_setup,
            link: self.link.as_ref().and_then(|l| match info.name {
                "files" => l.sender,
                "settings" | "setup" => l.owner,
                _ => None,
            }),
            updates: self.updater.as_ref().and_then(|u| match info.name {
                "settings" => u.settings,
                _ => None,
            }),
            sound: self.player,
            state,
            ..Command::new(info.name, args)
        }
        .start();
        for (cap, _) in files.into_iter().chain(network) {
            let _ = cap.close();
        }
        self.permits.push_back(Permit {
            pid: started.unwrap_or(0),
            app: info,
            opened: opened.to_vec(),
            files: files.map(|f| f.1),
            network: network.map(|n| n.1),
        });
        if let Some(old) = (self.permits.len() > MAX_PERMITS || started.is_err()).then(|| {
            if started.is_err() { self.permits.pop_back() } else { self.permits.pop_front() }
        }) {
            for p in old {
                self.change(p.files.map(|label| Change::Files(label, Vec::new())));
                self.change(p.network.map(|label| Change::Network(label, false)));
            }
        }
        match started {
            Ok(pid) => self.children.push(Child {
                pid,
                title: info.title,
                grants,
            }),
            Err(_) => self.show_notice(format!("Not enough memory to start {}", info.title)),
        }
        started.ok()
    }

    /// Settings has changed what an app may use: that counts for those that run, too.
    fn change_access(&mut self, info: &'static AppInfo) {
        let access = settings::load_access(info);
        let mut changes = Vec::new();
        for p in self.permits.iter().filter(|p| p.app.name == info.name) {
            let (grants, all) = file_grants(info, access, &p.opened);
            changes.push(p.files.map(|label| Change::Files(label, all)));
            changes.push(p.network.map(|label| Change::Network(label, access.internet)));
            if let Some(c) = self.children.iter_mut().find(|c| c.pid == p.pid) {
                c.grants = grants;
            }
        }
        changes.into_iter().for_each(|c| self.change(c));
    }

    /// Makes a change, again and again until it is certain.
    fn change(&mut self, change: Option<Change>) {
        let Some(change) = change else { return };
        self.unconfirmed.retain(|old| !change.replaces(old));
        if !change.make() {
            self.unconfirmed.push(change);
            self.try_again_at = time_ms() + TRY_AGAIN_MS;
        }
    }

    fn try_again(&mut self) {
        if !self.unconfirmed.is_empty() && time_ms() >= self.try_again_at {
            // If the first does not work, the others can wait, so that the desktop does not.
            while self.unconfirmed.first().is_some_and(Change::make) {
                self.unconfirmed.remove(0);
            }
            if self.unconfirmed.len() > 1 {
                self.unconfirmed.rotate_left(1);
            }
            self.try_again_at = time_ms() + TRY_AGAIN_MS;
        }
    }

    /// If there was a desktop before this one, what its apps started may still run. Nobody could
    /// take back what they may use, so that ends before any app starts here.
    fn end_earlier(&mut self) {
        let (files, network) = self.earlier_ended;
        self.earlier_ended = (files || files::grant_changed(0, &[]), network || net::end_apps());
    }

    // --- Sleep ---

    /// Whether other windows cover it, or it is minimized.
    fn is_hidden(&self, i: usize) -> bool {
        let w = &self.windows[i];
        w.minimized || self.windows[i + 1..].iter().any(|o| o.shown() && o.frame.intersect(w.frame) == w.frame)
    }

    /// Asks windows that were out of sight for long to sleep, and wakes those that are seen.
    fn look_after_sleep(&mut self, now: u64) {
        let is_short = || {
            let (free, all) = memory();
            free < all / 8
        };
        for i in 0..self.windows.len() {
            if !self.is_hidden(i) {
                self.windows[i].hidden_at = None;
                match self.windows[i].sleep {
                    Sleep::Asked => self.windows[i].sleep = Sleep::Awake,
                    Sleep::Asleep(state, len) => {
                        self.wake(i, state, len);
                        return; // The order of the windows may be another one now.
                    }
                    _ => {}
                }
                continue;
            }
            let hidden = now - *self.windows[i].hidden_at.get_or_insert(now);
            let is_child = self.is_child(self.windows[i].pid);
            let w = &mut self.windows[i];
            if w.can_sleep() && is_child && (hidden >= self.sleep_after || hidden >= SHORT_SLEEP_MS && is_short()) {
                w.sleep = Sleep::Asked;
                w.asked_to_sleep = true;
                w.hidden_at = Some(now);
                w.send(encode(event::SLEEP, &[], &[]));
            }
        }
    }

    /// The program of a window ends. `state` is what it needs later.
    fn fall_asleep(&mut self, i: usize, state: Cap, len: u32) {
        self.asleep += 1;
        // Its picture takes memory, too.
        self.damage_window(i);
        let w = &mut self.windows[i];
        w.pid = u64::MAX - self.asleep;
        w.sleep = Sleep::Asleep(state, len);
        w.asked_to_sleep = false;
        if let Some(events) = w.events.take() {
            let _ = events.close();
        }
        w.backlog.clear();
        w.close_by = None;
        let pixels = core::mem::replace(&mut w.pixels, core::ptr::null_mut());
        if !pixels.is_null() {
            let _ = unsafe { unmap(pixels) };
        }
    }

    fn wake(&mut self, i: usize, state: Cap, len: u32) {
        let (name, launcher) = (self.windows[i].app.clone(), self.launcher);
        let started = self.launch_with(&name, &[], &[], Some((state, len)));
        self.set_launcher(launcher);
        match started {
            Some(pid) => {
                self.windows[i].pid = pid;
                self.windows[i].sleep = Sleep::Waking;
                let _ = state.close();
            }
            // It stays asleep until the user tries again.
            None => self.minimize(i),
        }
    }

    /// The program of a window is there again.
    fn is_awake(&mut self, i: usize, events: Cap) {
        let w = &mut self.windows[i];
        w.events = Some(events);
        w.sleep = Sleep::Awake;
        w.asked = (0, 0);
        w.resizing = false;
        self.ask_size(i);
    }

    /// Whether the window in front covers everything.
    fn is_full(&self) -> bool {
        self.windows.last().is_some_and(|w| w.full)
    }

    /// Something else may have opened a window.
    fn keep_full_in_front(&mut self) {
        let last = self.windows.len().saturating_sub(1);
        // Others give way.
        while let Some(i) = self.windows.iter().position(|w| w.full && !w.is_setup).filter(|i| *i != last || self.launcher.is_some() || self.panel.open.is_some() || self.control.open || self.menu.open) {
            self.set_full(i, false);
        }
        if let Some(i) = self.windows.iter().position(|w| w.full).filter(|i| *i != last) {
            let w = self.windows.remove(i);
        if self.settings_prefs.is_some_and(|(pid, _)| pid == w.pid) {
            if let Some((_, cap)) = self.settings_prefs.take() {
                let _ = cap.close();
            }
        }
            self.windows.push(w);
            self.screen.add_damage(self.screen.area);
        }
    }

    /// In the bar: goes on with the installation after trying VayraOS.
    fn install_chip(&self) -> Option<Rect> {
        if !self.live || self.is_full() {
            return None;
        }
        let fallback = self.keyboard_chip().map_or_else(|| self.bar_left_icon_edge(), |k| k.x);
        let right = self.link_chip().map_or(fallback, |c| c.0.x) - 8;
        let w = Font::Ui.width(INSTALL) + 24;
        Some(Rect::new(right - w, 4, w, BAR - 8))
    }

    fn tell_device_name(&mut self) {
        let name = settings::load_name(Name::Device);
        if let Some(link) = self.link.as_mut().filter(|l| !name.is_empty() && l.name != name) {
            link.name = name;
            link.subscribe();
        }
    }

    // --- Messages from apps ---

    fn request(&mut self, m: &[u8], cap: Option<Cap>, sender: u64) {
        let unused = self.handle_request(m, cap, sender);
        if let Some(cap) = unused {
            let _ = cap.close();
        }
    }

    /// Returns the capability if it is not needed any more.
    fn handle_request(&mut self, m: &[u8], cap: Option<Cap>, sender: u64) -> Option<Cap> {
        let ([a, b], text) = decode::<2>(m);
        let window = self.find(sender);
        match (m.first().copied()?, window, cap) {
            (request::OPEN, None, Some(events)) if self.windows.len() < MAX_WINDOWS => {
                self.open(sender, events, (a, b), text);
                return None;
            }
            (request::OPEN, Some(i), Some(events)) if self.windows[i].sleep == Sleep::Waking => {
                self.is_awake(i, events);
                return None;
            }
            // Even if it is seen again by now: its program ends, and is then started anew.
            (request::SLEEPING, Some(i), Some(state)) if self.windows[i].asked_to_sleep && self.is_app(sender, "Browser") => {
                self.fall_asleep(i, state, a.max(0) as u32);
                return None;
            }
            (request::CONTENT, Some(i), Some(memory)) => self.new_content(i, memory, (a, b)),
            (request::REDRAWN, Some(i), _) => {
                let w = &self.windows[i];
                if w.shown() {
                    let area = w.content_area(self.phone);
                    let rows = Rect::new(area.x, area.y.saturating_add(a), area.w, b.min(area.h));
                    self.screen.add_damage(rows.intersect(area));
                }
            }
            (request::TITLE, Some(i), _) => {
                self.windows[i].title = title(m.get(1..)?);
                self.damage_window(i);
                self.damage_bar();
            }
            (request::LAUNCH, ..) => {
                let text = core::str::from_utf8(m.get(1..)?).ok()?;
                let mut parts = text.split('\0');
                let name = parts.next()?;
                let args: Vec<_> = parts.map(String::from).collect();
                if name == PRINT.name {
                    if self.focused != Some(sender) || args.len() != 1 || !args[0].starts_with('/') {
                        return cap;
                    }
                    match self.passed_on(&args, sender) {
                        Some(mut opened) if opened.len() == 1 => {
                            opened[0].write = false;
                            self.start(&PRINT, &args, &opened, None);
                        }
                        _ => self.show_notice("An app tried to open a file it may not use".into()),
                    }
                    return cap;
                }
                match app(name).and_then(|_| self.passed_on(&args, sender)) {
                    None if app(name).is_none() => {}
                    Some(opened) => self.launch(name, &args, &opened),
                    None => self.show_notice("An app tried to open a file it may not use".into()),
                }
            }
            (request::CURSORS, Some(i), _) => {
                let number = |n: &[u8]| n.try_into().map_or(0, i32::from_le_bytes);
                let parts = m[1..].chunks_exact(20).take(MAX_CURSORS).filter_map(|part| {
                    let [x, y, w, h, kind] = [0, 4, 8, 12, 16].map(|at| number(&part[at..at + 4]));
                    let (cursor, _) = *Cursor::ALL.get(usize::try_from(kind).ok()?)?;
                    let sizes = 0..=16_000;
                    let fits = [x, y, w, h].iter().all(|n| sizes.contains(n));
                    fits.then_some((Rect::new(x, y, w, h), cursor))
                });
                self.windows[i].cursors = parts.collect();
            }
            (request::FOLLOW, Some(i), _) => self.windows[i].follows = a != 0,
            // Only what the user is looking at may cover the rest.
            (request::FULL, Some(i), _) if a == 0 || self.focused == Some(sender) => self.set_full(i, a != 0),
            (request::WALLPAPER, ..) if self.is_app(sender, "Settings") => self.set_wallpaper(),
            (request::THEME, ..) => self.set_theme(a.max(0) as usize),
            (request::ZONE, ..) if time::ZONES.contains(&a) => {
                self.zone = a;
                self.damage_bar();
            }
            (request::VOLUME, ..) if self.is_app(sender, "Settings") => {
                (self.volume, self.muted) = (a.clamp(0, 100), false);
                sound::set_volume(self.volume);
                self.damage_bar();
                if self.control.open {
                    self.damage_control();
                }
            }
            (request::BRIGHTNESS, ..) if self.is_app(sender, "Settings") => {
                self.brightness = a.clamp(30, 100);
                self.screen.set_color_adjust(self.brightness, self.night_light);
                if self.control.open {
                    self.damage_control();
                }
            }
            (request::NIGHT_LIGHT, ..) if self.is_app(sender, "Settings") => {
                self.night_light = a != 0;
                self.screen.set_color_adjust(self.brightness, self.night_light);
                if self.control.open {
                    self.damage_control();
                }
            }
            (request::FOCUS, ..) if self.is_app(sender, "Settings") => {
                self.focus = a != 0;
                self.damage_bar();
                if self.control.open {
                    self.damage_control();
                }
            }
            (request::NET_STATUS, .., Some(reply)) if self.is_app(sender, "Settings") => {
                if env::network().is_none() {
                    let _ = reply.try_send(b"unavailable");
                    let _ = reply.close();
                } else {
                    if let Some((old, _)) = self.settings_net.replace((reply, time_ms())) {
                        let _ = old.close();
                    }
                    self.ask_net_status(true);
                    if self.control.net == control::NetState::Unavailable {
                        if let Some((reply, _)) = self.settings_net.take() {
                            let _ = reply.try_send(b"unavailable");
                            let _ = reply.close();
                        }
                    }
                }
                return None;
            }
            (request::WATCH_PREFS, .., Some(reply)) if self.is_app(sender, "Settings") => {
                if let Some((_, old)) = self.settings_prefs.replace((sender, reply)) {
                    let _ = old.close();
                }
                self.sent_prefs = self.prefs_snapshot();
                let _ = self.send_prefs(reply);
                return None;
            }
            (request::KEYBOARD, ..) if self.is_system_app(sender) => {
                self.keyboard.load();
                self.damage_bar();
                self.screen.add_damage(self.keys_area());
            }
            (request::TYPING, Some(i), _) => {
                self.windows[i].typing = a != 0;
                self.keys.hidden &= a == 0;
            }
            (request::ACCESS, ..) if self.is_app(sender, "Settings") => {
                if let Some(info) = usize::try_from(a).ok().and_then(|i| APPS.get(i)) {
                    self.change_access(info);
                }
            }
            (request::DEVICE, ..) if self.is_system_app(sender) => self.tell_device_name(),
            (request::RESTART, ..) if self.is_system_app(sender) => self.close_all(true),
            (request::LOCK, ..) if self.is_app(sender, "Settings") => self.lock(),
            // The clipboard belongs to the program the user is working with.
            (request::COPY, Some(_), Some(memory)) if self.focused == Some(sender) => {
                // Files puts paths there, which mean nothing on another device.
                let is_text = window.is_some_and(|i| self.windows[i].app != "files");
                self.set_clipboard(memory, a, !is_text);
                if let Some(link) = &mut self.link {
                    link.unshared = is_text;
                }
                return None;
            }
            (request::PASTE, Some(_), Some(answer)) if self.focused == Some(sender) => {
                let _ = match self.clipboard {
                    Some((memory, len)) => answer.try_send_with(&encode(0, &[len], &[]), memory),
                    None => answer.try_send(&[0]),
                };
                return Some(answer);
            }
            (request::NOTIFY, ..) if self.focused != Some(sender) => {
                // Also from what an app started, such as a command in Terminal.
                let from = self.children.iter().find(|c| c.pid == sender || descends(sender, c.pid));
                let text = title(&m[1..]);
                if let Some((name, pid)) = from.map(|c| (c.title.into(), c.pid)).filter(|_| !text.trim().is_empty()) {
                    self.notify(name, pid, text);
                }
            }
            // Only if the user is looking, and one after the other.
            (request::CHOOSE, Some(_), _) if self.focused == Some(sender) && self.is_child(sender) => {
                match self.choosing.and_then(|(files, _)| self.find(files)) {
                    Some(i) => self.raise(i),
                    None => {
                        let files = self.launch_with("files", &[CHOOSE.into()], &[], None);
                        self.choosing = files.map(|files| (files, sender));
                    }
                }
            }
            (request::CHOSEN, ..) if self.choosing.is_some_and(|c| c.0 == sender) => {
                let path = core::str::from_utf8(m.get(1..)?).ok()?;
                self.give_file(sender, path);
            }
            (request::STATE, Some(i), Some(memory)) => self.send_state(i, memory, a),
            (request::CLOSING, Some(i), _) => {
                self.windows[i].close_by = None;
                // It has something that is not saved, and asks.
                if a == 1 && self.leaving.take().is_some() {
                    self.raise(i);
                }
            }
            // The kernel refuses programs that were not started from this desktop.
            (request::END, ..) if self.is_app(sender, "Activity") => {
                let _ = kill(a as u32 as u64);
            }
            (_, _, cap) => return cap,
        }
        cap
    }

    /// Lets the app that asked for a file read the one that the user has chosen in Files.
    fn give_file(&mut self, files_app: u64, path: &str) {
        let Some((_, to)) = self.choosing.take() else { return };
        let may_read = self.children.iter().any(|c| c.pid == files_app && allowed(&c.grants, path).is_some());
        let Some(i) = self.find(to).filter(|_| may_read) else { return };
        let given = files::grant(&[Grant { path: path.into(), write: false }]).is_ok_and(|file| {
            let message = encode(event::CHOSEN, &[], path.as_bytes());
            let sent = self.windows[i].events.is_some_and(|e| e.try_send_with(&message, file).is_ok());
            let _ = file.close();
            sent
        });
        self.raise(i);
        if !given {
            self.show_notice("The file could not be handed over, try again".into());
        }
    }

    fn open(&mut self, pid: u64, events: Cap, size: (i32, i32), text: &[u8]) {
        let work = self.work_area();
        let mut parts = text.splitn(2, |b| *b == 0);
        let name = title(parts.next().unwrap_or(&[]));
        let full = self.is_app(pid, SETUP.title);
        let frame = if full {
            self.full_area()
        } else if self.phone {
            work
        } else {
            let w = size.0.min(work.w - 40).max(MIN_SIZE.0);
            let h = size.1.min(work.h - 20 - TITLE).max(MIN_SIZE.1) + TITLE;
            let step = self.opened % 6 * 30;
            let left = ((work.w - w) / 2 - 75 + step).clamp(0, work.w - w);
            Rect::new(left, work.y + (10 + step).min(work.h - h), w, h)
        };
        self.opened += 1;
        self.windows.push(Window {
            pid,
            app: name,
            title: title(parts.next().unwrap_or(&[])),
            events: Some(events),
            backlog: VecDeque::new(),
            frame,
            normal: frame,
            maximized: false,
            minimized: false,
            pixels: core::ptr::null_mut(),
            drawn: (0, 0),
            asked: (0, 0),
            resizing: false,
            close_by: None,
            gone: false,
            sleep: Sleep::Awake,
            asked_to_sleep: false,
            cursors: Vec::new(),
            hidden_at: None,
            typing: false,
            follows: false,
            full,
            before: frame,
            is_setup: full,
        });
        if full {
            self.screen.add_damage(self.screen.area);
        }
        self.ask_size(self.windows.len() - 1);
        self.set_launcher(None);
        self.damage_bar();
        self.damage_dock();
    }

    fn new_content(&mut self, i: usize, memory: Cap, (cw, ch): (i32, i32)) {
        let sizes = 1..=8192;
        let Ok((pixels, bytes)) = memory.map_raw(false) else { return };
        if !sizes.contains(&cw) || !sizes.contains(&ch) || bytes < (cw * ch * 4) as usize {
            let _ = unsafe { unmap(pixels) };
            return;
        }
        let w = &mut self.windows[i];
        let old = core::mem::replace(&mut w.pixels, pixels);
        if !old.is_null() {
            let _ = unsafe { unmap(old) };
        }
        w.drawn = (cw, ch);
        w.resizing = false;
        self.ask_size(i);
        self.damage_window(i);
    }

    fn client_message(&mut self, m: &[u8], from: Received) {
        match from.label {
            LINK => self.link_event(m, from.cap),
            UPDATER => {
                self.update_event(m);
                if let Some(cap) = from.cap {
                    let _ = cap.close();
                }
            }
            NET_STATUS => {
                self.handle_net_status(m);
                if let Some((reply, _)) = self.settings_net.take() {
                    let _ = reply.try_send(m);
                    let _ = reply.close();
                }
                if let Some(cap) = from.cap {
                    let _ = cap.close();
                }
            }
            _ => self.request(m, from.cap, from.sender),
        }
    }

    // --- Mouse and keyboard ---

    fn system_message(&mut self, m: &[u8], sender: u64) {
        if let Some((pid, status)) = ended_child(sender, m) {
            let title = self.children.iter().find(|c| c.pid == pid).map_or("An app", |c| c.title);
            if fault_class(status).is_some() {
                self.show_notice(format!("{title} stopped working"));
            }
            self.children.retain(|c| c.pid != pid);
            self.choosing.take_if(|c| c.0 == pid || c.1 == pid);
            if let Some(i) = self.find(pid) {
                self.remove(i);
            }
            return;
        }
        if sender != 0 || m.first() != Some(&notice::INPUT) {
            return;
        }
        let area = self.screen.area;
        let mut to = self.mouse;
        for e in m[8..].chunks_exact(8) {
            let kind = u16::from_le_bytes([e[0], e[1]]);
            let code = u16::from_le_bytes([e[2], e[3]]);
            let value = i32::from_le_bytes([e[4], e[5], e[6], e[7]]);
            const KEY: u16 = 1;
            const RELATIVE: u16 = 2;
            const ABSOLUTE: u16 = 3;
            const WHEEL: u16 = 8;
            const LEFT_BUTTON: u16 = 0x110;
            const TOUCH: u16 = 0x14A;
            let scaled = |size: i32| (value.clamp(0, 0x7FFF) as i64 * size as i64 / 0x8000) as i32;
            match (kind, code) {
                (ABSOLUTE, 0) => to.0 = scaled(area.w),
                (ABSOLUTE, 1) => to.1 = scaled(area.h),
                (RELATIVE, 0) => to.0 = to.0.saturating_add(value).clamp(0, area.w - 1),
                (RELATIVE, 1) => to.1 = to.1.saturating_add(value).clamp(0, area.h - 1),
                (RELATIVE, WHEEL) => {
                    self.move_mouse(to);
                    self.wheel(-value.clamp(-100, 100));
                }
                (KEY, LEFT_BUTTON | TOUCH) => {
                    // Moves before the click belong to it.
                    self.move_mouse(to);
                    match value {
                        0 => {
                            self.keys_release();
                            self.release()
                        }
                        _ => {
                            self.keys.by_touch = true;
                            self.press()
                        }
                    }
                }
                (KEY, code) => {
                    self.keys.by_touch = false;
                    self.key(code as i32, value != 0)
                }
                _ => {}
            }
        }
        self.move_mouse(to);
    }

    fn move_mouse(&mut self, to: (i32, i32)) {
        if to == self.mouse {
            return;
        }
        self.screen.add_damage(self.cursor_area());
        self.mouse = to;
        self.screen.add_damage(self.cursor_area());
        let (x, y) = to;
        self.update_hovers(x, y);
        let work = self.work_area();
        match self.grab {
            None => self.tell_motion(),
            Some(Grab::Content(pid)) => self.send_mouse(pid, event::MOUSE_DRAG, 0),
            Some(Grab::Move(pid, dx, dy)) => {
                let Some(i) = self.find(pid) else { return };
                if self.windows[i].maximized {
                    self.toggle_maximized(i);
                }
                let f = self.windows[i].frame;
                // Enough of the title bar stays reachable.
                let left = (x - dx.min(f.w - 20)).clamp(90 - f.w, work.w - 90);
                let top = (y - dy).clamp(work.y, work.bottom() - TITLE);
                self.set_frame(i, Rect::new(left, top, f.w, f.h));
            }
            Some(Grab::Resize(pid, edges, dx, dy)) => {
                let Some(i) = self.find(pid) else { return };
                let mut f = self.windows[i].frame;
                if edges.left {
                    let right = f.right();
                    f.x = (x - dx).min(right - MIN_SIZE.0);
                    f.w = right - f.x;
                }
                if edges.right {
                    f.w = (x - dx - f.x).max(MIN_SIZE.0);
                }
                if edges.bottom {
                    f.h = (y - dy - f.y).clamp(MIN_SIZE.1, (work.bottom() - f.y).max(MIN_SIZE.1));
                }
                self.set_frame(i, f);
            }
        }
    }

    fn update_hovers(&mut self, x: i32, y: i32) {
        if self.lock.is_some() || self.is_full() {
            return;
        }
        let bar_hover = self.bar_item_at(x, y);
        if bar_hover != self.bar_hover {
            self.bar_hover = bar_hover;
            self.damage_bar();
        }
        let dock_hover = if !self.phone
            && self.launcher.is_none()
            && self.panel.open.is_none()
            && !self.control.open
            && !self.menu.open
            && self.dock_area().contains(x, y)
        {
            let shown = DOCK_APPS.min(APPS.len());
            (0..=shown).find(|i| self.dock_icon(*i).contains(x, y))
        } else {
            None
        };
        if dock_hover != self.dock_hover {
            self.dock_hover = dock_hover;
            self.damage_dock();
        }
        let traffic_hover = if !self.phone
            && self.launcher.is_none()
            && self.panel.open.is_none()
            && !self.control.open
            && !self.menu.open
        {
            self.window_at(x, y, 0).and_then(|i| {
                let w = &self.windows[i];
                if w.full {
                    return None;
                }
                let group = Rect::new(w.frame.x + 9, w.frame.y + 4, 66, TITLE - 8);
                group.contains(x, y).then_some(w.pid)
            })
        } else {
            None
        };
        if traffic_hover != self.traffic_hover {
            for pid in [self.traffic_hover, traffic_hover].into_iter().flatten() {
                if let Some(i) = self.find(pid) {
                    let f = self.windows[i].frame;
                    self.screen.add_damage(Rect::new(f.x + 8, f.y + 4, 70, TITLE - 8));
                }
            }
            self.traffic_hover = traffic_hover;
        }
        self.control_hover(x, y);
        self.panel_hover(x, y);
        self.menu_hover(x, y);
        self.launcher_hover(x, y);
    }

    /// The window whose content is under the mouse.
    fn content_here(&self) -> Option<usize> {
        let (x, y) = self.mouse;
        if self.lock.is_some()
            || self.launcher.is_some()
            || self.panel_covers(x, y)
            || self.control_covers(x, y)
            || self.menu_covers(x, y)
            || !self.is_full() && !self.work_area().contains(x, y)
        {
            return None;
        }
        self.window_at(x, y, 0).filter(|i| self.windows[*i].content_area(self.phone).contains(x, y))
    }

    /// Tells the app under the mouse where it is, and the one that it left.
    fn tell_motion(&mut self) {
        let now = self.content_here().filter(|i| self.windows[*i].follows).map(|i| self.windows[i].pid);
        if let Some(i) = self.under_mouse.filter(|old| now != Some(*old)).and_then(|old| self.find(old)) {
            self.windows[i].send(encode(event::MOUSE, &[event::MOUSE_MOVE, -1, -1, 0, 0], &[]));
        }
        self.under_mouse = now;
        if let Some(pid) = now {
            self.send_mouse(pid, event::MOUSE_MOVE, 0);
        }
    }

    fn cursor_area(&self) -> Rect {
        let ((x, y), tip) = (self.mouse, self.cursor.tip());
        Rect::new(x - tip.0, y - tip.1, kit::CURSOR as i32, kit::CURSOR as i32)
    }

    /// What the mouse should look like at this place.
    fn cursor_here(&self) -> Cursor {
        let (x, y) = self.mouse;
        let of_edges = |e: Edges| match (e.left, e.right, e.bottom) {
            (true, _, true) => Cursor::NeswResize,
            (_, true, true) => Cursor::NwseResize,
            (_, _, true) => Cursor::NsResize,
            _ => Cursor::EwResize,
        };
        match self.grab {
            Some(Grab::Move(..)) => return Cursor::Move,
            Some(Grab::Resize(_, edges, ..)) => return of_edges(edges),
            // It stays what it was where the button was pressed.
            Some(Grab::Content(_)) => return self.cursor,
            None => {}
        }
        let is_covered = self.lock.is_some()
            || self.launcher.is_some()
            || self.panel_covers(x, y)
            || self.control_covers(x, y)
            || self.menu_covers(x, y);
        if is_covered || !self.is_full() && !self.work_area().contains(x, y) {
            return Cursor::Default;
        }
        let Some(i) = self.window_at(x, y, EDGE) else { return Cursor::Default };
        let w = &self.windows[i];
        if w.close_by.is_some() || !w.backlog.is_empty() {
            return Cursor::Wait;
        }
        let content = w.content_area(self.phone);
        if !self.phone && !w.full && !content.inset(EDGE / 2).contains(x, y) {
            return match w.edges_at(x, y) {
                Some(edges) => of_edges(edges),
                None => Cursor::Default,
            };
        }
        let (x, y) = (x - content.x, y - content.y);
        w.cursors.iter().rev().find(|c| c.0.contains(x, y)).map_or(Cursor::Default, |c| c.1)
    }

    fn update_cursor(&mut self) {
        let cursor = self.cursor_here();
        if cursor != self.cursor {
            self.screen.add_damage(self.cursor_area());
            self.cursor = cursor;
            self.screen.add_damage(self.cursor_area());
        }
    }

    fn set_wallpaper(&mut self) {
        let number = settings::load_wallpaper().unwrap_or(settings::wallpaper_of(self.theme_number));
        self.screen.set_wallpaper(settings::WALLPAPERS[number].0);
    }

    fn send_mouse(&mut self, pid: u64, kind: i32, extra: i32) {
        let Some(i) = self.find(pid) else { return };
        let area = self.windows[i].content_area(self.phone);
        let (x, y) = (self.mouse.0 - area.x, self.mouse.1 - area.y);
        self.windows[i].send(encode(event::MOUSE, &[kind, x, y, extra, self.keyboard.modifiers()], &[]));
    }

    fn window_at(&self, x: i32, y: i32, margin: i32) -> Option<usize> {
        self.windows.iter().rposition(|w| {
            let margin = if w.maximized || w.full || self.phone { 0 } else { margin };
            w.shown() && w.frame.inset(-margin).contains(x, y)
        })
    }

    fn wheel(&mut self, steps: i32) {
        if self.lock.is_some() {
            return;
        }
        if self.panel.open.is_some() {
            return self.panel_wheel(steps);
        }
        if self.control.open || self.menu.open {
            return;
        }
        let (x, y) = self.mouse;
        if self.launcher.is_none() && (self.is_full() || self.work_area().contains(x, y)) {
            if let Some(i) = self.window_at(x, y, 0) {
                let pid = self.windows[i].pid;
                let m = encode(event::MOUSE, &[event::MOUSE_WHEEL, 0, steps, 0], &[]);
                if let Some(i) = self.find(pid) {
                    self.windows[i].send(m);
                }
            }
        }
    }

    fn release(&mut self) {
        self.control_release();
        if let Some(Grab::Content(pid)) = self.grab.take() {
            self.send_mouse(pid, event::MOUSE_UP, 0);
        }
    }

    /// Counts clicks that follow each other quickly at the same place.
    fn count_click(&mut self) -> i32 {
        let (x, y) = self.mouse;
        let (at, lx, ly, count) = self.last_click;
        let now = time_ms();
        let near = (x - lx).abs() <= 4 && (y - ly).abs() <= 4;
        let count = if near && now - at <= DOUBLE_CLICK_MS { count + 1 } else { 1 };
        self.last_click = (now, x, y, count);
        count
    }

    fn press(&mut self) {
        let (x, y) = self.mouse;
        if self.keys_press(x, y) {
            return;
        }
        self.keys.hidden = false; // Until it is hidden again.
        if self.lock.is_some() {
            return;
        }
        let clicks = self.count_click();
        if self.is_full() {
            let pid = self.windows[self.windows.len() - 1].pid;
            self.grab = Some(Grab::Content(pid));
            return self.send_mouse(pid, event::MOUSE_DOWN, clicks);
        }
        if self.toast_press(x, y) {
            return;
        }
        let had_overlay = self.panel.open.is_some() || self.control.open || self.menu.open;
        if self.menu_press(x, y) {
            return;
        }
        if self.control_press(x, y) {
            return;
        }
        if self.panel_press(x, y) {
            return;
        }
        if self.search_button().is_some_and(|r| r.contains(x, y)) {
            return self.toggle_launcher();
        }
        if had_overlay {
            return;
        }
        if self.phone && y >= self.screen.area.h - NAVIGATION {
            match (0..3).find(|i| self.navigation_button(*i).contains(x, y)) {
                Some(0) => self.set_launcher(Some(0)),
                Some(1) if self.launcher.is_some() && !self.windows.is_empty() => {
                    self.set_launcher(None)
                }
                Some(1) => self.switch(),
                Some(2) if self.top().is_some() => self.close(self.windows.len() - 1),
                _ => {}
            }
            return;
        }
        if !self.phone && self.dock_area().contains(x, y) {
            if self.dock_icon(0).contains(x, y) {
                self.toggle_launcher();
            }
            let shown = DOCK_APPS.min(APPS.len());
            let app = (0..shown).find(|i| self.dock_icon(i + 1).contains(x, y));
            if let Some(i) = app {
                self.press_dock(APPS[i].name);
            }
            return;
        }
        if self.keyboard_chip().is_some_and(|r| r.contains(x, y)) {
            return self.change_keyboard();
        }
        if self.install_chip().is_some_and(|r| r.contains(x, y)) {
            self.start(&SETUP, &[], &[], None);
            return;
        }
        if self.link_chip().is_some_and(|(r, _)| r.contains(x, y)) {
            return self.continue_elsewhere();
        }
        if self.launcher_press(x, y) {
            return;
        }
        if !self.work_area().contains(x, y) {
            return;
        }
        let Some(i) = self.window_at(x, y, EDGE) else { return };
        if i + 1 != self.windows.len() {
            self.raise(i);
        }
        let i = self.windows.len() - 1;
        let w = &self.windows[i];
        let (pid, f) = (w.pid, w.frame);
        if self.phone || w.content_area(false).inset(EDGE / 2).contains(x, y) {
            self.grab = Some(Grab::Content(pid));
            self.send_mouse(pid, event::MOUSE_DOWN, clicks);
            return;
        }
        if let Some(edges) = w.edges_at(x, y) {
            let from_x = if edges.left { f.x } else { f.right() };
            self.grab = Some(Grab::Resize(pid, edges, x - from_x, y - f.bottom()));
            return;
        }
        if y >= f.y + TITLE {
            // The edge of a maximized window's content.
            self.grab = Some(Grab::Content(pid));
            self.send_mouse(pid, event::MOUSE_DOWN, clicks);
            return;
        }
        match (x - f.x - 9) / 22 {
            0 => self.close(i),
            1 => self.minimize(i),
            2 => self.toggle_maximized(i),
            _ if clicks == 2 => self.toggle_maximized(i),
            _ => self.grab = Some(Grab::Move(pid, x - f.x, y - f.y)),
        }
    }

    /// Starts the app, shows its next window, or hides the only one if it is in front.
    fn press_dock(&mut self, name: &str) {
        let last = self.windows.len().wrapping_sub(1);
        let mut of_app = (0..self.windows.len()).filter(|i| self.windows[*i].app == name);
        match (of_app.next(), of_app.next()) {
            (None, _) => self.launch(name, &[], &[]),
            (Some(i), None) if i == last && self.windows[i].shown() && self.launcher.is_none() => {
                self.minimize(i)
            }
            (Some(i), _) => self.raise(i),
        }
    }

    fn key(&mut self, code: i32, down: bool) {
        if code == keys::SUPER {
            self.super_held = down;
        }
        if self.keyboard.held.track(code, down) || !down {
            return;
        }
        self.key_down(code);
    }

    fn key_down(&mut self, code: i32) {
        if let keys::MUTE | keys::QUIETER | keys::LOUDER = code {
            return self.volume_key(code);
        }
        if self.lock.is_some() {
            return self.lock_key(code);
        }
        let modifiers = self.keyboard.modifiers();
        let is_setup = self.windows.last().is_some_and(|w| w.is_setup);
        if !is_setup && self.is_full() && (code == keys::SUPER || code == keys::TAB && modifiers & ALT != 0) {
            self.set_full(self.windows.len() - 1, false);
        }
        match code {
            keys::SPACE if self.super_held => {
                self.set_launcher(None);
                self.set_control(false);
                self.set_menu(false);
                return self.change_keyboard();
            }
            keys::K if self.super_held => {
                self.set_launcher(None);
                self.set_control(false);
                self.set_menu(false);
                self.keys.always = !self.keys.shown;
                self.keys.hidden = self.keys.shown;
                return;
            }
            _ if is_setup => {}
            keys::SUPER => return self.toggle_launcher(),
            keys::S if self.super_held => return self.toggle_control(),
            keys::L if self.super_held => {
                self.set_launcher(None);
                self.set_control(false);
                self.set_menu(false);
                return self.lock();
            }
            keys::C if self.super_held => {
                self.set_launcher(None);
                self.set_control(false);
                self.set_menu(false);
                return self.continue_elsewhere();
            }
            keys::V if self.super_held => return self.toggle_panel(Tab::Clips),
            keys::N if self.super_held => return self.toggle_panel(Tab::Notices),
            keys::TAB if modifiers & ALT != 0 => return self.switch(),
            keys::F4 if modifiers & ALT != 0 => {
                if self.top().is_some() {
                    self.close(self.windows.len() - 1);
                }
                return;
            }
            _ => {}
        }
        if self.menu.open {
            return self.menu_key(code);
        }
        if self.control.open {
            return self.control_key(code);
        }
        if self.panel.open.is_some() {
            return self.panel_key(code);
        }
        let (text, modifiers) = self.keyboard.types(code);
        if let Some(selected) = self.launcher {
            return self.launcher_key(code, &text, selected);
        }
        while self.top().is_some() {
            let last = self.windows.len() - 1;
            if text.is_empty() {
                self.windows[last].send(encode(event::KEY, &[code, 0, modifiers], &[]));
            }
            for char in text.chars() {
                self.windows[last].send(encode(event::KEY, &[code, char as i32, modifiers], &[]));
            }
            if !self.windows[last].gone {
                break;
            }
            // Its app has just ended: the key is for the window below.
            self.remove(last);
        }
    }
}

fn start_updater(clients: Cap) -> Option<Updater> {
    let server = env::updates()?;
    let events = clients.label(UPDATER).ok()?;
    let settings = updates::grant_settings(server);
    updates::subscribe(server, events);
    let _ = events.close();
    Some(Updater { server, settings, prefs_sent: false })
}

/// Asks for events about the other device. Nothing here waits for the network.
fn start_link(clients: Cap, phone: bool) -> Option<Link> {
    let server = env::link()?;
    let events = clients.label(LINK).ok()?;
    let link = Link {
        server,
        events,
        name: String::new(),
        sender: link::grant(role::SENDER),
        owner: link::grant(role::OWNER),
        partner: None,
        paired: false,
        unshared: false,
        asked: None,
    };
    let link = Link { events, name: if phone { "Phone" } else { "Laptop" }.into(), ..link };
    link.subscribe();
    Some(link)
}

/// The other device.
impl Desktop {
    fn update_event(&mut self, m: &[u8]) {
        if let Some((&updates::event::NOTICE, data)) = m.split_first() {
            let text = title(data);
            if !text.trim().is_empty() {
                self.show_notice(text);
            }
        }
    }

    fn tell_updates(&mut self) {
        let Some(updater) = self.updater.as_mut() else { return };
        if !updater.prefs_sent {
            if let Ok((auto_check, auto_download)) = settings::load_update_prefs() {
                let msg = [updates::request::PREFS, auto_check as u8, auto_download as u8];
                updater.prefs_sent = updater.server.try_send(&msg).is_ok();
            }
        }
        if !self.update_announced {
            if let Ok(seen) = settings::load_update_seen() {
                let now = system::number();
                if seen.is_some_and(|prev| now > prev) {
                    self.show_notice(format!("VayraOS was updated to {}", system::RUNNING_VERSION));
                }
                if seen != Some(now) {
                    let _ = settings::save_update_seen(now);
                }
                self.update_announced = true;
            }
        }
    }

    fn link_event(&mut self, m: &[u8], cap: Option<Cap>) {
        let (Some((&op, data)), Some(link)) = (m.split_first(), &mut self.link) else { return };
        match (op, cap) {
            (link::event::CONNECTED, _) => {
                let name: String = title(data.get(1..).unwrap_or(&[])).chars().take(MAX_PARTNER).collect();
                link.paired = !name.is_empty();
                link.partner = (data.first() == Some(&1)).then_some(name);
                self.damage_bar();
                if self.control.open {
                    self.damage_control();
                }
                self.ask_net_status(false);
            }
            (link::event::NOTICE, _) => self.show_notice(title(data)),
            (link::event::SHARED, Some(memory)) => {
                let Some(([kind, len @ ..], label)) = data.split_first_chunk::<5>() else { return };
                let len = u32::from_le_bytes(*len);
                match Kind::from_code(*kind) {
                    Some(Kind::Clipboard) => return self.set_clipboard(memory, len as i32, false),
                    Some(Kind::App) => {
                        let name = core::str::from_utf8(label).unwrap_or("");
                        if app(name).is_some_and(|a| a.continues) {
                            let _ = self.launch_with(name, &[], &[], Some((memory, len)));
                        }
                    }
                    _ => {}
                }
                let _ = memory.close();
            }
            _ => {}
        }
    }

    fn set_clipboard(&mut self, memory: Cap, len: i32, is_files: bool) {
        if let Some(text) = read_shared(memory, len.max(0) as usize) {
            self.panel.remember_clip(text, is_files);
        }
        if self.panel.open.is_some() {
            self.damage_panel();
        }
        if let Some((old, _)) = self.clipboard.replace((memory, len)) {
            let _ = old.close();
        }
    }

    fn share_clipboard(&mut self) {
        let (Some(link), Some((memory, len))) = (&mut self.link, self.clipboard) else { return };
        if link.unshared {
            // Without a connection it stays here.
            let sent = link.partner.is_some().then(|| link.share(Kind::Clipboard, "", memory, len));
            link.unshared = sent == Some(Err(SysError::WouldBlock));
        }
    }

    /// The part of the bar about the other device: its place and text.
    fn link_chip(&self) -> Option<(Rect, String)> {
        let name = self.link.as_ref()?.partner.as_ref()?;
        let text = match (self.top_continues(), self.phone) {
            (false, _) => name.clone(),
            (true, true) => "Continue".into(),
            (true, false) => format!("Continue on {name}"),
        };
        let right = self.keyboard_chip().map_or_else(|| self.bar_left_icon_edge(), |k| k.x) - 8;
        let w = Font::Ui.width(&text) + 34;
        Some((Rect::new(right - w, 4, w, BAR - 8), text))
    }

    fn top_continues(&self) -> bool {
        self.top().is_some_and(|w| app(&w.app).is_some_and(|a| a.continues))
    }

    /// Asks the app in front what it is doing, to go on with it on the other device.
    fn continue_elsewhere(&mut self) {
        let Some(link) = self.link.as_ref().filter(|l| l.partner.is_some()) else {
            return self.show_notice("Sutra Link: no other device is connected".into());
        };
        let name = link.partner.clone().unwrap_or_default();
        if !self.top_continues() {
            return self.show_notice(format!("Connected to {name}"));
        }
        let last = self.windows.len() - 1;
        let pid = self.windows[last].pid;
        self.windows[last].send(encode(event::CONTINUE, &[], &[]));
        if let Some(link) = &mut self.link {
            link.asked = Some(pid);
        }
    }

    fn send_state(&mut self, i: usize, memory: Cap, len: i32) {
        let Some(link) = &mut self.link else { return };
        // Only what the user asked for leaves this device.
        if link.asked.take_if(|pid| *pid == self.windows[i].pid).is_none() {
            return;
        }
        if link.share(Kind::App, &self.windows[i].app, memory, len).is_err() {
            self.show_notice("The other device is busy, try again".into());
        }
    }
}

impl Link {
    fn subscribe(&self) {
        let _ = self.server.send_with(&[&[link::request::SUBSCRIBE], self.name.as_bytes()].concat(), self.events);
    }

    fn share(&self, kind: Kind, label: &str, memory: Cap, len: i32) -> Result<(), SysError> {
        let head = [link::request::SHARE, kind as u8];
        let m = [&head[..], &(len.max(0) as u32).to_le_bytes(), label.as_bytes()].concat();
        self.server.try_send_with(&m, memory)
    }
}

impl Desktop {
    fn prefs_snapshot(&self) -> (i32, bool, bool, i32, bool, i32, i32) {
        (
            self.brightness,
            self.night_light,
            self.focus,
            self.volume,
            self.muted,
            self.screen.area.w,
            self.screen.area.h,
        )
    }

    fn send_prefs(&self, reply: Cap) -> Result<(), SysError> {
        let (b, night, focus, vol, muted, sw, sh) = self.prefs_snapshot();
        reply.try_send(&encode(0, &[b, night as i32, focus as i32, vol, muted as i32, sw, sh], &[]))
    }

    fn sync_settings_prefs(&mut self) {
        let now = self.prefs_snapshot();
        if now == self.sent_prefs {
            return;
        }
        let Some((_, reply)) = self.settings_prefs else { return };
        match self.send_prefs(reply) {
            Ok(()) => self.sent_prefs = now,
            Err(SysError::Closed) => {
                self.settings_prefs = None;
                let _ = reply.close();
            }
            Err(_) => {} // Settings is busy: it hears of it with the next event.
        }
    }

    fn lock_key(&mut self, code: i32) {
        let stroke = self.keyboard.stroke(code);
        let types = !stroke.ctrl() && self.keyboard.all().any(|l| !l.shown(stroke).is_empty());
        let Some(lock) = self.lock.as_mut().filter(|l| !l.checking) else { return };
        lock.message = "";
        match code {
            key::ENTER => lock.checking = !lock.typed.is_empty(),
            key::BACKSPACE => drop(lock.typed.pop()),
            key::ESC => lock.typed.clear(),
            _ if types && lock.typed.len() < 256 => lock.typed.push(stroke),
            _ => {}
        }
        let card = self.lock_card();
        self.screen.add_damage(card);
    }

    fn lock_card(&self) -> Rect {
        let s = self.screen.area;
        let w = 320.min(s.w - 32);
        let bottom = if self.keys.shown { self.keys_area().y } else { s.h };
        let h = 200;
        // Sit below the middle when there is room, staying above the screen keyboard.
        let y = (bottom / 2 + 20).min(bottom - h - 16).max((bottom / 2 - 40).max(8));
        Rect::new((s.w - w) / 2, y, w, h)
    }

    fn lock_field(&self) -> Rect {
        let card = self.lock_card();
        let fw = 240.min(card.w - 24);
        Rect::new(card.x + (card.w - fw) / 2, card.y + 116, fw, 38)
    }
}

/// Text from an app, limited to what a title can show.
fn title(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).chars().filter(|c| !c.is_control()).take(120).collect()
}
