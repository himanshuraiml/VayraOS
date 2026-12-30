//! Pages of settings: a title, and below it cards with rows that belong together.

use alloc::string::String;
use alloc::vec::Vec;

use crate::gfx::theme::{Theme, THEMES};
use crate::gfx::{kit, mix, Font, Rect, WHITE};
use crate::pictures::Picture;
use crate::settings::{self, WALLPAPERS};
use crate::ui::{key, Event, Ui};
use new_os_hal::keyboard::LAYOUTS;

pub const ROW: i32 = 44;
/// The height of the title above the part that scrolls.
const HEAD: i32 = 54;
/// Between the edge of a card and what is in it.
const PAD: i32 = 14;
/// The widest a card gets.
const MOST_W: i32 = 680;
/// How far one step of the mouse wheel goes.
const WHEEL: i32 = 48;
const NOTE_LINE: i32 = 17;

/// Behind the cards, and the cards.
pub fn grounds(t: &Theme) -> (u32, u32) {
    if t.is_light() { (t.card, t.window) } else { (t.window, t.card) }
}

pub struct Page<'a> {
    pub ui: &'a mut Ui,
    /// The part of the window for what scrolls.
    view: Rect,
    scroll: &'a mut i32,
    /// Where the next thing goes.
    next: Rect,
    /// The card, and whether it has a row already.
    card: Rect,
    has_row: bool,
    /// An event for something outside of `view`.
    held: Option<Event>,
    clip: Rect,
}

impl<'a> Page<'a> {
    /// Starts a page in `area`. With `back`, also says whether to go back.
    pub fn new(ui: &'a mut Ui, area: Rect, scroll: &'a mut i32, title: &str, back: bool) -> (Self, bool) {
        let t = ui.theme;
        ui.canvas.fill(area, grounds(t).0);
        let mut view = area;
        let head = view.cut_top(HEAD);
        let side = ((area.w - MOST_W) / 2).max(if area.w < 420 { 14 } else { 24 });
        let mut x = area.x + side;
        let mut is_back = false;
        if back {
            let r = Rect::new(x - 8, head.y + 10, 34, 34);
            is_back = ui.icon_button(r, "chevron-left", "Back", true, false)
                || ui.key().is_some_and(|k| k.code == key::ESC);
            x += 30;
        }
        let room = Rect::new(x, head.y + 6, head.right() - x - side, head.h - 6);
        ui.canvas.label(room, title, Font::Title, t.text);
        let held = match ui.event {
            Event::Down { x, y, .. } if !view.contains(x, y) => Some(ui.hold_event()),
            _ => None,
        };
        *scroll += match ui.event {
            Event::Wheel(steps) => steps * WHEEL,
            Event::Key(k) if k.code == key::PAGE_DOWN => view.h - WHEEL,
            Event::Key(k) if k.code == key::PAGE_UP => WHEEL - view.h,
            _ => 0,
        };
        *scroll = (*scroll).max(0); // The other end is known in `end`.
        let clip = ui.canvas.clip();
        ui.canvas.set_clip(view.intersect(clip));
        let next = Rect::new(area.x + side, view.y + 4 - *scroll, area.w - 2 * side, 0);
        (Self { ui, view, scroll, next, card: Rect::default(), has_row: false, held, clip }, is_back)
    }

    /// Must be called when everything is there.
    pub fn end(self) {
        let height = self.next.y + *self.scroll - self.view.y + 20;
        *self.scroll = (*self.scroll).min((height - self.view.h).max(0));
        let track = self.view.inset(3);
        self.ui.scrollbar(track, *self.scroll as usize, self.view.h as usize, height as usize);
        self.ui.canvas.set_clip(self.clip);
        if let Some(held) = self.held {
            self.ui.event = held;
        }
    }

    pub fn theme(&self) -> &'static Theme {
        self.ui.theme
    }

    pub fn width(&self) -> i32 {
        self.next.w
    }

    pub fn space(&mut self, h: i32) {
        self.next.y += h;
    }

    fn take(&mut self, h: i32) -> Rect {
        let r = Rect { h, ..self.next };
        self.next.y += h;
        r
    }

    /// Words above a card.
    pub fn caption(&mut self, text: &str) {
        let r = self.take(28);
        let t = self.theme();
        self.ui.canvas.label(Rect::new(r.x + PAD, r.y, r.w - PAD, r.h), text, Font::Small, t.muted);
    }

    /// Words below a card, in as many lines as needed.
    pub fn note(&mut self, text: &str) {
        self.space(-8);
        let t = self.theme();
        for line in lines_with(text, self.next.w - 2 * PAD, Font::Small) {
            let r = self.take(NOTE_LINE);
            self.ui.canvas.label(Rect::new(r.x + PAD, r.y, r.w - PAD, r.h), line, Font::Small, t.muted);
        }
        self.space(12);
    }

    /// Space for buttons below a card.
    pub fn button_row(&mut self) -> Rect {
        let r = self.take(48);
        Rect::new(r.x, r.y, r.w, 32)
    }

    /// A card of this height, without outline. What is in it is added after this.
    pub fn card(&mut self, h: i32) -> Rect {
        let card = self.take(h);
        self.space(14);
        let t = self.theme();
        self.ui.canvas.round(card, 12, grounds(t).1);
        (self.card, self.has_row) = (card, false);
        card.inset(PAD)
    }

    /// A card for so many rows.
    pub fn group(&mut self, rows: usize) {
        self.card(rows as i32 * ROW);
        self.card.h = 0; // Rows are cut from it.
    }

    /// The next row of the card: what is inside of it, and all of it.
    pub fn row(&mut self) -> (Rect, Rect) {
        self.row_at(0)
    }

    /// Same as [`Self::row`], with the hairline starting `inset` px after the left padding.
    fn row_at(&mut self, inset: i32) -> (Rect, Rect) {
        let whole = Rect::new(self.card.x, self.card.bottom(), self.card.w, ROW);
        if self.has_row {
            let x = whole.x + PAD + inset;
            let w = (whole.right() - PAD - x).max(0);
            self.ui.canvas.fill(Rect::new(x, whole.y, w, 1), self.ui.theme.line);
        }
        self.card.h += ROW;
        self.has_row = true;
        (Rect::new(whole.x + PAD, whole.y, (whole.w - 2 * PAD).max(0), ROW), whole)
    }

    fn hover_row(&mut self, whole: Rect) -> bool {
        let over = self.ui.is_over(whole);
        if over {
            let bg = self.ui.theme.hover;
            self.ui.canvas.round(Rect::new(whole.x + 4, whole.y + 2, (whole.w - 8).max(0), (whole.h - 4).max(0)), 8, bg);
        }
        over
    }

    pub fn value(&mut self, name: &str, value: &str) {
        let (r, _) = self.row();
        self.ui.canvas.label(r, name, Font::Ui, self.ui.theme.text);
        self.at_right(r, name, value);
    }

    fn at_right(&mut self, r: Rect, name: &str, value: &str) {
        let most = (r.w - Font::Ui.width(name) - 12).max(0);
        let w = Font::Ui.width(value).min(most);
        self.ui.canvas.label(Rect::new(r.right() - w, r.y, w, r.h), value, Font::Ui, self.ui.theme.muted);
    }

    /// Leads to another page. `draw` draws the 26 x 26 pixels at the left.
    pub fn link(&mut self, draw: impl FnOnce(&mut Ui, Rect), name: &str, value: &str) -> bool {
        let (r, whole) = self.row_at(38);
        self.hover_row(whole);
        let t = self.theme();
        draw(self.ui, Rect::new(r.x, r.y + (r.h - 26) / 2, 26, 26));
        let chevron = Rect::new(r.right() - 14, r.y + (r.h - 16) / 2, 16, 16);
        self.ui.canvas.symbol(chevron, "chevron-right", t.muted, t.muted);
        let r = Rect::new(r.x + 38, r.y, (r.w - 38).max(0), r.h);
        self.ui.canvas.label(r, name, Font::Ui, t.text);
        self.at_right(Rect { w: (r.w - 20).max(0), ..r }, name, value);
        self.ui.pressed(whole).is_some()
    }

    /// Something to do.
    pub fn action(&mut self, name: &str, is_danger: bool) -> bool {
        let (r, whole) = self.row();
        self.hover_row(whole);
        let t = self.theme();
        let color = if is_danger { if t.is_light() { 0xDC_2626 } else { 0xFB_7185 } } else { t.accent };
        self.ui.canvas.label(r, name, Font::Ui, color);
        self.ui.pressed(whole).is_some()
    }

    /// One of several, with a check mark if it is the one.
    pub fn choice(&mut self, name: &str, about: &str, chosen: bool) -> bool {
        let (r, whole) = self.row_at(30);
        self.hover_row(whole);
        let t = self.theme();
        let check = Rect::new(r.x, r.y + (r.h - 18) / 2, 18, 18);
        if chosen {
            self.ui.canvas.symbol(check, "check", t.accent, t.accent);
        }
        let r = Rect::new(r.x + 30, r.y, (r.w - 30).max(0), r.h);
        self.ui.canvas.label(r, name, Font::Ui, t.text);
        self.at_right(r, name, about);
        self.ui.pressed(whole).is_some() && !chosen
    }

    /// Something that is on or off. Returns whether it was pressed.
    pub fn toggle(&mut self, name: &str, on: bool) -> bool {
        let (r, whole) = self.row();
        let over = self.hover_row(whole);
        let t = self.theme();
        self.ui.canvas.label(Rect { w: (r.w - 52).max(0), ..r }, name, Font::Ui, t.text);
        let track = Rect::new(r.right() - 42, r.y + (r.h - 24) / 2, 42, 24);
        self.ui.draw_toggle(track, on, over, false);
        self.ui.pressed(whole).is_some()
    }

    /// A value with buttons for the one before and the one after it. Returns -1, 0 or 1.
    pub fn stepper(&mut self, name: &str, value: &str, has_less: bool, has_more: bool) -> i32 {
        let (r, _) = self.row();
        self.ui.canvas.label(r, name, Font::Ui, self.ui.theme.text);
        let y = r.y + (r.h - 30) / 2;
        let less = self.ui.button(Rect::new(r.right() - 172, y, 34, 30), "-", has_less);
        let more = self.ui.button(Rect::new(r.right() - 34, y, 34, 30), "+", has_more);
        let middle = Rect::new(r.right() - 134, y, 96, 30);
        self.ui.canvas.centered(middle, value, Font::Ui, self.ui.theme.text);
        more as i32 - less as i32
    }

    /// From 0 to 100. `held` is kept by the caller: whether the knob is being moved.
    /// Returns whether it was let go.
    pub fn slider(&mut self, name: &str, value: &mut i32, held: &mut bool) -> bool {
        let (r, _) = self.row();
        let t = self.theme();
        let name_w = Font::Ui.width(name) + 20;
        self.ui.canvas.label(r, name, Font::Ui, t.text);
        let text = alloc::format!("{value} %");
        let slider_r = Rect::new(r.x + name_w - 10, r.y, (r.w - name_w - 46).max(21), r.h);
        let done = self.ui.slider(slider_r, value, held);
        self.at_right(r, name, &text);
        done
    }

    /// How much of something is used, in percent.
    pub fn meter(&mut self, r: Rect, percent: i32) {
        let t = self.theme();
        let pct = percent.clamp(0, 100);
        self.ui.canvas.round(r, r.h / 2, t.line);
        let full = Rect { w: (r.w * pct / 100).max(r.h).min(r.w), ..r };
        match pct > 90 {
            true => self.ui.canvas.round(full, r.h / 2, 0xF4_3F5E),
            false => self.ui.canvas.round_across(full, r.h / 2, t.button, mix(t.accent, t.button, 96)),
        }
    }
}

/// Settings that are also asked for at the first start.
impl Page<'_> {
    /// The number of a theme, if another one was chosen.
    pub fn themes(&mut self, samples: &mut Samples) -> Option<usize> {
        let t = self.theme();
        let mut to = None;
        let columns = if self.width() < 440 { 2 } else { 4 };
        let inside = self.card(4 / columns * 116 + 16);
        let w = (inside.w + 12) / columns;
        for (i, theme) in THEMES.iter().enumerate() {
            let (x, y) = (i as i32 % columns * w, i as i32 / columns * 116);
            let all = Rect::new(inside.x + x, inside.y + y, w - 12, 108);
            let sample = Rect::new(all.x, all.y, all.w, 76);
            samples.draw(self.ui, sample, settings::wallpaper_of(i));
            // A mini window in the colors of this theme.
            let win_w = (sample.w * 7 / 10).max(40);
            let win_h = 48;
            let window = Rect::new(sample.x + (sample.w - win_w) / 2, sample.y + (sample.h - win_h) / 2 + 2, win_w, win_h);
            let c = &mut self.ui.canvas;
            c.round(window, 6, theme.window);
            let side_w = (window.w / 3).max(16);
            c.fill(Rect::new(window.x + 2, window.y + 12, side_w, window.h - 16), theme.sidebar);
            c.fill(Rect::new(window.x + 2 + side_w, window.y + 12, 1, window.h - 16), theme.line);
            for (d, dot_col) in [0xFF_5F57u32, 0xFE_BC2E, 0x28_C840].into_iter().enumerate() {
                c.circle(window.x + 8 + d as i32 * 6, window.y + 6, 2, dot_col);
            }
            c.round(Rect::new(window.x + side_w + 8, window.y + 18, (window.w - side_w - 16) * 2 / 3, 5), 2, theme.accent);
            c.round(Rect::new(window.x + side_w + 8, window.y + 28, (window.w - side_w - 16).max(4), 4), 2, theme.muted);
            c.round(Rect::new(window.x + side_w + 8, window.y + 36, (window.w - side_w - 22).max(4), 4), 2, theme.line);
            c.outline(window, 6, theme.border);
            let chosen = core::ptr::eq(theme, t);
            let over = self.ui.is_over(all);
            self.ui.canvas.round_corners(sample, 8, grounds(t).1);
            frame_sample(self.ui, sample, chosen);
            if over && !chosen {
                self.ui.canvas.outline(sample.inset(-1), 9, t.border);
            }
            let color = if chosen { t.accent } else { t.text };
            let font = if chosen { Font::Strong } else { Font::Ui };
            self.ui.canvas.centered(Rect::new(all.x, sample.bottom() + 6, all.w, 26), theme.name, font, color);
            if self.ui.pressed(all).is_some() && !chosen {
                to = Some(i);
            }
        }
        to
    }

    /// The number of a keyboard, if another one was chosen.
    pub fn keyboards(&mut self, now: usize) -> Option<usize> {
        self.group(LAYOUTS.len());
        let mut to = None;
        for (i, layout) in LAYOUTS.iter().enumerate() {
            if self.choice(layout.name, layout.about, i == now) {
                to = Some(i);
            }
        }
        to
    }
}

/// Small pictures of the wallpapers, once they were needed.
#[derive(Default)]
pub struct Samples(Vec<Option<Picture>>);

impl Samples {
    pub fn draw(&mut self, ui: &mut Ui, r: Rect, number: usize) {
        if self.0.is_empty() {
            let load = |w: &(&str, &str)| kit::picture(&alloc::format!("small/{}", w.0), 1 << 16);
            self.0 = WALLPAPERS.iter().map(load).collect();
        }
        match &self.0[number] {
            Some(p) => ui.canvas.picture(r, &p.pixels, p.w as i32, p.h as i32),
            None => ui.canvas.fill(r, ui.theme.sidebar),
        }
    }
}

pub fn frame_sample(ui: &mut Ui, r: Rect, chosen: bool) {
    frame_sample_r(ui, r, 8, chosen);
}

pub fn frame_sample_r(ui: &mut Ui, r: Rect, radius: i32, chosen: bool) {
    let t = ui.theme;
    if !chosen {
        return ui.canvas.outline(r, radius, t.line);
    }
    for i in 0..3 {
        ui.canvas.outline(r.inset(-i), radius + i, t.accent);
    }
    let badge = Rect::new(r.right() - 24, r.bottom() - 24, 18, 18);
    ui.canvas.circle(badge.x + 9, badge.y + 9, 9, t.accent);
    ui.canvas.symbol(badge.inset(3), "check", WHITE, WHITE);
}

/// Breaks a text between words.
pub fn lines(text: &str, room: i32) -> Vec<&str> {
    lines_with(text, room, Font::Ui)
}

fn lines_with(text: &str, room: i32, font: Font) -> Vec<&str> {
    let mut out = Vec::new();
    let mut rest = text;
    while !rest.is_empty() {
        let mut end = font.fitting(rest, room.max(1));
        if end < rest.len() {
            end = rest[..end].rfind(' ').filter(|e| *e > 0).unwrap_or(end);
        }
        // Never stops, however narrow it is.
        end = end.max(rest.chars().next().map_or(1, char::len_utf8));
        out.push(rest[..end].trim_end());
        rest = rest[end..].trim_start();
    }
    out
}

/// Whether all words of `wanted` begin a word in one of the texts.
pub fn matches(wanted: &str, texts: &[&str]) -> bool {
    let wanted: String = wanted.to_lowercase();
    wanted.split_whitespace().all(|w| {
        texts.iter().any(|t| t.to_lowercase().split(|c: char| !c.is_alphanumeric()).any(|t| t.starts_with(w)))
    })
}
