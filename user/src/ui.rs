//! The toolkit for apps with a window.
//!
//! An app is one function, [`App::frame`], that both draws and reacts: `ui.button(..)`
//! draws a button and tells whether it was just pressed. The function runs once for
//! every event without drawing, and then once to draw the result.

use alloc::string::String;
use alloc::vec::Vec;

use crate::gfx::theme::{theme, Theme};
use crate::windows::{Cursor, MAX_CURSORS};
use crate::gfx::{mix, Canvas, Font, Rect, WHITE};
use crate::windows::{self, decode, encode, event, request, CTRL, SHIFT};
use crate::*;

/// evdev key codes.
pub mod key {
    pub const ESC: i32 = 1;
    pub const BACKSPACE: i32 = 14;
    pub const ENTER: i32 = 28;
    pub const TAB: i32 = 15;
    pub const F2: i32 = 60;
    pub const HOME: i32 = 102;
    pub const UP: i32 = 103;
    pub const PAGE_UP: i32 = 104;
    pub const LEFT: i32 = 105;
    pub const RIGHT: i32 = 106;
    pub const END: i32 = 107;
    pub const DOWN: i32 = 108;
    pub const PAGE_DOWN: i32 = 109;
    pub const DELETE: i32 = 111;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Key {
    pub code: i32,
    /// The character it types, or `'\0'`.
    pub char: char,
    pub modifiers: i32,
}

impl Key {
    pub fn ctrl(self) -> bool {
        self.modifiers & CTRL != 0
    }

    pub fn shift(self) -> bool {
        self.modifiers & SHIFT != 0
    }

    /// For shortcuts such as Ctrl-S: the lower case letter.
    pub fn shortcut(self) -> Option<u8> {
        let letter = u8::try_from(self.char).ok().filter(|c| self.ctrl() && *c != 0);
        letter.map(|c| c.to_ascii_lowercase())
    }

    /// The character to insert into a text.
    pub fn typed(self) -> Option<char> {
        (self.char >= ' ' && self.modifiers & !SHIFT == 0).then_some(self.char)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    None,
    Key(Key),
    Down { x: i32, y: i32, clicks: i32 },
    Drag { x: i32, y: i32 },
    Up,
    Wheel(i32),
    /// The window got the keyboard.
    Focus,
    /// The time set with [`Ui::wake_in`] has passed.
    Tick,
}

/// What the user wants with a row of tabs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TabAction {
    Show(usize),
    Close(usize),
    New,
}

/// One item in a toolbar drawn by [`Ui::tools`].
#[derive(Debug, Clone, Copy)]
pub enum Tool<'a> {
    Icon { icon: &'a str, name: &'a str, enabled: bool, on: bool },
    Text { label: &'a str, enabled: bool },
    Main { label: &'a str, enabled: bool },
    Line,
    Space,
}

/// One entry in a popup menu drawn by [`Ui::menu`].
#[derive(Debug, Clone, Copy)]
pub struct MenuItem<'a> {
    pub label: &'a str,
    pub icon: Option<&'a str>,
    pub enabled: bool,
    pub checked: bool,
    /// Draws a hairline separator above this entry.
    pub line: bool,
}

struct OwnedMenuItem {
    label: String,
    icon: Option<String>,
    enabled: bool,
    checked: bool,
    line: bool,
}

struct DeferredMenu {
    rect: Rect,
    items: Vec<OwnedMenuItem>,
    cursor: Option<usize>,
    icon_room: i32,
    check_room: i32,
}

/// Time the pointer must rest over an icon button before its label appears.
const TIP_DELAY_MS: u64 = 600;
/// Cap on registered hover areas so huge lists cannot grow memory or work without bound.
const MAX_HOT_RECTS: usize = 512;

pub trait App {
    fn frame(&mut self, ui: &mut Ui);

    /// A message on the extra endpoint given to [`run`].
    fn message(&mut self, _ui: &mut Ui, _data: &[u8], _cap: Option<Cap>, _sender: &Received) {}

    /// The mouse is there now, without a button, or has left the window. Only for those that
    /// call [`Ui::follow_mouse`]. Returns whether to draw again.
    fn moved(&mut self, _ui: &mut Ui, _at: Option<(i32, i32)>) -> bool {
        false
    }

    /// What the app is doing, so that it can go on with it on another device. It gets this
    /// there from `env::take_state`. Only asked if [`windows::AppInfo::continues`].
    fn state(&self) -> Option<Vec<u8>> {
        None
    }

    /// The window is out of sight. What is needed to go on later (`env::take_state`), if the
    /// program can end without losing anything.
    fn rest(&mut self) -> Option<Vec<u8>> {
        None
    }

    /// The user has chosen a file (see [`windows::choose`]).
    fn chosen(&mut self, _ui: &mut Ui, _file: files::Chosen) {}

    /// Whether the window may close now.
    fn close(&mut self, _ui: &mut Ui) -> bool {
        true
    }
}

pub struct Ui {
    pub canvas: Canvas,
    pub theme: &'static Theme,
    /// The whole content of the window.
    pub area: Rect,
    pub event: Event,
    pub quit: bool,
    /// It covers the whole screen (see [`Self::set_full`]).
    pub full: bool,
    /// Keys such as Ctrl that were held at the last mouse event.
    pub modifiers: i32,
    /// After how long something that nobody sees should sleep.
    pub sleep_after_ms: u64,
    /// It quits because the server has got what [`App::rest`] returned.
    sleeps: bool,
    title: String,
    wake_at: Option<u64>,
    /// See [`Ui::cursor`]; and what the server knows.
    cursors: Vec<i32>,
    told: Vec<i32>,
    /// Whether this frame has a place where text is typed, and what the desktop was told.
    typing: (bool, bool),
    /// Whether the app called `follow_mouse` this frame, and whether the server was told.
    follows: (bool, bool),
    /// Whether this window currently has focus.
    focused: bool,
    /// Last pointer position inside the window (`None` when outside), and button state.
    mouse: Option<(i32, i32)>,
    mouse_down: bool,
    /// Whether `app.frame` is currently drawing rather than reacting to an event.
    drawing: bool,
    /// Interactive areas registered with [`Ui::is_over`] during this frame and the last one.
    hot_rects: Vec<Rect>,
    prev_hot_rects: Vec<Rect>,
    /// Tooltip state for icon buttons. One timer, cleared whenever nothing is hovered.
    tip_target: Option<Rect>,
    tip_candidate: Option<Rect>,
    tip_text: String,
    tip_due: Option<u64>,
    tip_shown: bool,
    tip_dismissed: bool,
    /// Focus tracking for [`Ui::search`].
    search_focus: Option<Rect>,
    /// State for [`Ui::menu`] and the overflow menu of [`Ui::tools`].
    menu_cursor: Option<usize>,
    menu_key: (i32, i32),
    deferred_menu: Option<DeferredMenu>,
    more_open: bool,
    /// Nothing has to be drawn after what was last handled.
    unchanged: bool,
}

/// Longest time events are handled without drawing.
const MAX_EVENTS_PER_FRAME: usize = 64;

/// Opens a window and runs `app` in it. `extra` is one more endpoint to listen to.
/// Returns the program's exit code.
pub fn run(name: &str, size: (i32, i32), extra: Option<Cap>, app: &mut impl App) -> u32 {
    match open_and_run(name, size, extra, app) {
        Ok(()) => 0,
        Err(SysError::Closed) => {
            eprintln!("{name}: no window available");
            1
        }
        Err(e) => {
            eprintln!("{name}: {e:?}");
            1
        }
    }
}

fn open_and_run(
    name: &str,
    size: (i32, i32),
    extra: Option<Cap>,
    app: &mut impl App,
) -> Result<(), SysError> {
    let server = env::windows().ok_or(SysError::Closed)?;
    let both = endpoint()?;
    let events = both.restrict(Rights::READ)?;
    let theirs = both.restrict(Rights::WRITE)?;
    both.close()?;
    let title = windows::app(name).map_or(name, |a| a.title);
    let text = [name.as_bytes(), &[0], title.as_bytes()].concat();
    server.send_with(&encode(request::OPEN, &[size.0, size.1], &text), theirs)?;
    theirs.close()?;

    let mut ui = Ui {
        // Nothing can be drawn until the first size arrives.
        canvas: unsafe { Canvas::new(core::ptr::dangling_mut(), Rect::default()) },
        theme: theme(0),
        area: Rect::default(),
        event: Event::None,
        quit: false,
        full: false,
        sleeps: false,
        modifiers: 0,
        sleep_after_ms: 300_000,
        title: title.into(),
        wake_at: None,
        cursors: Vec::new(),
        told: Vec::new(),
        typing: (false, false),
        follows: (false, false),
        focused: true,
        mouse: None,
        mouse_down: false,
        drawing: false,
        hot_rects: Vec::new(),
        prev_hot_rects: Vec::new(),
        tip_target: None,
        tip_candidate: None,
        tip_text: String::new(),
        tip_due: None,
        tip_shown: false,
        tip_dismissed: false,
        search_focus: None,
        menu_cursor: None,
        menu_key: (0, 0),
        deferred_menu: None,
        more_open: false,
        unchanged: false,
    };
    // Drawn here first, so that nobody sees half a picture.
    let mut picture: Vec<u32> = Vec::new();
    let mut shown: Option<*mut u8> = None;
    let mut buf = [0; MAX_MESSAGE];
    while !ui.quit {
        let (mut resized, mut changed) = (false, false);
        for i in 0..MAX_EVENTS_PER_FRAME {
            let now = time_ms();
            let wake = match (ui.wake_at, ui.tip_due) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            };
            let wait = match wake {
                _ if i > 0 => Wait::Never,
                Some(at) => Wait::Ms(at.saturating_sub(now)),
                None => Wait::Forever,
            };
            let (r, is_extra) = match receive_any(events, extra.unwrap_or(events), &mut buf, wait) {
                Ok(r) => r,
                Err(SysError::TimedOut) => {
                    let now = time_ms();
                    if ui.tip_due.is_some_and(|at| at <= now) {
                        ui.tip_due = None;
                        ui.tip_shown = true;
                        changed = true;
                    }
                    if ui.wake_at.is_some_and(|at| at <= now) || (i == 0 && ui.wake_at.is_some() && ui.tip_due.is_none()) {
                        ui.wake_at = None;
                        ui.react(app, Event::Tick);
                        changed = true;
                    }
                    break;
                }
                Err(e) => return Err(e),
            };
            let data = &buf[..r.len];
            if is_extra {
                app.message(&mut ui, data, r.cap, &r);
            } else {
                resized |= ui.handle(app, data, r.cap, server)?;
            }
            changed |= !core::mem::take(&mut ui.unchanged);
        }
        if ui.area.is_empty() || ui.quit || !changed {
            continue;
        }
        let (w, h) = (ui.area.w as usize, ui.area.h as usize);
        if resized {
            picture.clear();
            picture.resize(w * h, 0);
            ui.canvas = unsafe { Canvas::new(picture.as_mut_ptr(), ui.area) };
        }
        ui.draw(app);
        if resized {
            let memory = shared_memory(w * h * 4)?;
            let (pixels, _) = memory.map_raw(true)?;
            copy_changed(&picture, pixels as *mut u32, w);
            let theirs = memory.restrict(Rights::READ)?;
            server.send_with(&encode(request::CONTENT, &[ui.area.w, ui.area.h], &[]), theirs)?;
            theirs.close()?;
            memory.close()?;
            if let Some(old) = shown.replace(pixels) {
                unsafe { unmap(old)? };
            }
        } else if let Some(pixels) = shown {
            if let Some((first, count)) = copy_changed(&picture, pixels as *mut u32, w) {
                server.send(&encode(request::REDRAWN, &[first, count], &[]))?;
            }
        }
    }
    // The server hears of the end of a program on another way than of its state. If that came
    // first, it would remove the window. It closes `events` once it has the state.
    while ui.sleeps && events.receive(&mut buf).is_ok() {}
    Ok(())
}

/// Copies the rows that differ. Returns the first and the number up to the last.
fn copy_changed(picture: &[u32], shown: *mut u32, width: usize) -> Option<(i32, i32)> {
    let mut changed = None;
    for (y, row) in picture.chunks_exact(width).enumerate() {
        // Only this program writes to the memory, and it is as large as the picture.
        let old = unsafe { core::slice::from_raw_parts_mut(shown.add(y * width), width) };
        if old != row {
            old.copy_from_slice(row);
            let first = changed.map_or(y as i32, |(first, _)| first);
            changed = Some((first, y as i32 - first + 1));
        }
    }
    changed
}

/// Whether the set of registered hover areas containing the pointer changed.
fn hot_changed(rects: &[Rect], old: Option<(i32, i32)>, new: Option<(i32, i32)>) -> bool {
    if old == new {
        return false;
    }
    rects.iter().any(|r| {
        old.is_some_and(|(x, y)| r.contains(x, y)) != new.is_some_and(|(x, y)| r.contains(x, y))
    })
}

/// Breaks text between words using `font` so every line fits into `room`.
fn wrap_text(text: &str, room: i32, font: Font) -> Vec<&str> {
    let mut out = Vec::new();
    let mut rest = text;
    while !rest.is_empty() {
        let mut end = font.fitting(rest, room.max(1));
        if end < rest.len() {
            end = rest[..end].rfind(' ').filter(|e| *e > 0).unwrap_or(end);
        }
        end = end.max(rest.chars().next().map_or(1, char::len_utf8));
        out.push(rest[..end].trim_end());
        rest = rest[end..].trim_start();
    }
    out
}

impl Ui {
    /// Returns whether the size changed.
    fn handle(&mut self, app: &mut impl App, m: &[u8], cap: Option<Cap>, server: Cap) -> Result<bool, SysError> {
        let ([a, b, c, d, modifiers], _) = decode::<5>(m);
        match m.first().copied().unwrap_or(0) {
            event::RESIZE => {
                self.theme = theme(c as usize);
                self.full = d != 0;
                self.tip_due = None;
                self.tip_shown = false;
                let area = Rect::new(0, 0, a, b);
                return Ok(core::mem::replace(&mut self.area, area) != area);
            }
            event::THEME => self.theme = theme(a as usize),
            event::KEY => {
                self.dismiss_tip();
                let key = Key {
                    code: a,
                    char: char::from_u32(b as u32).unwrap_or('\0'),
                    modifiers: c,
                };
                self.react(app, Event::Key(key));
            }
            event::MOUSE => {
                self.modifiers = modifiers;
                if a == event::MOUSE_MOVE {
                    let at = (b >= 0 && c >= 0).then_some((b, c));
                    let old = core::mem::replace(&mut self.mouse, at);
                    let hover_changed = hot_changed(&self.prev_hot_rects, old, at);
                    let mut tip_hid = false;
                    match at {
                        None => {
                            self.tip_due = None;
                            self.tip_dismissed = false;
                            if core::mem::take(&mut self.tip_shown) {
                                tip_hid = true;
                            }
                        }
                        Some((x, y)) => {
                            if !self.tip_shown
                                && self.tip_due.is_some()
                                && self.tip_target.is_some_and(|r| r.contains(x, y))
                            {
                                // Push the single timer forward until the pointer rests for 600 ms.
                                self.tip_due = Some(time_ms().saturating_add(TIP_DELAY_MS));
                            }
                        }
                    }
                    let app_changed = self.follows.0 && app.moved(self, at);
                    self.unchanged = !(app_changed || hover_changed || tip_hid);
                    return Ok(false);
                }
                let event = match a {
                    event::MOUSE_DOWN => {
                        self.mouse = Some((b, c));
                        self.mouse_down = true;
                        self.dismiss_tip();
                        Event::Down {
                            x: b,
                            y: c,
                            clicks: d,
                        }
                    }
                    event::MOUSE_DRAG => {
                        self.mouse = Some((b, c));
                        self.mouse_down = true;
                        Event::Drag { x: b, y: c }
                    }
                    event::MOUSE_WHEEL => {
                        self.dismiss_tip();
                        Event::Wheel(c)
                    }
                    _ => {
                        self.mouse_down = false;
                        Event::Up
                    }
                };
                self.react(app, event);
            }
            event::FOCUS => {
                self.sleep_after_ms = b.max(1) as u64 * 1000;
                self.focused = a != 0;
                if a != 0 {
                    self.react(app, Event::Focus);
                } else {
                    self.mouse_down = false;
                    let hid = self.tip_shown;
                    self.dismiss_tip();
                    self.unchanged = !hid;
                }
            }
            event::CONTINUE => {
                if let Some(state) = app.state() {
                    let memory = share(&state)?;
                    let sent = server.send_with(&encode(request::STATE, &[state.len() as i32], &[]), memory);
                    memory.close()?;
                    sent?;
                }
            }
            event::SLEEP => {
                if let Some(state) = app.rest() {
                    let memory = share(&state)?;
                    let sent = server.send_with(&encode(request::SLEEPING, &[state.len() as i32], &[]), memory);
                    memory.close()?;
                    sent?;
                    app.close(self);
                    (self.quit, self.sleeps) = (true, true);
                }
            }
            event::CHOSEN => {
                let path = String::from_utf8_lossy(&m[1..]).into_owned();
                if let Some(file) = cap.and_then(|c| files::Chosen::new(path, c)) {
                    app.chosen(self, file);
                }
            }
            event::CLOSE => {
                server.send(&[request::CLOSING])?;
                self.quit |= app.close(self);
                if !self.quit {
                    server.send(&encode(request::CLOSING, &[1], &[]))?;
                }
            }
            _ => {}
        }
        Ok(false)
    }

    fn dismiss_tip(&mut self) {
        self.tip_due = None;
        self.tip_shown = false;
        self.tip_dismissed = true;
    }

    fn set_tip(&mut self, r: Rect, name: &str) {
        if self.drawing && !name.is_empty() {
            self.tip_candidate = Some(r);
            if self.tip_text != name {
                self.tip_text.clear();
                self.tip_text.push_str(name);
            }
        }
    }

    /// Runs the app for an event, without drawing.
    fn react(&mut self, app: &mut impl App, event: Event) {
        let clip = self.canvas.set_clip(Rect::default());
        self.drawing = false;
        self.event = event;
        app.frame(self);
        self.event = Event::None;
        self.canvas.set_clip(clip);
    }

    fn draw(&mut self, app: &mut impl App) {
        self.canvas.fill(self.area, self.theme.window);
        self.cursors.clear();
        self.typing.0 = false;
        self.follows.0 = false;
        self.hot_rects.clear();
        self.tip_candidate = None;
        self.deferred_menu = None;
        self.drawing = true;
        app.frame(self);
        if let Some(menu) = self.deferred_menu.take() {
            self.draw_deferred_menu(&menu);
        }
        self.update_and_draw_tip();
        self.drawing = false;
        core::mem::swap(&mut self.prev_hot_rects, &mut self.hot_rects);
        if !self.follows.1 {
            if let Some(server) = env::windows() {
                let _ = server.send(&encode(request::FOLLOW, &[1], &[]));
            }
            self.follows.1 = true;
        }
        if self.typing.0 != self.typing.1 {
            if let Some(server) = env::windows() {
                let _ = server.send(&encode(request::TYPING, &[self.typing.0 as i32], &[]));
            }
            self.typing.1 = self.typing.0;
        }
        if self.cursors != self.told {
            if let Some(server) = env::windows() {
                let _ = server.send(&encode(request::CURSORS, &self.cursors, &[]));
            }
            self.told.clone_from(&self.cursors);
        }
    }

    fn update_and_draw_tip(&mut self) {
        let Some(target) = self.tip_candidate else {
            self.tip_target = None;
            self.tip_shown = false;
            self.tip_due = None;
            self.tip_dismissed = false;
            return;
        };
        if self.tip_target != Some(target) {
            self.tip_target = Some(target);
            self.tip_shown = false;
            self.tip_dismissed = false;
            self.tip_due = Some(time_ms().saturating_add(TIP_DELAY_MS));
            return;
        }
        if !self.tip_shown || self.tip_text.is_empty() {
            return;
        }
        let t = self.theme;
        let pad_x = 8;
        let pad_y = 4;
        let h = Font::Small.height() + 2 * pad_y;
        let w = (Font::Small.width(&self.tip_text) + 2 * pad_x).min((self.area.w - 8).max(24));
        let mut x = target.x + (target.w - w) / 2;
        let mut y = target.bottom() + 6;
        if y + h > self.area.bottom() - 4 {
            y = target.y - h - 6;
        }
        let max_x = (self.area.right() - w - 4).max(self.area.x + 4);
        let max_y = (self.area.bottom() - h - 4).max(self.area.y + 4);
        x = x.clamp(self.area.x + 4, max_x);
        y = y.clamp(self.area.y + 4, max_y);
        let tip = Rect::new(x, y, w, h);
        let clip = self.canvas.set_clip(self.area);
        self.canvas.shadow(tip, 6, 8, 55);
        self.canvas.round(tip, 6, t.raised);
        self.canvas.outline(tip, 6, t.border);
        self.canvas.label(Rect::new(tip.x + pad_x, tip.y, (tip.w - 2 * pad_x).max(0), tip.h), &self.tip_text, Font::Small, t.text);
        self.canvas.set_clip(clip);
    }

    fn draw_deferred_menu(&mut self, menu: &DeferredMenu) {
        let t = self.theme;
        // Nothing behind an open menu should stay hoverable or show a tooltip.
        self.hot_rects.clear();
        self.tip_candidate = None;
        let clip = self.canvas.set_clip(self.area);
        self.canvas.shadow(menu.rect, 10, 14, 75);
        self.canvas.round(menu.rect, 10, t.raised);
        self.canvas.outline(menu.rect, 10, t.border);
        let mut y = menu.rect.y + 5;
        let inner_w = (menu.rect.w - 10).max(0);
        for (i, item) in menu.items.iter().enumerate() {
            if item.line && i > 0 {
                self.canvas.fill(Rect::new(menu.rect.x + 10, y + 4, (menu.rect.w - 20).max(0), 1), t.line);
                y += 9;
            }
            let row = Rect::new(menu.rect.x + 5, y, inner_w, 30);
            let over = item.enabled && self.is_over(row);
            let active = item.enabled && (over || menu.cursor == Some(i));
            let fg = if !item.enabled {
                mix(t.muted, t.raised, 160)
            } else if active {
                let bg = if over && self.mouse_down { mix(0, t.button, 36) } else { t.button };
                self.canvas.round(row, 6, bg);
                WHITE
            } else {
                t.text
            };
            let mut x = row.x + 10;
            if menu.check_room > 0 {
                if item.checked {
                    self.canvas.symbol(Rect::new(x, row.y + 7, 16, 16), "check", fg, fg);
                }
                x += menu.check_room;
            }
            if menu.icon_room > 0 {
                if let Some(icon) = item.icon.as_deref() {
                    self.canvas.symbol(Rect::new(x, row.y + 7, 16, 16), icon, fg, fg);
                }
                x += menu.icon_room;
            }
            let label_w = (row.right() - x - 10).max(0);
            self.canvas.label(Rect::new(x, row.y, label_w, row.h), &item.label, Font::Ui, fg);
            y += 30;
        }
        self.canvas.set_clip(clip);
    }

    /// Gives or removes keyboard focus on a search field drawn with [`Ui::search`].
    pub fn focus_search(&mut self, r: Option<Rect>) {
        self.search_focus = r;
    }

    /// Whether the search field at `r` currently holds keyboard focus.
    pub fn is_search_focused(&self, r: Rect) -> bool {
        self.search_focus == Some(r)
    }

    /// Whether the pointer is inside `r`. Registers `r` during drawing so the window is
    /// redrawn only when the pointer moves between registered places.
    pub fn is_over(&mut self, r: Rect) -> bool {
        if self.drawing {
            let clipped = r.intersect(self.canvas.clip());
            if clipped.is_empty() {
                return false;
            }
            if self.hot_rects.len() < MAX_HOT_RECTS {
                self.hot_rects.push(clipped);
            }
            return self.mouse.is_some_and(|(x, y)| clipped.contains(x, y));
        }
        self.mouse.is_some_and(|(x, y)| r.contains(x, y))
    }

    /// What is typed goes into a text, until the next frame.
    pub fn takes_text(&mut self) {
        self.typing.0 = true;
    }

    /// The app hears where the mouse is, until the next frame (see [`App::moved`]).
    pub fn follow_mouse(&mut self) {
        self.follows.0 = true;
    }

    /// The mouse looks like this over `r`, until the next frame.
    pub fn cursor(&mut self, r: Rect, cursor: Cursor) {
        let r = r.intersect(self.canvas.clip());
        if !r.is_empty() && self.cursors.len() < 5 * MAX_CURSORS {
            self.cursors.extend([r.x, r.y, r.w, r.h, cursor as i32]);
        }
    }

    /// Delivers [`Event::Tick`] after `ms`, unless one is already due earlier.
    pub fn wake_in(&mut self, ms: u64) {
        let at = time_ms() + ms;
        self.wake_at = Some(self.wake_at.map_or(at, |w| w.min(at)));
    }

    pub fn set_title(&mut self, title: &str) {
        if self.title != title {
            self.title = title.into();
            if let Some(server) = env::windows() {
                let _ = server.send(&encode(request::TITLE, &[], title.as_bytes()));
            }
        }
    }

    /// Covers the whole screen, or not any more. The user can also end it.
    pub fn set_full(&mut self, on: bool) {
        if let Some(server) = env::windows().filter(|_| on != self.full) {
            let _ = server.send(&encode(request::FULL, &[on as i32], &[]));
        }
    }

    /// After a message (see [`App::message`]): nothing looks different now.
    pub fn is_unchanged(&mut self) {
        self.unchanged = true;
    }

    /// Whether this window currently has focus.
    pub fn focused(&self) -> bool {
        self.focused
    }

    /// Hides the event from what is drawn next, such as everything behind a dialog.
    /// Give it back with `ui.event = held`.
    pub fn hold_event(&mut self) -> Event {
        core::mem::replace(&mut self.event, Event::None)
    }

    pub fn key(&self) -> Option<Key> {
        match self.event {
            Event::Key(k) => Some(k),
            _ => None,
        }
    }

    /// Whether the mouse was just pressed inside `r`; the number of quick clicks.
    pub fn pressed(&self, r: Rect) -> Option<i32> {
        match self.event {
            Event::Down { x, y, clicks } if r.contains(x, y) => Some(clicks),
            _ => None,
        }
    }

    pub fn text(&mut self, x: i32, y: i32, text: &str) {
        self.canvas.text(x, y, text, Font::Ui, self.theme.text);
    }

    pub fn muted(&mut self, x: i32, y: i32, text: &str) {
        self.canvas.text(x, y, text, Font::Ui, self.theme.muted);
    }

    pub fn button(&mut self, r: Rect, label: &str, enabled: bool) -> bool {
        let t = self.theme;
        let over = enabled && self.is_over(r);
        let bg = if !enabled {
            mix(t.card, t.window, 145)
        } else if over && self.mouse_down {
            t.pressed
        } else if over {
            t.hover
        } else {
            t.card
        };
        self.canvas.round(r, 8, bg);
        let color = if enabled { t.text } else { t.muted };
        self.canvas.centered(r, label, Font::Ui, color);
        enabled && self.pressed(r).is_some()
    }

    /// The button that is meant to be used.
    pub fn main_button(&mut self, r: Rect, label: &str, color: u32) -> bool {
        let over = self.is_over(r);
        let fill = if over && self.mouse_down {
            mix(0, color, 40)
        } else if over {
            mix(WHITE, color, 28)
        } else {
            color
        };
        self.canvas.round(r, 8, fill);
        self.canvas.centered(r, label, Font::Ui, WHITE);
        self.pressed(r).is_some()
    }

    fn main_button_state(&mut self, r: Rect, label: &str, enabled: bool) -> bool {
        if enabled {
            return self.main_button(r, label, self.theme.button);
        }
        let t = self.theme;
        self.canvas.round(r, 8, mix(t.button, t.window, 110));
        self.canvas.centered(r, label, Font::Ui, mix(WHITE, t.window, 200));
        false
    }

    /// A frameless icon button. Shows `name` after the pointer rests on it.
    pub fn icon_button(&mut self, r: Rect, icon: &str, name: &str, enabled: bool, on: bool) -> bool {
        let t = self.theme;
        let over = self.is_over(r);
        if over {
            self.set_tip(r, name);
        }
        let bg = if !enabled {
            None
        } else if on {
            Some(if over && self.mouse_down {
                mix(0, t.accent_soft, 28)
            } else if over {
                mix(t.accent, t.accent_soft, 40)
            } else {
                t.accent_soft
            })
        } else if over {
            Some(if self.mouse_down { t.pressed } else { t.hover })
        } else {
            None
        };
        if let Some(bg) = bg {
            self.canvas.round(r, 8, bg);
        }
        let fg = if !enabled {
            mix(t.muted, t.window, 130)
        } else if on {
            t.accent
        } else {
            t.text
        };
        let side = (r.w.min(r.h) - 6).clamp(8, 18);
        let icon_r = Rect::new(r.x + (r.w - side) / 2, r.y + (r.h - side) / 2, side, side);
        self.canvas.symbol(icon_r, icon, fg, fg);
        enabled && self.pressed(r).is_some()
    }

    /// A macOS-style toolbar; takes 46 px from `area`. Items that do not fit move into a
    /// "more" menu at the right edge.
    pub fn tools(&mut self, area: &mut Rect, items: &[Tool<'_>]) -> Option<usize> {
        const H: i32 = 46;
        const BTN: i32 = 32;
        const PAD: i32 = 8;
        const GAP: i32 = 4;
        const LINE_W: i32 = 13;
        let t = self.theme;
        let bar = area.cut_top(H);
        let y = bar.y + (H - BTN) / 2;
        self.canvas.fill(Rect::new(bar.x, bar.bottom() - 1, bar.w, 1), t.line);
        let avail = (bar.w - 2 * PAD).max(0);
        let width_of = |tool: Tool<'_>| match tool {
            Tool::Icon { .. } => BTN,
            Tool::Text { label, .. } | Tool::Main { label, .. } => Font::Ui.width(label) + 24,
            Tool::Line => LINE_W,
            Tool::Space => 0,
        };
        let total: i32 = items.iter().enumerate().fold(0, |acc, (i, &tool)| {
            let w = width_of(tool);
            let gap = if i > 0 && !matches!(tool, Tool::Space) && !matches!(items[i - 1], Tool::Space) {
                GAP
            } else if matches!(tool, Tool::Space) {
                8
            } else {
                0
            };
            acc + gap + w
        });
        let overflows = total > avail;
        if !overflows {
            self.more_open = false;
            let split = items.iter().position(|it| matches!(it, Tool::Space));
            let mut chosen = None;
            let draw_item = |ui: &mut Ui, i: usize, tool: Tool<'_>, x: i32, w: i32| {
                let r = Rect::new(x, y, w, BTN);
                match tool {
                    Tool::Icon { icon, name, enabled, on } => ui.icon_button(r, icon, name, enabled, on).then_some(i),
                    Tool::Text { label, enabled } => ui.button(r, label, enabled).then_some(i),
                    Tool::Main { label, enabled } => ui.main_button_state(r, label, enabled).then_some(i),
                    Tool::Line => {
                        ui.canvas.fill(Rect::new(x + 6, bar.y + (H - 20) / 2, 1, 20), t.line);
                        None
                    }
                    Tool::Space => None,
                }
            };
            let mut x = bar.x + PAD;
            let left_end = split.unwrap_or(items.len());
            for (i, &tool) in items[..left_end].iter().enumerate() {
                let w = width_of(tool);
                if let Some(hit) = draw_item(self, i, tool, x, w) {
                    chosen = Some(hit);
                }
                x += w + GAP;
            }
            if let Some(s) = split {
                let right = &items[s + 1..];
                let right_w: i32 = right.iter().enumerate().fold(0, |acc, (k, &tool)| {
                    acc + if k > 0 { GAP } else { 0 } + width_of(tool)
                });
                let mut rx = bar.right() - PAD - right_w;
                for (k, &tool) in right.iter().enumerate() {
                    let w = width_of(tool);
                    if let Some(hit) = draw_item(self, s + 1 + k, tool, rx, w) {
                        chosen = Some(hit);
                    }
                    rx += w + GAP;
                }
            }
            return chosen;
        }

        // Narrow layout: keep what fits, push the rest into the overflow menu.
        let limit = (avail - BTN - GAP).max(0);
        let mut used = 0;
        let mut shown_end = 0;
        for (i, &tool) in items.iter().enumerate() {
            if matches!(tool, Tool::Space) {
                shown_end = i + 1;
                continue;
            }
            let w = width_of(tool);
            let need = if used > 0 { GAP + w } else { w };
            if used + need > limit {
                break;
            }
            used += need;
            shown_end = i + 1;
        }
        while shown_end > 0 && matches!(items[shown_end - 1], Tool::Line | Tool::Space) {
            shown_end -= 1;
        }
        let more_r = Rect::new(bar.right() - PAD - BTN, y, BTN, BTN);
        let mut chosen = None;
        if self.more_open {
            let mut overflow_idx = Vec::new();
            let mut overflow_items = Vec::new();
            let mut pending_line = false;
            for (i, &tool) in items[shown_end..].iter().enumerate() {
                match tool {
                    Tool::Line => pending_line = !overflow_items.is_empty(),
                    Tool::Space => {}
                    Tool::Icon { icon, name, enabled, on } => {
                        overflow_idx.push(shown_end + i);
                        overflow_items.push(MenuItem { label: name, icon: Some(icon), enabled, checked: on, line: pending_line });
                        pending_line = false;
                    }
                    Tool::Text { label, enabled } | Tool::Main { label, enabled } => {
                        overflow_idx.push(shown_end + i);
                        overflow_items.push(MenuItem { label, icon: None, enabled, checked: false, line: pending_line });
                        pending_line = false;
                    }
                }
            }
            if let Some(pick) = self.menu((more_r.right(), more_r.bottom() + 4), &overflow_items) {
                self.more_open = false;
                if let Some(j) = pick {
                    chosen = overflow_idx.get(j).copied();
                }
            }
        }
        let mut x = bar.x + PAD;
        for (i, &tool) in items[..shown_end].iter().enumerate() {
            if matches!(tool, Tool::Space) {
                continue;
            }
            let w = width_of(tool);
            let r = Rect::new(x, y, w, BTN);
            let hit = match tool {
                Tool::Icon { icon, name, enabled, on } => self.icon_button(r, icon, name, enabled, on),
                Tool::Text { label, enabled } => self.button(r, label, enabled),
                Tool::Main { label, enabled } => self.main_button_state(r, label, enabled),
                Tool::Line => {
                    self.canvas.fill(Rect::new(x + 6, bar.y + (H - 20) / 2, 1, 20), t.line);
                    false
                }
                Tool::Space => false,
            };
            if hit {
                chosen = Some(i);
            }
            x += w + GAP;
        }
        if self.icon_button(more_r, "more", "More", true, self.more_open) {
            self.more_open = !self.more_open;
        }
        chosen
    }

    /// Picks one of a few views. Returns the newly chosen index.
    pub fn segmented(&mut self, r: Rect, items: &[&str], now: usize) -> Option<usize> {
        if r.is_empty() || items.is_empty() {
            return None;
        }
        let t = self.theme;
        let track = if t.is_light() { t.card } else { t.sidebar };
        self.canvas.round(r, 8, track);
        let inner = r.inset(2);
        if inner.is_empty() {
            return None;
        }
        let n = items.len() as i32;
        let mut chosen = None;
        for (i, label) in items.iter().enumerate() {
            let x0 = inner.x + inner.w * i as i32 / n;
            let x1 = inner.x + inner.w * (i as i32 + 1) / n;
            let seg = Rect::new(x0, inner.y, x1 - x0, inner.h);
            let over = self.is_over(seg);
            if i == now {
                let pill = if t.is_light() { t.raised } else { t.card };
                self.canvas.shadow(seg, 6, 3, 28);
                self.canvas.round(seg, 6, pill);
                if t.is_light() {
                    self.canvas.outline(seg, 6, t.line);
                }
                let font = if Font::Strong.width(label) + 12 <= seg.w { Font::Strong } else { Font::Ui };
                self.canvas.centered(seg, label, font, t.text);
            } else {
                if i > 0 && i - 1 != now && !over {
                    self.canvas.fill(Rect::new(seg.x, seg.y + 6, 1, (seg.h - 12).max(0)), t.line);
                }
                if over {
                    self.canvas.round(seg, 6, if self.mouse_down { t.pressed } else { t.hover });
                }
                self.canvas.centered(seg, label, Font::Ui, if over { t.text } else { t.muted });
            }
            if i != now && self.pressed(seg).is_some() {
                chosen = Some(i);
            }
        }
        chosen
    }

    /// Focuses or clears focus on the [`Ui::search`] field at `r`.
    pub fn focus_search(&mut self, r: Option<Rect>) {
        self.search_focus = r;
    }

    pub fn is_search_focused(&self, r: Rect) -> bool {
        self.search_focus == Some(r)
    }

    /// A rounded search field with a magnifier icon and a clear button. Returns `true` when
    /// the query changed or Enter was pressed.
    pub fn search(&mut self, r: Rect, field: &mut Field, hint: &str) -> bool {
        if r.is_empty() {
            return false;
        }
        let t = self.theme;
        let radius = r.h / 2;
        let clear_r = Rect::new(r.right() - r.h + 2, r.y + 2, (r.h - 4).max(0), (r.h - 4).max(0));
        let has_text = !field.text.is_empty();
        let mut changed = false;
        if let Event::Down { x, y, .. } = self.event {
            if has_text && clear_r.contains(x, y) {
                field.text.clear();
                field.cursor = 0;
                field.replace = false;
                self.search_focus = Some(r);
                self.event = Event::None;
                changed = true;
            } else if r.contains(x, y) {
                self.search_focus = Some(r);
            } else if self.search_focus == Some(r) {
                self.search_focus = None;
            }
        }
        let active = self.search_focus == Some(r);
        if active {
            if let Some(k) = self.key() {
                let before = field.text.clone();
                match (k.code, k.shortcut()) {
                    (key::ENTER, _) => changed = true,
                    (key::ESC, _) => {
                        if has_text {
                            field.text.clear();
                            field.cursor = 0;
                            field.replace = false;
                            changed = true;
                        } else {
                            self.search_focus = None;
                        }
                    }
                    (_, Some(b'v')) => {
                        let text = windows::paste().unwrap_or_default();
                        field.insert(text.lines().next().unwrap_or(""));
                    }
                    (_, Some(b'a')) => field.select_all(),
                    (_, Some(c @ (b'c' | b'x'))) => {
                        if field.replace && !field.secret && windows::copy(&field.text) && c == b'x' {
                            field.insert("");
                        }
                    }
                    _ => field.key(k),
                }
                if field.text != before {
                    changed = true;
                }
            }
        }
        let over = self.is_over(r);
        let fill = if over && !active { t.hover } else { t.card };
        self.canvas.round(r, radius, fill);
        if active {
            self.canvas.outline(r.inset(-1), radius + 1, mix(t.accent, t.window, 140));
            self.canvas.outline(r, radius, t.accent);
        }
        let icon_s = (r.h - 14).clamp(12, 16);
        let icon_r = Rect::new(r.x + 10, r.y + (r.h - icon_s) / 2, icon_s, icon_s);
        self.canvas.symbol(icon_r, "search", t.muted, t.muted);
        let text_left = icon_r.right() + 6;
        let text_right = if !field.text.is_empty() { clear_r.x - 2 } else { r.right() - 10 };
        let inner = Rect::new(text_left, r.y, (text_right - text_left).max(0), r.h);
        self.cursor(inner.intersect(self.canvas.clip()), Cursor::Text);
        self.typing.0 |= active;
        if field.text.is_empty() {
            self.canvas.label(inner, hint, Font::Ui, t.muted);
        }
        let text = field.shown();
        let cur = clamp_boundary(&text, field.cursor);
        let before = Font::Ui.width(&text[..cur]);
        let left = inner.x - (before - inner.w + 4).max(0);
        let y = r.y + (r.h - Font::Ui.height()) / 2;
        let clip = self.canvas.clip();
        self.canvas.set_clip(inner.intersect(clip));
        if field.replace && !text.is_empty() {
            self.canvas.fill(Rect::new(left, y, Font::Ui.width(&text), Font::Ui.height()), t.selection);
        }
        self.canvas.text(left, y, &text, Font::Ui, t.text);
        if active {
            self.canvas.fill(Rect::new(left + before, y, 2, Font::Ui.height()), t.accent);
        }
        self.canvas.set_clip(clip);
        if !field.text.is_empty() {
            let c_over = self.is_over(clear_r);
            if c_over {
                self.set_tip(clear_r, "Clear");
                self.canvas.circle(clear_r.x + clear_r.w / 2, clear_r.y + clear_r.h / 2, (clear_r.h / 2 - 3).max(4), if self.mouse_down { t.pressed } else { t.hover });
            }
            let cs = 12;
            self.canvas.symbol(Rect::new(clear_r.x + (clear_r.w - cs) / 2, clear_r.y + (clear_r.h - cs) / 2, cs, cs), "close", t.muted, t.muted);
        }
        changed
    }

    /// Ground of a list row, with hover and selection.
    pub fn row(&mut self, r: Rect, selected: bool) {
        if r.is_empty() {
            return;
        }
        let t = self.theme;
        let over = self.is_over(r);
        let bg = if selected {
            Some(if over && self.mouse_down { mix(t.selection, t.pressed, 160) } else { t.selection })
        } else if over {
            Some(if self.mouse_down { t.pressed } else { t.hover })
        } else {
            None
        };
        if let Some(bg) = bg {
            let pill = Rect::new(r.x + 4, r.y + 1, (r.w - 8).max(0), (r.h - 2).max(0));
            self.canvas.round(pill, 8, bg);
        }
    }

    /// Empty state: large quiet icon, short title, one sentence and an optional action button.
    /// Returns `true` when the button was pressed.
    pub fn empty(&mut self, area: Rect, icon: &str, title: &str, text: &str, action: Option<&str>) -> bool {
        if area.is_empty() {
            return false;
        }
        let t = self.theme;
        let compact = area.w < 320 || area.h < 220;
        let icon_s = if compact { 36 } else { 48 };
        let title_font = if compact { Font::Strong } else { Font::Title };
        let room = (area.w - 32).clamp(80, 380);
        let mut body_lines = wrap_text(text, room, Font::Ui);
        body_lines.truncate(3);
        let body_h = body_lines.len() as i32 * Font::Ui.height();
        let btn_h = if action.is_some() { 34 } else { 0 };
        let btn_gap = if action.is_some() { 16 } else { 0 };
        let total_h = icon_s + 12 + title_font.height() + 4 + body_h + btn_gap + btn_h;
        let mut y = area.y + ((area.h - total_h) / 2).max(8);
        let quiet = mix(t.muted, t.window, 150);
        self.canvas.symbol(Rect::new(area.x + (area.w - icon_s) / 2, y, icon_s, icon_s), icon, quiet, quiet);
        y += icon_s + 12;
        self.canvas.centered(Rect::new(area.x + 12, y, (area.w - 24).max(0), title_font.height()), title, title_font, t.text);
        y += title_font.height() + 4;
        for line in body_lines {
            self.canvas.centered(Rect::new(area.x + 12, y, (area.w - 24).max(0), Font::Ui.height()), line, Font::Ui, t.muted);
            y += Font::Ui.height();
        }
        if let Some(label) = action {
            y += btn_gap;
            let w = (Font::Ui.width(label) + 32).clamp(96, (area.w - 24).max(96));
            let btn = Rect::new(area.x + (area.w - w) / 2, y, w, btn_h);
            return self.main_button(btn, label, t.button);
        }
        false
    }

    /// A rounded raised menu anchored at `at`, supporting Escape, outside click and keyboard.
    /// Returns `Some(None)` when closed without a choice, or `Some(Some(i))` when chosen.
    pub fn menu(&mut self, at: (i32, i32), items: &[MenuItem<'_>]) -> Option<Option<usize>> {
        if items.is_empty() {
            return Some(None);
        }
        if self.menu_key != at {
            self.menu_key = at;
            self.menu_cursor = None;
        }
        let icon_room = if items.iter().any(|it| it.icon.is_some()) { 26 } else { 0 };
        let check_room = if items.iter().any(|it| it.checked) { 20 } else { 0 };
        let max_label = items.iter().map(|it| Font::Ui.width(it.label)).max().unwrap_or(0);
        let w = (max_label + icon_room + check_room + 30).clamp(120, (self.area.w - 8).max(80));
        let h = 10 + items.iter().enumerate().fold(0, |acc, (i, it)| {
            acc + if it.line && i > 0 { 9 } else { 0 } + 30
        });
        let x = if at.0 + w > self.area.right() - 4 { at.0 - w } else { at.0 };
        let y = if at.1 + h > self.area.bottom() - 4 { at.1 - h } else { at.1 };
        let max_x = (self.area.right() - w - 4).max(self.area.x + 4);
        let max_y = (self.area.bottom() - h - 4).max(self.area.y + 4);
        let rect = Rect::new(x.clamp(self.area.x + 4, max_x), y.clamp(self.area.y + 4, max_y), w, h);

        let step = |cur: Option<usize>, dir: isize| -> Option<usize> {
            let n = items.len();
            let mut idx = cur.map_or(if dir > 0 { n - 1 } else { 0 }, |i| i);
            for _ in 0..n {
                idx = (idx as isize + dir).rem_euclid(n as isize) as usize;
                if items[idx].enabled {
                    return Some(idx);
                }
            }
            None
        };
        match self.event {
            Event::Key(k) => {
                self.event = Event::None;
                match k.code {
                    key::ESC => {
                        self.menu_cursor = None;
                        return Some(None);
                    }
                    key::DOWN => self.menu_cursor = step(self.menu_cursor, 1),
                    key::UP => self.menu_cursor = step(self.menu_cursor, -1),
                    key::HOME => self.menu_cursor = items.iter().position(|it| it.enabled),
                    key::END => self.menu_cursor = items.iter().rposition(|it| it.enabled),
                    key::ENTER => {
                        if let Some(i) = self.menu_cursor.filter(|&i| items[i].enabled) {
                            self.menu_cursor = None;
                            return Some(Some(i));
                        }
                    }
                    _ => {}
                }
            }
            Event::Down { x, y, .. } => {
                self.event = Event::None;
                if !rect.contains(x, y) {
                    self.menu_cursor = None;
                    return Some(None);
                }
                let mut iy = rect.y + 5;
                for (i, it) in items.iter().enumerate() {
                    if it.line && i > 0 {
                        iy += 9;
                    }
                    let row = Rect::new(rect.x + 5, iy, (rect.w - 10).max(0), 30);
                    if row.contains(x, y) {
                        if it.enabled {
                            self.menu_cursor = None;
                            return Some(Some(i));
                        }
                        break;
                    }
                    iy += 30;
                }
            }
            _ => {}
        }

        if self.drawing {
            self.deferred_menu = Some(DeferredMenu {
                rect,
                items: items
                    .iter()
                    .map(|it| OwnedMenuItem {
                        label: String::from(it.label),
                        icon: it.icon.map(String::from),
                        enabled: it.enabled,
                        checked: it.checked,
                        line: it.line,
                    })
                    .collect(),
                cursor: self.menu_cursor,
                icon_room,
                check_room,
            });
        }
        None
    }

    /// Fully round switch with a white knob. Returns whether it was pressed.
    pub fn toggle(&mut self, r: Rect, on: bool) -> bool {
        let th = r.h.clamp(18, 24);
        let tw = (th * 7 / 4).min(r.w.max(th));
        let track = Rect::new(r.x + (r.w - tw) / 2, r.y + (r.h - th) / 2, tw, th);
        let over = self.is_over(r);
        self.draw_toggle(track, on, over, over && self.mouse_down);
        self.pressed(r).is_some()
    }

    pub(crate) fn draw_toggle(&mut self, track: Rect, on: bool, over: bool, down: bool) {
        if track.is_empty() {
            return;
        }
        let t = self.theme;
        let radius = track.h / 2;
        if on {
            let left = if down {
                mix(0, t.button, 36)
            } else if over {
                mix(WHITE, t.button, 24)
            } else {
                t.button
            };
            let right = mix(t.accent, left, 96);
            self.canvas.round_across(track, radius, left, right);
        } else {
            let bg = if down {
                t.pressed
            } else if over {
                mix(t.muted, t.border, 70)
            } else {
                t.border
            };
            self.canvas.round(track, radius, bg);
        }
        let knob_r = (radius - 3).max(4);
        let cy = track.y + radius;
        let cx = if on { track.right() - radius } else { track.x + radius };
        let shadow_base = if on { t.button } else { t.border };
        self.canvas.circle(cx, cy + 1, knob_r, mix(0, shadow_base, 55));
        self.canvas.circle(cx, cy, knob_r, WHITE);
    }

    /// Horizontal slider from 0 to 100 with a white knob. Returns whether it was released.
    pub fn slider(&mut self, r: Rect, value: &mut i32, held: &mut bool) -> bool {
        self.fine_slider(r, value, 100, held)
    }

    /// A slider from 0 to `most`, for places in long films.
    pub fn fine_slider(&mut self, r: Rect, value: &mut i32, most: i32, held: &mut bool) -> bool {
        let most = most.max(1);
        *value = (*value).clamp(0, most);
        let t = self.theme;
        let track = Rect::new(r.x + 10, r.y + r.h / 2 - 3, (r.w - 20).max(1), 6);
        let mut done = false;
        let at = match self.event {
            Event::Down { x, y, .. } if r.contains(x, y) => {
                *held = true;
                Some(x)
            }
            Event::Drag { x, .. } if *held => Some(x),
            Event::Up if *held => {
                (*held, done) = (false, true);
                None
            }
            _ => None,
        };
        if let Some(x) = at {
            *value = ((x - track.x) as i64 * most as i64 / track.w as i64).clamp(0, most as i64) as i32;
        }
        let over = self.is_over(r);
        let x = track.x + (track.w as i64 * *value as i64 / most as i64) as i32;
        let cy = r.y + r.h / 2;
        self.canvas.round(track, 3, t.border);
        let full = Rect { w: x - track.x, ..track };
        if full.w >= 6 {
            let right = mix(t.accent, t.button, 96);
            self.canvas.round_across(full, 3, t.button, right);
        }
        if over || *held {
            self.canvas.circle(x, cy, 13, mix(t.accent, t.card, 75));
        }
        self.canvas.circle(x, cy + 1, 10, mix(0, t.border, 65));
        self.canvas.circle(x, cy, 10, WHITE);
        self.canvas.outline(Rect::new(x - 10, cy - 10, 20, 20), 10, t.line);
        done
    }

    /// Buttons in rows, as many as fit. Returns the one pressed. `area` loses the space.
    pub fn toolbar(&mut self, area: &mut Rect, items: &[(&str, bool)]) -> Option<usize> {
        const H: i32 = 30;
        let (mut x, mut y) = (area.x + 10, area.y + 8);
        let mut pressed = None;
        for (i, (label, enabled)) in items.iter().enumerate() {
            let w = Font::Ui.width(label) + 22;
            if x + w > area.right() - 10 && x > area.x + 10 {
                x = area.x + 10;
                y += H + 6;
            }
            if self.button(Rect::new(x, y, w, H), label, *enabled) {
                pressed = Some(i);
            }
            x += w + 6;
        }
        let used = area.cut_top(y + H + 8 - area.y);
        self.canvas.fill(Rect::new(used.x, used.bottom() - 1, used.w, 1), self.theme.line);
        pressed
    }

    /// A row of Safari-style tabs with a button for a new one. `area` loses the space.
    pub fn tabs(&mut self, area: &mut Rect, titles: &[String], now: usize) -> Option<TabAction> {
        const H: i32 = 32;
        const NEW: i32 = 32;
        let t = self.theme;
        let row = area.cut_top(H);
        self.canvas.fill(row, t.sidebar);
        self.canvas.fill(Rect::new(row.x, row.bottom() - 1, row.w, 1), t.line);
        let count = titles.len().max(1) as i32;
        let w = ((row.w - NEW - 8) / count).min(196).max(28);
        let mut action = None;
        let mut prev_plain = false;
        for (i, title) in titles.iter().enumerate() {
            let r = Rect::new(row.x + 4 + i as i32 * w, row.y + 4, (w - 4).max(20), H - 8);
            let is_now = i == now;
            let over = self.is_over(r);
            if is_now {
                self.canvas.shadow(r, 8, 3, 24);
                self.canvas.round(r, 8, t.raised);
                self.canvas.outline(r, 8, t.line);
            } else {
                if prev_plain && !over {
                    self.canvas.fill(Rect::new(r.x - 2, r.y + 5, 1, (r.h - 10).max(0)), t.line);
                }
                if over {
                    self.canvas.round(r, 8, if self.mouse_down { t.pressed } else { t.hover });
                }
            }
            prev_plain = !is_now && !over;
            let color = if is_now || over { t.text } else { t.muted };
            let cross = Rect::new(r.right() - 22, r.y + (r.h - 18) / 2, 18, 18);
            let can_close = titles.len() > 1 && (r.w > 64 || is_now);
            let show_cross = can_close && (is_now || over);
            let room = (r.w - 10 - if can_close { 24 } else { 8 }).max(0);
            self.canvas.label(Rect::new(r.x + 10, r.y, room, r.h), title, Font::Ui, color);
            if show_cross {
                let c_over = self.is_over(cross);
                if c_over {
                    self.set_tip(cross, "Close tab");
                    self.canvas.round(cross, 5, if self.mouse_down { t.pressed } else { t.hover });
                }
                self.canvas.symbol(Rect::new(cross.x + 3, cross.y + 3, 12, 12), "close", t.muted, t.muted);
            }
            if can_close && self.pressed(cross).is_some() {
                action = Some(TabAction::Close(i));
            } else if self.pressed(r).is_some() {
                action = Some(TabAction::Show(i));
            }
        }
        let new_x = (row.x + 6 + titles.len() as i32 * w).min(row.right() - NEW - 2);
        let new = Rect::new(new_x, row.y + 4, NEW - 6, H - 8);
        if self.icon_button(new, "plus", "New tab", true, false) {
            action = Some(TabAction::New);
        }
        match self.key() {
            Some(k) if k.code == key::TAB && k.ctrl() && !titles.is_empty() => {
                let step = if k.shift() { titles.len() - 1 } else { 1 };
                self.event = Event::None;
                Some(TabAction::Show((now + step) % titles.len()))
            }
            _ => action,
        }
    }

    /// Handles keyboard input for a single-line field. Returns `true` on Enter.
    fn field_keys(&mut self, field: &mut Field) -> bool {
        if let Some(k) = self.key() {
            match (k.code, k.shortcut()) {
                (key::ENTER, _) => return true,
                (_, Some(b'v')) => {
                    let text = windows::paste().unwrap_or_default();
                    field.insert(text.lines().next().unwrap_or(""));
                }
                (_, Some(b'a')) => field.select_all(),
                (_, Some(c @ (b'c' | b'x'))) => {
                    if field.replace && !field.secret && windows::copy(&field.text) && c == b'x' {
                        field.insert("");
                    }
                }
                _ => field.key(k),
            }
        }
        false
    }

    /// Draws the text, selection and caret of `field` inside `inner` without a frame.
    fn draw_field_text(&mut self, inner: Rect, field: &Field, active: bool) {
        let t = self.theme;
        let text = field.shown();
        let cur = clamp_boundary(&text, field.cursor);
        let before = Font::Ui.width(&text[..cur]);
        let left = inner.x - (before - inner.w + 4).max(0);
        let y = inner.y + (inner.h - Font::Ui.height()) / 2;
        let clip = self.canvas.clip();
        self.canvas.set_clip(inner.inset(-3).intersect(clip));
        if field.replace && !text.is_empty() {
            let w = Font::Ui.width(&text);
            self.canvas.fill(Rect::new(left, y, w, Font::Ui.height()), t.selection);
        }
        self.canvas.text(left, y, &text, Font::Ui, t.text);
        if active {
            self.canvas.fill(Rect::new(left + before, y, 2, Font::Ui.height()), t.accent);
        }
        self.canvas.set_clip(clip);
    }

    /// An editable single-line field without its own background or outline.
    pub fn field_bare(&mut self, r: Rect, field: &mut Field) -> bool {
        let entered = self.field_keys(field);
        self.cursor(r.intersect(self.canvas.clip()), Cursor::Text);
        self.typing.0 = true;
        self.draw_field_text(r, field, true);
        entered
    }

    /// A field that gets the keyboard. Returns `true` on Enter.
    pub fn field(&mut self, r: Rect, field: &mut Field) -> bool {
        let entered = self.field_keys(field);
        self.draw_field(r, field, true);
        entered
    }

    /// Draws a field; `active` if it gets the keyboard.
    pub fn draw_field(&mut self, r: Rect, field: &Field, active: bool) {
        let t = self.theme;
        let over = self.is_over(r);
        self.cursor(r.intersect(self.canvas.clip()), Cursor::Text);
        self.typing.0 |= active;
        let fill = if over && !active { t.hover } else { t.card };
        self.canvas.round(r, 8, fill);
        if active {
            self.canvas.outline(r.inset(-1), 9, mix(t.accent, t.window, 140));
            self.canvas.outline(r, 8, t.accent);
        }
        self.draw_field_text(r.inset(8), field, active);
    }

    /// Darkens the window and draws a raised card in the middle. Returns the space inside.
    pub fn dialog(&mut self, height: i32, title: &str) -> Rect {
        self.cursors.clear(); // Those are behind it now.
        self.hot_rects.clear();
        self.tip_candidate = None;
        self.tip_shown = false;
        self.tip_due = None;
        self.typing.0 = false;
        let w = (self.area.w - 24).min(440).max(160.min(self.area.w));
        let h = height.min((self.area.h - 16).max(80));
        let r = Rect::new((self.area.w - w) / 2, ((self.area.h - h) / 3).max(8), w, h);
        self.canvas.round_alpha(self.area, 0, 0, 120);
        self.canvas.shadow(r, 12, 22, 95);
        self.canvas.round(r, 12, self.theme.raised);
        self.canvas.outline(r, 12, self.theme.line);
        let mut inside = r.inset(18);
        let top = inside.cut_top(34);
        self.canvas.label(top, title, Font::Title, self.theme.text);
        inside
    }

    /// A question with up to three answers, the last one being the usual choice (Enter).
    /// Escape chooses the first. Returns the number of the answer.
    pub fn ask(&mut self, title: &str, text: &str, answers: &[&str], danger: bool) -> Option<usize> {
        if answers.is_empty() {
            return None;
        }
        let mut inside = self.dialog(150, title);
        let line = inside.cut_top(30);
        self.canvas.label(line, text, Font::Ui, self.theme.muted);
        let row = inside.cut_bottom(34);
        let last = answers.len() - 1;
        let w = 104.min((row.w - 8 * last as i32) / answers.len() as i32);
        let mut chosen = match self.key().map(|k| k.code) {
            Some(key::ENTER) => Some(last),
            Some(key::ESC) => Some(0),
            _ => None,
        };
        for (i, answer) in answers.iter().enumerate() {
            let r = Rect::new(row.right() - (w + 8) * (last - i) as i32 - w, row.y, w, row.h);
            let color = if danger { 0xDC_2626 } else { self.theme.button };
            let pressed = match i == last {
                true => self.main_button(r, answer, color),
                false => self.button(r, answer, true),
            };
            chosen = pressed.then_some(i).or(chosen);
        }
        chosen
    }

    /// Asks for a name. `Some(None)` means cancelled.
    pub fn ask_name(&mut self, title: &str, field: &mut Field, ok: &str) -> Option<Option<String>> {
        let mut inside = self.dialog(158, title);
        let row = inside.cut_bottom(34);
        let entered = self.field(inside.cut_top(34), field);
        let yes = self.main_button(Rect::new(row.right() - 104, row.y, 104, row.h), ok, self.theme.button);
        let no = self.button(Rect::new(row.right() - 216, row.y, 104, row.h), "Cancel", true);
        if no || self.key().is_some_and(|k| k.code == key::ESC) {
            return Some(None);
        }
        ((entered || yes) && !field.text.is_empty()).then(|| Some(field.text.clone()))
    }

    /// Draws where a list is scrolled to.
    pub fn scrollbar(&mut self, r: Rect, first: usize, visible: usize, total: usize) {
        if total > visible && r.h > 0 && visible > 0 {
            let span = total - visible;
            let h = ((r.h as i64 * visible as i64 / total as i64) as i32).clamp(24.min(r.h), r.h);
            let y = r.y + ((r.h - h) as i64 * first.min(span) as i64 / span as i64) as i32;
            let hit = Rect::new(r.right() - 10, r.y, 10, r.h);
            let over = self.is_over(hit);
            let w = if over { 6 } else { 4 };
            let color = if over { self.theme.muted } else { mix(self.theme.muted, self.theme.window, 110) };
            self.canvas.round(Rect::new(r.right() - 2 - w, y, w, h), w / 2, color);
        }
    }
}

fn clamp_boundary(s: &str, mut at: usize) -> usize {
    at = at.min(s.len());
    while at > 0 && !s.is_char_boundary(at) {
        at -= 1;
    }
    at
}

/// One line of editable text.
#[derive(Default)]
pub struct Field {
    pub text: String,
    cursor: usize,
    /// Everything is selected: typing replaces it.
    replace: bool,
    secret: bool,
}

impl Field {
    /// For a password: shows only how long it is.
    pub fn secret() -> Self {
        Self {
            secret: true,
            ..Self::default()
        }
    }

    /// With this in it, and nothing selected.
    pub fn holding(text: &str, secret: bool) -> Self {
        Self { text: text.into(), cursor: text.len(), replace: false, secret }
    }

    /// What is drawn; as many bytes as the text.
    fn shown(&self) -> String {
        if self.secret { "*".repeat(self.text.len()) } else { self.text.clone() }
    }

    pub fn new(text: &str) -> Self {
        Self {
            text: text.into(),
            cursor: text.len(),
            replace: !text.is_empty(),
            secret: false,
        }
    }

    pub fn select_all(&mut self) {
        self.cursor = self.text.len();
        self.replace = !self.text.is_empty();
    }

    fn insert(&mut self, new: &str) {
        if core::mem::take(&mut self.replace) {
            self.text.clear();
            self.cursor = 0;
        }
        self.cursor = clamp_boundary(&self.text, self.cursor);
        self.text.insert_str(self.cursor, new);
        self.cursor += new.len();
    }

    fn key(&mut self, k: Key) {
        self.cursor = clamp_boundary(&self.text, self.cursor);
        let before = self.text[..self.cursor].chars().next_back().map_or(0, char::len_utf8);
        let after = self.text[self.cursor..].chars().next().map_or(0, char::len_utf8);
        match k.code {
            key::BACKSPACE | key::DELETE if self.replace => self.insert(""),
            key::BACKSPACE => {
                self.cursor = self.cursor.saturating_sub(before);
                self.text.drain(self.cursor..self.cursor + before);
            }
            key::DELETE => drop(self.text.drain(self.cursor..self.cursor + after)),
            key::LEFT => self.cursor = self.cursor.saturating_sub(before),
            key::RIGHT => self.cursor = (self.cursor + after).min(self.text.len()),
            key::HOME => self.cursor = 0,
            key::END => self.cursor = self.text.len(),
            _ => {
                if let Some(c) = k.typed() {
                    self.insert(c.encode_utf8(&mut [0; 4]));
                }
                return;
            }
        }
        self.replace = false;
    }
}

/// `1.5 MiB`
pub fn size(bytes: u64) -> String {
    let units = ["bytes", "KiB", "MiB", "GiB"];
    let mut n = bytes.saturating_mul(10);
    let mut unit = 0;
    while n >= 10_240 && unit < 3 {
        n /= 1024;
        unit += 1;
    }
    match (unit, n % 10) {
        (0, _) | (_, 0) => alloc::format!("{} {}", n / 10, units[unit]),
        (_, tenth) => alloc::format!("{}.{} {}", n / 10, tenth, units[unit]),
    }
}

/// The start of a list so that `item` is visible.
pub fn scroll_to(first: usize, visible: usize, item: usize) -> usize {
    first.clamp((item + 1).saturating_sub(visible), item)
}

/// Applies the mouse wheel to the start of a list.
pub fn scroll(ui: &Ui, first: &mut usize, visible: usize, total: usize) {
    let by = match ui.event {
        Event::Wheel(steps) => steps as isize * 3,
        _ => 0,
    };
    *first = first.saturating_add_signed(by).min(total.saturating_sub(visible));
}
