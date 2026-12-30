//! The Control Centre panel below the bar: connections, quick switches, display brightness,
//! sound volume and system actions.

use alloc::string::String;

use vayra_user::gfx::{mix, Canvas, Font, Rect, WHITE};
use vayra_user::ui::key;
use vayra_user::{env, net, settings, sound, time_ms, Cap, SysError};

use crate::draw::{self, Motion};
use crate::Desktop;

const PAD: i32 = 12;
const GAP: i32 = 10;
const TOP_H: i32 = 184;
const CARD_H: i32 = 68;
const USER_H: i32 = 32;
const SLIDE_PX: i32 = 10;
const SHADOW_SPREAD: i32 = 16;
const SHADOW_Y: i32 = 5;
/// Refresh interval for Ethernet status while Control Centre is open.
const NET_OPEN_MS: u64 = 3_000;
/// Minimum spacing between automatic status requests on reopen.
const NET_MIN_GAP_MS: u64 = 1_500;
/// Forget an unanswered request after this long so a stalled `netd` never blocks refreshes.
const NET_TIMEOUT_MS: u64 = 5_000;

/// Live Ethernet status learned asynchronously from `netd`.
#[derive(Clone, PartialEq, Eq, Default)]
pub enum NetState {
    #[default]
    Unknown,
    Unavailable,
    Disconnected,
    Connected(String),
}

impl NetState {
    pub fn is_connected(&self) -> bool {
        matches!(self, Self::Connected(_))
    }

    /// Parses the text returned by `netd` for `request::STATUS`.
    pub fn parse(bytes: &[u8]) -> Self {
        let text = String::from_utf8_lossy(bytes);
        for line in text.lines() {
            if let Some(rest) = line.strip_prefix("Address") {
                let raw = rest.trim();
                if !raw.is_empty() {
                    let ip: String = raw
                        .split('/')
                        .next()
                        .unwrap_or(raw)
                        .chars()
                        .filter(|c| !c.is_control())
                        .take(48)
                        .collect();
                    if !ip.is_empty() {
                        return Self::Connected(ip);
                    }
                }
            }
        }
        Self::Disconnected
    }
}

/// Interactive items in keyboard navigation order.
/// Wi-Fi and Bluetooth are unavailable (no drivers) and skipped.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Item {
    Ethernet,
    Link,
    Focus,
    DarkMode,
    NightLight,
    Lock,
    Display,
    Sound,
    Settings,
    Restart,
    Shutdown,
}

impl Item {
    const ALL: [Self; 11] = [
        Self::Ethernet,
        Self::Link,
        Self::Focus,
        Self::DarkMode,
        Self::NightLight,
        Self::Lock,
        Self::Display,
        Self::Sound,
        Self::Settings,
        Self::Restart,
        Self::Shutdown,
    ];
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Drag {
    Display,
    Sound,
}

#[derive(Default)]
pub struct Control {
    pub open: bool,
    pub motion: Motion,
    focus: usize,
    kb_focus: bool,
    hover: Option<Item>,
    drag: Option<Drag>,
    pub net: NetState,
    /// Labeled write-only endpoint handed to `netd` for `request::STATUS` replies.
    net_reply: Option<Cap>,
    net_asked_at: u64,
    net_pending_since: Option<u64>,
}

impl Control {
    pub fn new(net_reply: Option<Cap>) -> Self {
        Self { net_reply, ..Self::default() }
    }
}

struct Layout {
    panel: Rect,
    conn: Rect,
    conn_rows: [Rect; 4],
    tiles: [Rect; 4],
    display: Rect,
    display_track: Rect,
    sound: Rect,
    sound_mute: Rect,
    sound_track: Rect,
    user: Rect,
    buttons: [Rect; 3],
}

impl Desktop {
    pub fn control_area(&self) -> Rect {
        let work = self.work_area();
        let w = if self.phone { (work.w - 16).max(200) } else { 364.min(work.w - 16) };
        let h = (PAD + TOP_H + GAP + CARD_H + GAP + CARD_H + GAP + USER_H + PAD).min(work.h - 16);
        Rect::new(work.right() - w - 8, work.y + 8, w, h)
    }

    fn control_layout(&self) -> Layout {
        let panel = self.control_area();
        let inner = panel.inset(PAD);
        let conn_w = inner.w * 186 / 340;
        let conn = Rect::new(inner.x, inner.y, conn_w, TOP_H);
        let row_h = (TOP_H - 8) / 4;
        let conn_rows = [0, 1, 2, 3].map(|i| Rect::new(conn.x + 4, conn.y + 4 + i * row_h, conn.w - 8, row_h));
        let tx = conn.right() + GAP;
        let tw_all = inner.right() - tx;
        let tgap = 8;
        let tw = (tw_all - tgap) / 2;
        let th = (TOP_H - tgap) / 2;
        let tiles = [
            Rect::new(tx, inner.y, tw, th),
            Rect::new(tx + tw + tgap, inner.y, tw_all - tw - tgap, th),
            Rect::new(tx, inner.y + th + tgap, tw, TOP_H - th - tgap),
            Rect::new(tx + tw + tgap, inner.y + th + tgap, tw_all - tw - tgap, TOP_H - th - tgap),
        ];
        let dy = inner.y + TOP_H + GAP;
        let display = Rect::new(inner.x, dy, inner.w, CARD_H);
        let display_track = Rect::new(display.x + 38, display.y + 34, display.w - 76, 24);
        let sy = dy + CARD_H + GAP;
        let sound = Rect::new(inner.x, sy, inner.w, CARD_H);
        let sound_mute = Rect::new(sound.x + 8, sound.y + 32, 26, 28);
        let sound_track = Rect::new(sound.x + 38, sound.y + 34, sound.w - 76, 24);
        let user = Rect::new(inner.x, sy + CARD_H + GAP, inner.w, USER_H);
        let bx = user.right() - (28 * 3 + 4 * 2);
        let buttons = [0, 1, 2].map(|i| Rect::new(bx + i * 32, user.y + (user.h - 28) / 2, 28, 28));
        Layout { panel, conn, conn_rows, tiles, display, display_track, sound, sound_mute, sound_track, user, buttons }
    }

    pub fn control_damage_rect(&self) -> Rect {
        let base = self.control_area();
        let moved = base.moved(0, -SLIDE_PX);
        draw::shadow_bounds(base, SHADOW_SPREAD, SHADOW_Y)
            .union(draw::shadow_bounds(moved, SHADOW_SPREAD, SHADOW_Y))
    }

    pub fn damage_control(&mut self) {
        self.screen.add_damage(self.control_damage_rect());
        self.damage_bar();
    }

    pub fn control_covers(&self, x: i32, y: i32) -> bool {
        self.control.open && self.control_area().contains(x, y)
    }

    pub fn set_control(&mut self, open: bool) {
        if self.control.open == open {
            return;
        }
        if open {
            self.set_launcher(None);
            self.set_panel(None);
            self.set_menu(false);
            self.control.kb_focus = false;
            self.control.hover = None;
            self.control.motion.start(time_ms());
            self.ask_net_status(false);
        } else {
            self.control.motion.stop();
            self.control.drag = None;
            self.control.hover = None;
            self.control.kb_focus = false;
        }
        self.control.open = open;
        self.damage_control();
    }

    pub fn toggle_control(&mut self) {
        self.set_control(!self.control.open);
    }

    /// Asks `netd` for its current address without blocking the window server.
    pub fn ask_net_status(&mut self, force: bool) {
        let Some(server) = env::network() else {
            self.set_net_state(NetState::Unavailable);
            return;
        };
        let Some(reply) = self.control.net_reply else {
            self.set_net_state(NetState::Unavailable);
            return;
        };
        let now = time_ms();
        if let Some(since) = self.control.net_pending_since {
            if now.saturating_sub(since) < NET_TIMEOUT_MS {
                return;
            }
            self.control.net_pending_since = None;
        }
        if !force && self.control.net_asked_at != 0 && now.saturating_sub(self.control.net_asked_at) < NET_MIN_GAP_MS {
            return;
        }
        self.control.net_asked_at = now;
        match server.try_send_with(&[net::request::STATUS], reply) {
            Ok(()) => self.control.net_pending_since = Some(now),
            Err(SysError::Closed) => self.set_net_state(NetState::Unavailable),
            Err(_) => {}
        }
    }

    pub fn handle_net_status(&mut self, data: &[u8]) {
        self.control.net_pending_since = None;
        let state = NetState::parse(data);
        self.set_net_state(state);
    }

    fn set_net_state(&mut self, state: NetState) {
        if self.control.net != state {
            self.control.net = state;
            self.damage_bar();
            if self.control.open {
                self.damage_control();
            }
        }
    }

    pub fn control_next_wait(&self, now: u64) -> Option<u64> {
        if !self.control.open || env::network().is_none() || self.control.net_reply.is_none() {
            return None;
        }
        if let Some(since) = self.control.net_pending_since {
            return Some(since.saturating_add(NET_TIMEOUT_MS).max(now + 100));
        }
        Some(self.control.net_asked_at.saturating_add(NET_OPEN_MS).max(now + 100))
    }

    pub fn control_tick(&mut self, now: u64) {
        if self.control.open && now.saturating_sub(self.control.net_asked_at) >= NET_OPEN_MS {
            self.ask_net_status(true);
        }
        if self.control.motion.is_active() {
            let was = self.control.motion.is_active();
            self.control.motion.tick(now);
            if was {
                self.damage_control();
            }
        }
    }

    fn control_hit(&self, x: i32, y: i32) -> Option<Item> {
        let l = self.control_layout();
        if l.conn_rows[1].contains(x, y) {
            return Some(Item::Ethernet);
        }
        if l.conn_rows[3].contains(x, y) {
            return Some(Item::Link);
        }
        let tile_items = [Item::Focus, Item::DarkMode, Item::NightLight, Item::Lock];
        for (rect, item) in l.tiles.into_iter().zip(tile_items) {
            if rect.contains(x, y) {
                return Some(item);
            }
        }
        if l.display.contains(x, y) {
            return Some(Item::Display);
        }
        if l.sound.contains(x, y) {
            return Some(Item::Sound);
        }
        let btn_items = [Item::Settings, Item::Restart, Item::Shutdown];
        for (rect, item) in l.buttons.into_iter().zip(btn_items) {
            if rect.contains(x, y) {
                return Some(item);
            }
        }
        None
    }

    pub fn control_hover(&mut self, x: i32, y: i32) {
        if !self.control.open {
            return;
        }
        if let Some(drag) = self.control.drag {
            self.control_drag_to(drag, x);
            return;
        }
        let hover = if self.control_area().contains(x, y) { self.control_hit(x, y) } else { None };
        if hover != self.control.hover {
            self.control.hover = hover;
            self.damage_control();
        }
    }

    fn control_drag_to(&mut self, drag: Drag, x: i32) {
        let l = self.control_layout();
        match drag {
            Drag::Display => {
                let v = draw::slider_value(l.display_track, x, 30, 100);
                self.set_brightness(v, false);
            }
            Drag::Sound => {
                let v = draw::slider_value(l.sound_track, x, 0, 100);
                self.set_volume(v, false);
            }
        }
    }

    pub fn control_release(&mut self) {
        let Some(drag) = self.control.drag.take() else { return };
        // Persist slider choices only once the mouse button is released.
        match drag {
            Drag::Display => {
                let _ = settings::save_brightness(self.brightness);
            }
            Drag::Sound => {
                if self.lock.is_none() {
                    let _ = settings::save_volume(self.volume);
                }
            }
        }
    }

    /// Handles a mouse click while Control Centre is open (or on its bar icons).
    pub fn control_press(&mut self, x: i32, y: i32) -> bool {
        if self.bar_opens_control(x, y) {
            self.toggle_control();
            return true;
        }
        if !self.control.open {
            return false;
        }
        let l = self.control_layout();
        if !l.panel.contains(x, y) {
            self.set_control(false);
            return false;
        }
        self.control.kb_focus = false;
        if l.display_track.inset(-4).contains(x, y) {
            self.control.drag = Some(Drag::Display);
            self.control_drag_to(Drag::Display, x);
            return true;
        }
        if l.sound_mute.contains(x, y) {
            self.toggle_mute();
            return true;
        }
        if l.sound_track.inset(-4).contains(x, y) {
            self.control.drag = Some(Drag::Sound);
            self.control_drag_to(Drag::Sound, x);
            return true;
        }
        if let Some(item) = self.control_hit(x, y) {
            self.activate_control(item);
        }
        true
    }

    pub fn control_key(&mut self, code: i32) {
        if !self.control.open {
            return;
        }
        let item = Item::ALL[self.control.focus];
        match code {
            key::ESC => self.set_control(false),
            key::UP => {
                self.control.kb_focus = true;
                self.control.focus = move_focus(self.control.focus, -1);
                self.damage_control();
            }
            key::DOWN => {
                self.control.kb_focus = true;
                self.control.focus = move_focus(self.control.focus, 1);
                self.damage_control();
            }
            key::LEFT => {
                self.control.kb_focus = true;
                match item {
                    Item::Display => self.set_brightness((self.brightness - 5).clamp(30, 100), true),
                    Item::Sound => self.set_volume((self.volume - 5).clamp(0, 100), true),
                    _ => {
                        self.control.focus = move_focus(self.control.focus, -1);
                        self.damage_control();
                    }
                }
            }
            key::RIGHT => {
                self.control.kb_focus = true;
                match item {
                    Item::Display => self.set_brightness((self.brightness + 5).clamp(30, 100), true),
                    Item::Sound => self.set_volume((self.volume + 5).clamp(0, 100), true),
                    _ => {
                        self.control.focus = move_focus(self.control.focus, 1);
                        self.damage_control();
                    }
                }
            }
            key::HOME => {
                self.control.kb_focus = true;
                self.control.focus = 0;
                self.damage_control();
            }
            key::END => {
                self.control.kb_focus = true;
                self.control.focus = Item::ALL.len() - 1;
                self.damage_control();
            }
            key::ENTER | 57 /* Space */ => self.activate_control(item),
            _ => {}
        }
    }

    fn activate_control(&mut self, item: Item) {
        match item {
            Item::Ethernet => {
                self.set_control(false);
                self.launch("settings", &[], &[]);
            }
            Item::Link => {
                self.set_control(false);
                self.launch("settings", &["link".into()], &[]);
            }
            Item::Focus => {
                self.focus = !self.focus;
                let _ = settings::save_focus(self.focus);
                self.damage_bar();
                self.damage_control();
            }
            Item::DarkMode => {
                let next = if self.theme.is_light() { 0 } else { 1 };
                let _ = settings::save_theme(next);
                self.set_theme(next);
            }
            Item::NightLight => {
                self.night_light = !self.night_light;
                let _ = settings::save_night_light(self.night_light);
                self.screen.set_color_adjust(self.brightness, self.night_light);
            }
            Item::Lock => {
                self.set_control(false);
                self.leave(0);
            }
            Item::Display => {}
            Item::Sound => self.toggle_mute(),
            Item::Settings => {
                self.set_control(false);
                self.launch("settings", &[], &[]);
            }
            Item::Restart => {
                self.set_control(false);
                self.leave(1);
            }
            Item::Shutdown => {
                self.set_control(false);
                self.leave(2);
            }
        }
    }

    pub fn set_brightness(&mut self, value: i32, save: bool) {
        let v = value.clamp(30, 100);
        if v != self.brightness {
            self.brightness = v;
            self.screen.set_color_adjust(self.brightness, self.night_light);
        }
        if save {
            let _ = settings::save_brightness(v);
        }
    }

    pub fn set_volume(&mut self, value: i32, save: bool) {
        let v = value.clamp(0, 100);
        self.volume = v;
        self.muted = false;
        sound::set_volume(v);
        if save && self.lock.is_none() {
            let _ = settings::save_volume(v);
        }
        self.damage_bar();
        if self.control.open {
            self.damage_control();
        }
    }

    pub fn toggle_mute(&mut self) {
        self.muted = !self.muted;
        sound::set_volume(if self.muted { 0 } else { self.volume });
        self.damage_bar();
        if self.control.open {
            self.damage_control();
        }
    }
}

fn move_focus(current: usize, delta: isize) -> usize {
    let n = Item::ALL.len() as isize;
    ((current as isize + delta).rem_euclid(n)) as usize
}

pub fn paint(d: &Desktop, tile: &mut [u32], part: Rect) {
    if !d.control.open {
        return;
    }
    let t = d.theme;
    let progress = d.control.motion.progress(time_ms());
    let dy = -(((255 - progress) * SLIDE_PX as u32 / 255) as i32);
    let clip = part.intersect(Rect::new(0, crate::BAR, d.screen.area.w, d.screen.area.h - crate::BAR));
    if clip.is_empty() {
        return;
    }

    let l = d.control_layout();
    let shift = |r: Rect| r.moved(0, dy);
    let panel = shift(l.panel);
    let shadow_peak = if t.is_light() { 48 * progress / 255 } else { 88 * progress / 255 };
    draw::shadow(tile, part, clip, panel, 18, SHADOW_SPREAD, SHADOW_Y, shadow_peak);
    draw::frost_round(&d.screen.blur, tile, part, clip, panel, 18, t.bar, 198, 255);
    let mut canvas = unsafe { Canvas::new(tile.as_mut_ptr(), part) };
    canvas.set_clip(clip);
    let c = &mut canvas;
    c.outline(panel, 18, draw::line_color(t));

    let (card_col, card_alpha) = draw::glass_card(t);
    let line = draw::line_color(t);
    let focus_item = d.control.kb_focus.then_some(Item::ALL[d.control.focus]);
    let hover = d.control.hover;

    // 1. Connections card.
    let conn = shift(l.conn);
    c.round_alpha(conn, 12, card_col, card_alpha);
    c.outline(conn, 12, line);
    let (eth_active, eth_sub) = match &d.control.net {
        NetState::Connected(ip) => (true, alloc::format!("Connected {ip}")),
        NetState::Disconnected => (false, String::from("No cable or network")),
        NetState::Unavailable => (false, String::from("Not available")),
        NetState::Unknown if env::network().is_none() => (false, String::from("Not available")),
        NetState::Unknown => (false, String::from("Checking ...")),
    };
    let eth_icon = if eth_active { "ethernet" } else { "wifi-off" };
    let (link_active, link_sub) = match d.link.as_ref() {
        None => (false, "Not available"),
        Some(link) => match (&link.partner, link.paired) {
            (Some(name), _) => (true, if name.is_empty() { "Connected" } else { name.as_str() }),
            (None, true) => (false, "On"),
            (None, false) => (false, "Off"),
        },
    };
    let rows: [(&str, &str, &str, bool, Option<Item>); 4] = [
        ("wifi-off", "Wi-Fi", "Not available", false, None),
        (eth_icon, "Ethernet", &eth_sub, eth_active, Some(Item::Ethernet)),
        ("bluetooth", "Bluetooth", "Not available", false, None),
        ("phone-link", "Sutra Link", link_sub, link_active, Some(Item::Link)),
    ];
    for (i, (icon, name, sub, active, item)) in rows.into_iter().enumerate() {
        let r = shift(l.conn_rows[i]);
        let is_hover = item.is_some() && hover == item;
        let is_focus = item.is_some() && focus_item == item;
        if is_hover || is_focus {
            c.round(r.inset(1), 8, draw::hover_fill(t, card_col));
        }
        if is_focus {
            c.outline(r.inset(1), 8, t.accent);
        }
        let cx = r.x + 20;
        let cy = r.y + r.h / 2;
        let circle_bg = if active { t.accent } else { mix(t.text, card_col, 30) };
        let icon_fg = if active { draw::on_accent(t) } else { t.muted };
        c.circle(cx, cy, 14, circle_bg);
        c.symbol(Rect::new(cx - 8, cy - 8, 16, 16), icon, icon_fg, icon_fg);
        let text_x = cx + 22;
        let text_w = (r.right() - text_x - 6).max(0);
        let name_col = if item.is_none() { t.muted } else { t.text };
        draw::strong_label(c, Rect::new(text_x, r.y + 4, text_w, 19), name, name_col);
        draw::small_label(c, Rect::new(text_x, r.y + 22, text_w, 16), sub, t.muted);
    }

    // 2. Quick tiles.
    let tiles: [(Item, &str, &str, bool); 4] = [
        (Item::Focus, "moon", "Focus", d.focus),
        (Item::DarkMode, "contrast", "Dark mode", !t.is_light()),
        (Item::NightLight, "night", "Night light", d.night_light),
        (Item::Lock, "lock", "Lock", false),
    ];
    for (i, (item, icon, label, active)) in tiles.into_iter().enumerate() {
        let r = shift(l.tiles[i]);
        let is_hover = hover == Some(item);
        let is_focus = focus_item == Some(item);
        let bg = if active {
            t.accent
        } else if is_hover {
            draw::hover_fill(t, card_col)
        } else {
            card_col
        };
        if active {
            c.round(r, 12, bg);
        } else {
            c.round_alpha(r, 12, bg, card_alpha);
            c.outline(r, 12, line);
        }
        if is_focus {
            c.outline(r, 12, if active { WHITE } else { t.accent });
        }
        let fg = if active { draw::on_accent(t) } else { t.text };
        let ic = Rect::new(r.x + (r.w - 22) / 2, r.y + 18, 22, 22);
        c.symbol(ic, icon, fg, fg);
        draw::small_centered(c, Rect::new(r.x + 2, r.y + 50, r.w - 4, 20), label, fg);
    }

    // 3. Display slider card.
    let disp = shift(l.display);
    c.round_alpha(disp, 12, card_col, card_alpha);
    c.outline(disp, 12, line);
    draw::strong_label(c, Rect::new(disp.x + 12, disp.y + 8, disp.w - 84, 20), "Display", t.text);
    let btext = alloc::format!("{} %", d.brightness);
    let bw = draw::small_width(&btext);
    draw::small_label(c, Rect::new(disp.right() - 12 - bw, disp.y + 10, bw + 2, 18), &btext, t.muted);
    c.symbol(Rect::new(disp.x + 12, disp.y + 37, 18, 18), "sun-low", t.muted, t.muted);
    c.symbol(Rect::new(disp.right() - 30, disp.y + 37, 18, 18), "sun", t.muted, t.muted);
    draw::slider(c, shift(l.display_track), d.brightness, 30, 100, t, focus_item == Some(Item::Display));

    // 4. Sound slider card.
    let snd = shift(l.sound);
    c.round_alpha(snd, 12, card_col, card_alpha);
    c.outline(snd, 12, line);
    draw::strong_label(c, Rect::new(snd.x + 12, snd.y + 8, snd.w - 110, 20), "Sound", t.text);
    let stext = if env::sound().is_none() {
        String::from("No sound device")
    } else if d.muted || d.volume == 0 {
        String::from("Muted")
    } else {
        alloc::format!("{} %", d.volume)
    };
    let sw = draw::small_width(&stext);
    draw::small_label(c, Rect::new(snd.right() - 12 - sw, snd.y + 10, sw + 2, 18), &stext, t.muted);
    let mute_icon = if d.muted || d.volume == 0 { "volume-off" } else { "volume-low" };
    let mute_r = shift(l.sound_mute);
    if hover == Some(Item::Sound) {
        c.round(mute_r, 6, draw::hover_fill(t, card_col));
    }
    c.symbol(Rect::new(mute_r.x + 4, mute_r.y + 5, 18, 18), mute_icon, t.text, t.text);
    c.symbol(Rect::new(snd.right() - 30, snd.y + 37, 18, 18), "volume", t.muted, t.muted);
    let shown_vol = if d.muted { 0 } else { d.volume };
    draw::slider(c, shift(l.sound_track), shown_vol, 0, 100, t, focus_item == Some(Item::Sound));

    // Battery: there is no battery driver yet, so no battery card is shown.

    // 5. User row with Settings, Restart and Shut down buttons.
    let urow = shift(l.user);
    let av = Rect::new(urow.x + 2, urow.y + (urow.h - 28) / 2, 28, 28);
    c.circle(av.x + 14, av.y + 14, 14, t.accent);
    if let Some(ch) = d.user.chars().next() {
        let letter: String = ch.to_uppercase().collect();
        c.centered(av, &letter, Font::Ui, draw::on_accent(t));
    } else {
        let fg = draw::on_accent(t);
        c.symbol(Rect::new(av.x + 6, av.y + 6, 16, 16), "user", fg, fg);
    }
    let uname = if d.user.is_empty() { "VayraOS" } else { d.user.as_str() };
    let name_w = (l.buttons[0].x - av.right() - 14).max(0);
    c.label(Rect::new(av.right() + 8, urow.y, name_w, urow.h), uname, Font::Ui, t.text);
    let btns: [(Item, &str); 3] = [
        (Item::Settings, "settings"),
        (Item::Restart, "restart"),
        (Item::Shutdown, "power"),
    ];
    for (i, (item, icon)) in btns.into_iter().enumerate() {
        let br = shift(l.buttons[i]);
        let is_hover = hover == Some(item);
        let is_focus = focus_item == Some(item);
        let bg = if is_hover || is_focus { draw::hover_fill(t, card_col) } else { card_col };
        c.round_alpha(br, 14, bg, card_alpha);
        c.outline(br, 14, if is_focus { t.accent } else { line });
        c.symbol(Rect::new(br.x + 6, br.y + 6, 16, 16), icon, t.text, t.text);
    }
}
