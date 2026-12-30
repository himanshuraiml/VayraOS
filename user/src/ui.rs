//! The toolkit for apps with a window.
//!
//! An app is one function, [`App::frame`], that both draws and reacts: `ui.button(..)`
//! draws a button and tells whether it was just pressed. The function runs once for
//! every event without drawing, and then once to draw the result.

use alloc::string::String;
use alloc::vec::Vec;

use crate::gfx::theme::{theme, Theme};
use crate::windows::{Cursor, MAX_CURSORS};
use crate::gfx::{Canvas, Font, Rect, WHITE};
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
    /// The same for [`Ui::follow_mouse`].
    follows: (bool, bool),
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
            let wait = match ui.wake_at {
                _ if i > 0 => Wait::Never,
                Some(at) => Wait::Ms(at.saturating_sub(now)),
                None => Wait::Forever,
            };
            let (r, is_extra) = match receive_any(events, extra.unwrap_or(events), &mut buf, wait) {
                Ok(r) => r,
                Err(SysError::TimedOut) => {
                    if ui.wake_at.is_some_and(|at| at <= now) || i == 0 {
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

impl Ui {
    /// Returns whether the size changed.
    fn handle(&mut self, app: &mut impl App, m: &[u8], cap: Option<Cap>, server: Cap) -> Result<bool, SysError> {
        let ([a, b, c, d, modifiers], _) = decode::<5>(m);
        match m.first().copied().unwrap_or(0) {
            event::RESIZE => {
                self.theme = theme(c as usize);
                self.full = d != 0;
                let area = Rect::new(0, 0, a, b);
                return Ok(core::mem::replace(&mut self.area, area) != area);
            }
            event::THEME => self.theme = theme(a as usize),
            event::KEY => {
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
                    self.unchanged = !app.moved(self, (b >= 0 && c >= 0).then_some((b, c)));
                    return Ok(false);
                }
                let event = match a {
                    event::MOUSE_DOWN => Event::Down {
                        x: b,
                        y: c,
                        clicks: d,
                    },
                    event::MOUSE_DRAG => Event::Drag { x: b, y: c },
                    event::MOUSE_WHEEL => Event::Wheel(c),
                    _ => Event::Up,
                };
                self.react(app, event);
            }
            event::FOCUS => {
                self.sleep_after_ms = b.max(1) as u64 * 1000;
                if a != 0 {
                    self.react(app, Event::Focus);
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

    /// Runs the app for an event, without drawing.
    fn react(&mut self, app: &mut impl App, event: Event) {
        let clip = self.canvas.set_clip(Rect::default());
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
        app.frame(self);
        if self.follows.0 != self.follows.1 {
            if let Some(server) = env::windows() {
                let _ = server.send(&encode(request::FOLLOW, &[self.follows.0 as i32], &[]));
            }
            self.follows.1 = self.follows.0;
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
        self.canvas.round(r, 7, t.card);
        self.canvas.outline(r, 7, t.border);
        let color = if enabled { t.text } else { t.border };
        self.canvas.centered(r, label, Font::Ui, color);
        enabled && self.pressed(r).is_some()
    }

    /// The button that is meant to be used.
    pub fn main_button(&mut self, r: Rect, label: &str, color: u32) -> bool {
        self.canvas.round(r, 7, color);
        self.canvas.centered(r, label, Font::Ui, WHITE);
        self.pressed(r).is_some()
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
        self.canvas.fill(Rect::new(used.x, used.bottom() - 1, used.w, 1), self.theme.border);
        pressed
    }

    /// A row of tabs with a button for a new one. `area` loses the space.
    pub fn tabs(&mut self, area: &mut Rect, titles: &[String], now: usize) -> Option<TabAction> {
        const H: i32 = 32;
        const NEW: i32 = 34;
        let t = self.theme;
        let row = area.cut_top(H);
        self.canvas.fill(row, t.sidebar);
        self.canvas.fill(Rect::new(row.x, row.bottom() - 1, row.w, 1), t.border);
        let w = ((row.w - NEW - 6) / titles.len().max(1) as i32).min(190);
        let mut action = None;
        for (i, title) in titles.iter().enumerate() {
            let r = Rect::new(row.x + 4 + i as i32 * w, row.y + 4, w - 3, H - 4);
            if i == now {
                self.canvas.round(Rect::new(r.x, r.y, r.w, r.h + 4), 7, t.window);
                self.canvas.fill(Rect::new(r.x, r.bottom() - 1, r.w, 1), t.window);
            }
            let color = if i == now { t.text } else { t.muted };
            // Its own cross would leave no room for the name.
            let cross = Rect::new(r.right() - 22, r.y + 5, 18, 18);
            let has_cross = titles.len() > 1 && (r.w > 70 || i == now);
            let room = r.w - 10 - if has_cross { 24 } else { 8 };
            self.canvas.label(Rect::new(r.x + 10, r.y, room, r.h), title, Font::Ui, color);
            if has_cross {
                for d in 0..8 {
                    self.canvas.fill(Rect::new(cross.x + 5 + d, cross.y + 5 + d, 2, 1), t.muted);
                    self.canvas.fill(Rect::new(cross.x + 5 + d, cross.y + 12 - d, 2, 1), t.muted);
                }
            }
            if has_cross && self.pressed(cross).is_some() {
                action = Some(TabAction::Close(i));
            } else if self.pressed(r).is_some() {
                action = Some(TabAction::Show(i));
            }
        }
        let new = Rect::new(row.x + 6 + titles.len() as i32 * w, row.y + 4, NEW - 6, H - 8);
        self.canvas.fill(Rect::new(new.x + 8, new.y + 11, 12, 2), t.muted);
        self.canvas.fill(Rect::new(new.x + 13, new.y + 6, 2, 12), t.muted);
        if self.pressed(new).is_some() {
            action = Some(TabAction::New);
        }
        match self.key() {
            Some(k) if k.code == key::TAB && k.ctrl() => {
                let step = if k.shift() { titles.len() - 1 } else { 1 };
                self.event = Event::None;
                Some(TabAction::Show((now + step) % titles.len()))
            }
            _ => action,
        }
    }

    /// A field that gets the keyboard. Returns `true` on Enter.
    pub fn field(&mut self, r: Rect, field: &mut Field) -> bool {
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
        self.draw_field(r, field, true);
        false
    }

    /// Draws a field; `active` if it gets the keyboard.
    pub fn draw_field(&mut self, r: Rect, field: &Field, active: bool) {
        let t = self.theme;
        let text = field.shown();
        self.cursor(r.intersect(self.canvas.clip()), Cursor::Text);
        self.typing.0 |= active;
        self.canvas.round(r, 6, t.sidebar);
        self.canvas.outline(r, 6, if active { t.accent } else { t.border });
        let inner = r.inset(8);
        let before = Font::Ui.width(&text[..field.cursor]);
        let left = inner.x - (before - inner.w + 4).max(0);
        let y = r.y + (r.h - Font::Ui.height()) / 2;
        let clip = self.canvas.clip();
        self.canvas.set_clip(inner.inset(-3).intersect(clip));
        if field.replace {
            let w = Font::Ui.width(&text);
            self.canvas.fill(Rect::new(left, y, w, Font::Ui.height()), t.accent_soft);
        }
        self.canvas.text(left, y, &text, Font::Ui, t.text);
        if active {
            self.canvas.fill(Rect::new(left + before, y, 2, Font::Ui.height()), t.accent);
        }
        self.canvas.set_clip(clip);
    }

    /// Darkens the window and draws a box in the middle. Returns the space inside.
    pub fn dialog(&mut self, height: i32, title: &str) -> Rect {
        self.cursors.clear(); // Those are behind it now.
        self.typing.0 = false;
        let w = (self.area.w - 24).min(440);
        let r = Rect::new((self.area.w - w) / 2, ((self.area.h - height) / 3).max(8), w, height);
        self.canvas.round_alpha(self.area, 0, 0, 120);
        self.canvas.round(r, 12, self.theme.window);
        self.canvas.outline(r, 12, self.theme.border);
        let mut inside = r.inset(18);
        let top = inside.cut_top(34);
        self.canvas.label(top, title, Font::Title, self.theme.text);
        inside
    }

    /// A question with up to three answers, the last one being the usual choice (Enter).
    /// Escape chooses the first. Returns the number of the answer.
    pub fn ask(&mut self, title: &str, text: &str, answers: &[&str], danger: bool) -> Option<usize> {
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
            let color = if danger { 0xDC_2626 } else { 0x25_63EB };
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
        let yes = self.main_button(Rect::new(row.right() - 104, row.y, 104, row.h), ok, 0x25_63EB);
        let no = self.button(Rect::new(row.right() - 216, row.y, 104, row.h), "Cancel", true);
        if no || self.key().is_some_and(|k| k.code == key::ESC) {
            return Some(None);
        }
        ((entered || yes) && !field.text.is_empty()).then(|| Some(field.text.clone()))
    }

    /// Draws where a list is scrolled to.
    pub fn scrollbar(&mut self, r: Rect, first: usize, visible: usize, total: usize) {
        if total > visible {
            let h = (r.h * visible as i32 / total as i32).max(24);
            let y = r.y + (r.h - h) * first as i32 / (total - visible) as i32;
            self.canvas.round(Rect::new(r.right() - 7, y, 5, h), 2, self.theme.border);
        }
    }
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
        self.text.insert_str(self.cursor, new);
        self.cursor += new.len();
    }

    fn key(&mut self, k: Key) {
        let before = self.text[..self.cursor].chars().next_back().map_or(0, char::len_utf8);
        let after = self.text[self.cursor..].chars().next().map_or(0, char::len_utf8);
        match k.code {
            key::BACKSPACE | key::DELETE if self.replace => self.insert(""),
            key::BACKSPACE => {
                self.cursor -= before;
                self.text.drain(self.cursor..self.cursor + before);
            }
            key::DELETE => drop(self.text.drain(self.cursor..self.cursor + after)),
            key::LEFT => self.cursor -= before,
            key::RIGHT => self.cursor += after,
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
    let mut n = bytes * 10;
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
