//! Which keyboard is used, what its keys type, and the one on the screen.

use alloc::string::String;
use new_os_hal::keyboard::{Held, Layout, Stroke, Typing, EXTRA, LAYOUTS, LEFT_CTRL, LEFT_SHIFT, RIGHT_ALT};
use vayra_user::gfx::{Canvas, Font, Rect};
use vayra_user::ui::key;
use vayra_user::windows::{ALT, CTRL, SHIFT};
use vayra_user::{settings, time_ms};

use super::{Desktop, BAR, DOUBLE_CLICK_MS, NAVIGATION, DOCK};

pub const TAB: i32 = 15;
pub const S: i32 = 31;
pub const C: i32 = 46;
pub const K: i32 = 37;
pub const L: i32 = 38;
pub const V: i32 = 47;
pub const N: i32 = 49;
pub const SPACE: i32 = 57;
pub const F4: i32 = 62;
pub const SUPER: i32 = 125;
pub const MUTE: i32 = 113;
pub const QUIETER: i32 = 114;
pub const LOUDER: i32 = 115;

#[derive(Default)]
pub struct Keyboard {
    pub held: Held,
    typing: Typing,
    /// Numbers in `LAYOUTS`: the one that is used now, and the other one.
    layout: usize,
    other: Option<usize>,
}

impl Keyboard {
    pub fn load(&mut self) {
        (self.layout, self.other) = (settings::load_keyboard(), settings::load_second_keyboard());
        self.typing = Typing::default();
    }

    pub fn layout(&self) -> &'static Layout {
        &LAYOUTS[self.layout]
    }

    pub fn has_other(&self) -> bool {
        self.other.is_some()
    }

    pub fn change(&mut self) {
        if let Some(other) = &mut self.other {
            core::mem::swap(&mut self.layout, other);
            self.typing = Typing::default();
        }
    }

    /// All of them, beginning with the one that is used now.
    pub fn all(&self) -> impl Iterator<Item = &'static Layout> {
        let first = [Some(self.layout), self.other];
        let others = (0..LAYOUTS.len()).filter(move |i| !first.contains(&Some(*i)));
        first.into_iter().flatten().chain(others).map(|i| &LAYOUTS[i])
    }

    pub fn modifiers(&self) -> i32 {
        let s = self.stroke(0);
        [(s.shift(), SHIFT), (s.ctrl(), CTRL), (s.alt(), ALT)].iter().filter(|m| m.0).map(|m| m.1).sum()
    }

    pub fn stroke(&self, code: i32) -> Stroke {
        self.held.stroke(code)
    }

    /// The text that a key types, and the modifiers for apps: AltGr that has made another
    /// character is not Alt.
    pub fn types(&mut self, code: i32) -> (String, i32) {
        let (text, by_alt_gr) = self.typing.stroke(&LAYOUTS[self.layout], self.held.stroke(code));
        (text, self.modifiers() & if by_alt_gr { !ALT } else { !0 })
    }
}

// --- On the screen ---

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Does {
    /// The key with this code.
    Key(i32),
    Shift,
    Ctrl,
    AltGr,
    /// Changes to the other keyboard.
    Other,
    Hide,
}

/// A key that counts for the next one.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum Sticky {
    #[default]
    Off,
    Once,
    /// After a second press soon after the first.
    Locked,
}

impl Sticky {
    fn press(&mut self, again: bool) {
        *self = match self {
            Self::Off => Self::Once,
            Self::Once if again => Self::Locked,
            _ => Self::Off,
        };
    }

    fn used(&mut self) {
        if *self == Self::Once {
            *self = Self::Off;
        }
    }
}

#[derive(Default)]
pub struct ScreenKeyboard {
    pub shown: bool,
    /// The user wants it, or does not, whatever is typed into.
    pub always: bool,
    pub hidden: bool,
    /// The last thing that was used is the mouse or a finger, not a real keyboard.
    pub by_touch: bool,
    shift: Sticky,
    ctrl: Sticky,
    alt_gr: Sticky,
    /// The one that is pressed, and when it does the same again.
    pressed: Option<(Does, u64)>,
    last: Option<(Does, u64)>,
}

impl ScreenKeyboard {
    /// Until a real key is used, there may be none.
    pub fn new() -> Self {
        Self { by_touch: true, ..Self::default() }
    }
}

const ROWS: i32 = 5;
const ROW: i32 = 46;
/// Width of a row: 13 keys of two halves.
const HALVES: i32 = 26;
const WIDEST: i32 = 860;
const REPEAT_AFTER_MS: u64 = 450;
const REPEAT_MS: u64 = 60;

/// What is in a row, and how many halves wide.
fn row(i: i32, has_other: bool) -> impl Iterator<Item = (Does, i32)> {
    let keys = |codes: core::ops::RangeInclusive<i32>| codes.map(|c| (Does::Key(c), 2));
    let (before, codes, after): (&[(Does, i32)], _, &[(Does, i32)]) = match i {
        0 => (&[(Does::Key(41), 2)], 2..=13, &[]),
        1 => (&[], 16..=27, &[(Does::Key(key::BACKSPACE), 2)]),
        2 => (&[], 30..=40, &[(Does::Key(43), 2), (Does::Key(key::ENTER), 2)]),
        3 => (&[(Does::Shift, 2), (Does::Key(EXTRA), 2)], 44..=53, &[(Does::Hide, 2)]),
        _ => (
            match has_other {
                true => &[(Does::Ctrl, 3), (Does::AltGr, 3), (Does::Other, 3), (Does::Key(SPACE), 6)],
                false => &[(Does::Ctrl, 3), (Does::AltGr, 3), (Does::Key(SPACE), 9)],
            },
            1..=0,
            &[
                (Does::Key(TAB), 3),
                (Does::Key(key::LEFT), 2),
                (Does::Key(key::UP), 2),
                (Does::Key(key::DOWN), 2),
                (Does::Key(key::RIGHT), 2),
            ],
        ),
    };
    before.iter().copied().chain(keys(codes)).chain(after.iter().copied())
}

impl Desktop {
    /// Where it is, or would be.
    pub fn keys_area(&self) -> Rect {
        let s = self.screen.area;
        let below = match (self.lock.is_some() || self.is_full(), self.phone) {
            (true, _) => 0,
            (_, true) => NAVIGATION,
            _ => DOCK,
        };
        let h = (ROWS * ROW + 8).min(s.h - BAR - below);
        Rect::new(0, s.h - below - h, s.w, h)
    }

    /// The keys, each with its place.
    fn screen_keys(&self) -> impl Iterator<Item = (Does, Rect)> {
        let area = self.keys_area();
        let w = (area.w - 6).min(WIDEST);
        let left = (area.w - w) / 2;
        let has_other = self.keyboard.has_other();
        (0..ROWS).flat_map(move |i| {
            let mut at = 0;
            row(i, has_other).map(move |(does, halves)| {
                let from = left + at * w / HALVES;
                at += halves;
                let to = left + at * w / HALVES;
                (does, Rect::new(from, area.y + 4 + i * ROW, to - from, ROW))
            })
        })
    }

    /// Shows or hides it if that has to change.
    pub fn update_keys(&mut self) {
        let is_typing = match self.lock {
            Some(_) => true,
            None => {
                self.top().is_some_and(|w| w.typing)
                    && self.launcher.is_none()
                    && self.panel.open.is_none()
                    && !self.control.open
                    && !self.menu.open
            }
        };
        let k = &mut self.keys;
        let shown = k.always || self.phone && k.by_touch && !k.hidden && is_typing;
        if shown == k.shown {
            return;
        }
        *k = ScreenKeyboard { shown, always: k.always, hidden: k.hidden, by_touch: k.by_touch, ..ScreenKeyboard::default() };
        self.screen.add_damage(self.screen.area);
        // Those that fill the screen make room for it.
        for i in 0..self.windows.len() {
            if self.windows[i].full {
                self.set_frame(i, self.full_area());
            } else if self.phone || self.windows[i].maximized {
                self.set_frame(i, self.work_area());
            }
        }
    }

    /// For a window without anything around it.
    pub fn full_area(&self) -> Rect {
        let s = self.screen.area;
        Rect::new(0, 0, s.w, if self.keys.shown { self.keys_area().y } else { s.h })
    }

    /// `true` if it was for the keyboard on the screen.
    pub fn keys_press(&mut self, x: i32, y: i32) -> bool {
        if !self.keys.shown || !self.keys_area().contains(x, y) {
            return false;
        }
        let found = self.screen_keys().find(|k| k.1.contains(x, y)).map(|k| k.0);
        if let Some(does) = found {
            let now = time_ms();
            let again = self.keys.last.is_some_and(|(last, at)| last == does && now - at <= DOUBLE_CLICK_MS);
            self.keys.last = Some((does, now));
            self.keys.pressed = Some((does, now + REPEAT_AFTER_MS));
            self.does(does, again);
        }
        self.screen.add_damage(self.keys_area());
        true
    }

    pub fn keys_release(&mut self) {
        if self.keys.pressed.take().is_some() {
            self.screen.add_damage(self.keys_area());
        }
    }

    fn does(&mut self, does: Does, again: bool) {
        match does {
            Does::Shift => self.keys.shift.press(again),
            Does::Ctrl => self.keys.ctrl.press(again),
            Does::AltGr => self.keys.alt_gr.press(again),
            Does::Other => self.change_keyboard(),
            Does::Hide => (self.keys.always, self.keys.hidden) = (false, true),
            Does::Key(code) => {
                let k = &self.keys;
                let with = [(k.shift, LEFT_SHIFT), (k.ctrl, LEFT_CTRL), (k.alt_gr, RIGHT_ALT)];
                let with = with.map(|(sticky, code)| (sticky != Sticky::Off).then_some(code));
                for held in with.iter().flatten() {
                    self.keyboard.held.track(*held, true);
                }
                self.key_down(code);
                for held in with.iter().flatten() {
                    self.keyboard.held.track(*held, false);
                }
                let k = &mut self.keys;
                [&mut k.shift, &mut k.ctrl, &mut k.alt_gr].into_iter().for_each(Sticky::used);
            }
        }
    }

    pub fn change_keyboard(&mut self) {
        self.keyboard.change();
        self.damage_bar();
        if self.keys.shown {
            self.screen.add_damage(self.keys_area());
        }
    }

    /// When a key that is held does the same again.
    pub fn keys_repeat_at(&self) -> Option<u64> {
        let (does, at) = self.keys.pressed?;
        let repeats = [key::BACKSPACE, key::LEFT, key::RIGHT, key::UP, key::DOWN, SPACE].map(Does::Key);
        (self.keys.shown && repeats.contains(&does)).then_some(at)
    }

    pub fn repeat_key(&mut self, now: u64) {
        if self.keys_repeat_at().is_some_and(|at| at <= now) {
            let Some((does, _)) = self.keys.pressed else { return };
            self.keys.pressed = Some((does, now + REPEAT_MS));
            self.does(does, false);
        }
    }

    /// The sign of the keyboard in the bar, if there are two.
    pub fn keyboard_chip(&self) -> Option<Rect> {
        let right = self.bar_left_icon_edge();
        self.keyboard.has_other().then(|| Rect::new(right - 38, 4, 34, BAR - 8))
    }
}

pub fn paint_sign(d: &Desktop, c: &mut Canvas) {
    if let Some(r) = d.keyboard_chip() {
        c.outline(r, 8, d.theme.border);
        c.centered(r, d.keyboard.layout().sign, Font::Ui, d.theme.text);
    }
}

pub fn paint(d: &Desktop, c: &mut Canvas) {
    if !d.keys.shown {
        return;
    }
    let t = d.theme;
    let area = d.keys_area();
    c.fill(area, t.bar);
    c.fill(Rect::new(area.x, area.y, area.w, 1), t.border);
    let (k, layout) = (&d.keys, d.keyboard.layout());
    let held = |s: Sticky| match s {
        Sticky::Off => t.card,
        Sticky::Once => t.accent_soft,
        Sticky::Locked => t.accent,
    };
    for (does, r) in d.screen_keys() {
        let r = Rect::new(r.x + 2, r.y + 2, r.w - 4, r.h - 4);
        let is_pressed = k.pressed.is_some_and(|p| p.0 == does);
        let text: String;
        let mut color = t.card;
        match does {
            Does::Shift => (text, color) = ("\u{21e7}".into(), held(k.shift)),
            Does::Ctrl => (text, color) = ("Ctrl".into(), held(k.ctrl)),
            Does::AltGr => (text, color) = ("Alt".into(), held(k.alt_gr)),
            Does::Other => text = layout.sign.into(),
            Does::Hide => text = "\u{25be}".into(),
            Does::Key(key::BACKSPACE) => text = "\u{232b}".into(),
            Does::Key(key::ENTER) => text = "\u{21b5}".into(),
            Does::Key(key::LEFT) => text = "\u{2190}".into(),
            Does::Key(key::UP) => text = "\u{2191}".into(),
            Does::Key(key::DOWN) => text = "\u{2193}".into(),
            Does::Key(key::RIGHT) => text = "\u{2192}".into(),
            Does::Key(TAB) => text = "Tab".into(),
            Does::Key(SPACE) => text = layout.name.into(),
            Does::Key(code) => {
                let mut stroke = Held::default();
                stroke.track(LEFT_SHIFT, k.shift != Sticky::Off);
                stroke.track(RIGHT_ALT, k.alt_gr != Sticky::Off);
                text = layout.shown(stroke.stroke(code));
            }
        }
        let is_letter = matches!(does, Does::Key(2..=13 | 16..=27 | 30..=41 | 43..=53 | EXTRA | SPACE));
        c.round(r, 7, if is_pressed { t.accent_soft } else if is_letter { t.card } else { color });
        c.outline(r, 7, t.border);
        c.centered(r, &text, Font::Ui, if does == Does::Key(SPACE) { t.muted } else { t.text });
    }
}
