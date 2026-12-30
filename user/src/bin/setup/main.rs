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
use new_os_hal::keyboard::LAYOUTS;
use vayra_user::files::DiskState;
use vayra_user::form::{self, Samples};
use vayra_user::gfx::theme::THEMES;
use vayra_user::gfx::{mix, Font, Rect, WHITE};
use vayra_user::settings::{self, Name};
use vayra_user::trees::Outcome;
use vayra_user::ui::{self, key, App, Event, Field, Ui};
use vayra_user::windows::{app, encode, request};
use vayra_user::*;

entry!(main);

const COL_W: i32 = 440;
const HEAD_H: i32 = 48;
const FOOT_H: i32 = 68;
const CARD_PAD: i32 = 14;
const ROW_H: i32 = 44;
const WHEEL: i32 = 48;
const RED: u32 = 0xDC_2626;
const GREEN: u32 = 0x05_9669;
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
    /// What to bring into view: how far it is below the top of the column.
    show: Option<i32>,
    message: String,
    /// On Welcome: true = Try VayraOS, false = Install VayraOS.
    try_mode: bool,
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
    net_connected: bool,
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
        try_mode: false,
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
        net_connected: false,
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

fn danger_text(t: &gfx::theme::Theme) -> u32 {
    if t.is_light() { 0xDC_2626 } else { 0xFB_7185 }
}

fn password_strength(pw: &str) -> (&'static str, i32, u32) {
    let chars = pw.chars().count();
    let has_upper = pw.chars().any(|c| c.is_ascii_uppercase());
    let has_lower = pw.chars().any(|c| c.is_ascii_lowercase());
    let has_digit = pw.chars().any(|c| c.is_ascii_digit());
    let has_other = pw.chars().any(|c| !c.is_ascii_alphanumeric());
    let classes = has_upper as u8 + has_lower as u8 + has_digit as u8 + has_other as u8;
    if chars < MIN_PASSWORD {
        ("Too short", 18, 0xDC_2626)
    } else if chars < 8 || classes <= 1 && chars < 10 {
        ("Weak", 35, 0xD9_7706)
    } else if chars >= 12 && classes >= 2 || chars >= 16 {
        ("Strong", 100, 0x05_9669)
    } else {
        ("Fair", 65, 0x25_63EB)
    }
}

/// Buttons at the bottom. An empty label hides that button.
struct Buttons {
    back: &'static str,
    next: &'static str,
    enabled: bool,
    danger: bool,
}

/// Centered scrollable column of at most 440 px inside the Setup window.
struct Col<'a> {
    ui: &'a mut Ui,
    view: Rect,
    scroll: &'a mut i32,
    x: i32,
    w: i32,
    y: i32,
    clip: Rect,
    held: Option<Event>,
}

impl<'a> Col<'a> {
    fn new(ui: &'a mut Ui, view: Rect, scroll: &'a mut i32) -> Self {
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
        *scroll = (*scroll).max(0);
        let side = 16.min((view.w / 10).max(8));
        let w = (view.w - 2 * side).clamp(120.min(view.w.max(1)), COL_W);
        let x = view.x + (view.w - w) / 2;
        let clip = ui.canvas.clip();
        ui.canvas.set_clip(view.intersect(clip));
        let y = view.y + 8 - *scroll;
        Self { ui, view, scroll, x, w, y, clip, held }
    }

    fn end(self) {
        let height = self.y + *self.scroll - self.view.y + 16;
        *self.scroll = (*self.scroll).min((height - self.view.h).max(0));
        self.ui.scrollbar(self.view.inset(3), *self.scroll as usize, self.view.h as usize, height.max(0) as usize);
        self.ui.canvas.set_clip(self.clip);
        if let Some(held) = self.held {
            self.ui.event = held;
        }
    }

    fn space(&mut self, h: i32) {
        self.y += h;
    }

    fn card_bg(&self) -> u32 {
        form::grounds(self.ui.theme).1
    }

    fn header(&mut self, icon: &str, colors: (u32, u32), title: &str, about: &str) {
        let t = self.ui.theme;
        let tile = Rect::new(self.x + (self.w - 44) / 2, self.y, 44, 44);
        self.ui.canvas.tile(tile, icon, colors);
        self.y += 56;
        let title_r = Rect::new(self.x, self.y, self.w, Font::Title.height());
        self.ui.canvas.centered(title_r, title, Font::Title, t.text);
        self.y += Font::Title.height() + 6;
        for line in form::lines(about, self.w) {
            self.ui.canvas.centered(Rect::new(self.x, self.y, self.w, Font::Ui.height()), line, Font::Ui, t.muted);
            self.y += Font::Ui.height();
        }
        self.y += 18;
    }

    fn badge_header(&mut self, icon: &str, bg: u32, title: &str, about: &str) {
        let t = self.ui.theme;
        let cx = self.x + self.w / 2;
        self.ui.canvas.circle(cx, self.y + 28, 28, bg);
        self.ui.canvas.symbol(Rect::new(cx - 14, self.y + 14, 28, 28), icon, WHITE, WHITE);
        self.y += 68;
        self.ui.canvas.centered(Rect::new(self.x, self.y, self.w, Font::Title.height()), title, Font::Title, t.text);
        self.y += Font::Title.height() + 6;
        for line in form::lines(about, self.w) {
            self.ui.canvas.centered(Rect::new(self.x, self.y, self.w, Font::Ui.height()), line, Font::Ui, t.muted);
            self.y += Font::Ui.height();
        }
        self.y += 20;
    }

    fn caption(&mut self, text: &str) {
        let r = Rect::new(self.x + CARD_PAD, self.y, (self.w - CARD_PAD).max(0), 24);
        self.ui.canvas.label(r, text, Font::Small, self.ui.theme.muted);
        self.y += 24;
    }

    fn note(&mut self, text: &str, color: u32) {
        for line in form::lines(text, (self.w - 2 * CARD_PAD).max(40)) {
            self.ui.canvas.label(Rect::new(self.x + CARD_PAD, self.y, (self.w - 2 * CARD_PAD).max(0), 17), line, Font::Small, color);
            self.y += 17;
        }
        self.y += 12;
    }

    fn card(&mut self, h: i32) -> Rect {
        let r = Rect::new(self.x, self.y, self.w, h);
        self.ui.canvas.round(r, 12, self.card_bg());
        self.y += h + 12;
        r.inset(CARD_PAD)
    }

    fn rows(&mut self, count: usize, row_h: i32) -> Rect {
        let r = Rect::new(self.x, self.y, self.w, count as i32 * row_h);
        self.ui.canvas.round(r, 12, self.card_bg());
        self.y += r.h + 12;
        r
    }

    fn divider(&mut self, card: Rect, row_y: i32, inset: i32) {
        let x = card.x + CARD_PAD + inset;
        let w = (card.right() - CARD_PAD - x).max(0);
        self.ui.canvas.fill(Rect::new(x, row_y, w, 1), self.ui.theme.line);
    }

    fn value_row(&mut self, card: Rect, i: usize, row_h: i32, name: &str, value: &str) {
        let y = card.y + i as i32 * row_h;
        if i > 0 {
            self.divider(card, y, 0);
        }
        let inner = Rect::new(card.x + CARD_PAD, y, (card.w - 2 * CARD_PAD).max(0), row_h);
        let t = self.ui.theme;
        self.ui.canvas.label(inner, name, Font::Ui, t.text);
        let most = (inner.w - Font::Ui.width(name) - 12).max(0);
        let vw = Font::Ui.width(value).min(most);
        self.ui.canvas.label(Rect::new(inner.right() - vw, inner.y, vw, inner.h), value, Font::Ui, t.muted);
    }

    fn choice_row(&mut self, card: Rect, i: usize, row_h: i32, name: &str, about: &str, chosen: bool) -> bool {
        let y = card.y + i as i32 * row_h;
        if i > 0 {
            self.divider(card, y, 28);
        }
        let whole = Rect::new(card.x, y, card.w, row_h);
        self.ui.row(whole, false);
        let inner = Rect::new(card.x + CARD_PAD, y, (card.w - 2 * CARD_PAD).max(0), row_h);
        let t = self.ui.theme;
        if chosen {
            self.ui.canvas.symbol(Rect::new(inner.x, inner.y + (row_h - 16) / 2, 16, 16), "check", t.accent, t.accent);
        }
        let text_r = Rect::new(inner.x + 28, inner.y, (inner.w - 28).max(0), inner.h);
        self.ui.canvas.label(text_r, name, if chosen { Font::Strong } else { Font::Ui }, t.text);
        let most = (text_r.w - Font::Ui.width(name) - 12).max(0);
        let aw = Font::Ui.width(about).min(most);
        self.ui.canvas.label(Rect::new(text_r.right() - aw, text_r.y, aw, text_r.h), about, Font::Small, t.muted);
        self.ui.pressed(whole).is_some() && !chosen
    }

    fn toggle_row(&mut self, card: Rect, i: usize, row_h: i32, name: &str, on: bool) -> bool {
        let y = card.y + i as i32 * row_h;
        if i > 0 {
            self.divider(card, y, 0);
        }
        let whole = Rect::new(card.x, y, card.w, row_h);
        let over = self.ui.is_over(whole);
        if over {
            let bg = self.ui.theme.hover;
            self.ui.canvas.round(Rect::new(whole.x + 4, whole.y + 2, (whole.w - 8).max(0), (whole.h - 4).max(0)), 8, bg);
        }
        let inner = Rect::new(card.x + CARD_PAD, y, (card.w - 2 * CARD_PAD).max(0), row_h);
        self.ui.canvas.label(Rect { w: (inner.w - 52).max(0), ..inner }, name, Font::Ui, self.ui.theme.text);
        let track = Rect::new(inner.right() - 42, inner.y + (row_h - 24) / 2, 42, 24);
        self.ui.toggle(track, on);
        self.ui.pressed(whole).is_some()
    }
}

impl App for Setup {
    fn frame(&mut self, ui: &mut Ui) {
        if ui.event == Event::Tick {
            self.tick(ui);
        }
        let held = self.is_unsure.then(|| ui.hold_event());
        let mut area = ui.area;
        ui.canvas.fill(area, form::grounds(ui.theme).0);
        let head = area.cut_top(HEAD_H.min(area.h / 4));
        let foot = area.cut_bottom(FOOT_H.min(area.h / 3));
        self.head(ui, head);
        let buttons = self.buttons();
        let pressed = foot_buttons(ui, foot, &buttons);

        let step = self.step;
        let mut scroll = self.scroll;
        let mut col = Col::new(ui, area, &mut scroll);
        let mut entered = col.ui.key().is_some_and(|k| k.code == key::ENTER);
        match step {
            Step::Welcome => self.welcome(&mut col),
            Step::Drives => self.drives(&mut col),
            Step::Erase => self.erase(&mut col),
            Step::Working => self.working(&mut col),
            Step::Installed => self.installed(&mut col),
            Step::Failed => self.failed(&mut col),
            Step::Region => self.region(&mut col),
            Step::You => entered &= self.you(&mut col),
            Step::Look => self.look(&mut col),
            Step::Privacy => self.privacy(&mut col),
            Step::Ready => self.ready(&mut col),
        }
        if !self.message.is_empty() {
            let color = col.ui.theme.amber;
            col.note(&self.message, color);
        }
        col.end();
        self.scroll = match self.show.take() {
            Some(y) => (y - area.h / 2).max(0),
            None => scroll,
        };
        match pressed {
            Some(false) => self.back(),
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

/// Fixed Back and Continue positions in every step.
fn foot_buttons(ui: &mut Ui, foot: Rect, b: &Buttons) -> Option<bool> {
    let t = ui.theme;
    ui.canvas.fill(Rect::new(foot.x, foot.y, foot.w, 1), t.line);
    let side = 16.min((foot.w / 10).max(8));
    let w = (foot.w - 2 * side).clamp(120.min(foot.w.max(1)), COL_W);
    let row = Rect::new(foot.x + (foot.w - w) / 2, foot.y + (foot.h - 36) / 2, w, 36);
    let mut pressed = None;
    if !b.back.is_empty() {
        let bw = 120.max(Font::Ui.width(b.back) + 32).min(w / 2 - 4);
        if ui.button(Rect { w: bw.max(48), ..row }, b.back, true) {
            pressed = Some(false);
        }
    }
    if !b.next.is_empty() {
        let nw = 120.max(Font::Ui.width(b.next) + 32).min(w);
        let r = Rect::new(row.right() - nw, row.y, nw, row.h);
        let is_pressed = if b.enabled {
            let color = if b.danger { RED } else { t.button };
            ui.main_button(r, b.next, color)
        } else {
            ui.button(r, b.next, false)
        };
        if is_pressed {
            pressed = Some(true);
        }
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

    fn buttons(&self) -> Buttons {
        let (back, next, enabled, danger) = match self.step {
            Step::Welcome => ("", "Continue", true, false),
            Step::Drives => ("Back", "Continue", self.target.is_some(), false),
            Step::Erase => ("Back", "Erase and install", self.typed.text == WORD, true),
            Step::Working => ("", "", false, false),
            Step::Installed => ("", "Restart", true, false),
            Step::Failed => ("Back", "", false, false),
            Step::Region => ("", "Continue", self.place.is_some(), false),
            Step::You | Step::Look | Step::Privacy => ("Back", "Continue", true, false),
            Step::Ready => ("Back", "Start", true, false),
        };
        Buttons { back, next, enabled, danger }
    }

    fn back(&mut self) {
        match self.step {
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
            Step::Welcome if self.try_mode => ui.quit = true,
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

    /// Quiet centered progress dots.
    fn head(&self, ui: &mut Ui, head: Rect) {
        let t = ui.theme;
        let steps = if INSTALLATION.contains(&self.step) || self.step == Step::Failed { INSTALLATION } else { BASICS };
        let now = steps.iter().position(|s| *s == self.step).unwrap_or(3);
        let spacing = 16;
        let total = (steps.len() as i32 - 1) * spacing;
        let start_x = head.x + (head.w - total) / 2;
        let cy = head.y + head.h / 2;
        for i in 0..steps.len() {
            let x = start_x + i as i32 * spacing;
            let (r, color) = if i == now {
                (5, t.accent)
            } else if i < now {
                (3, mix(t.accent, t.border, 150))
            } else {
                (3, t.border)
            };
            ui.canvas.circle(x, cy, r, color);
        }
    }

    // --- Installation ---

    fn welcome(&mut self, c: &mut Col) {
        match c.ui.key().map(|k| k.code) {
            Some(key::LEFT) => self.try_mode = true,
            Some(key::RIGHT) => self.try_mode = false,
            _ => {}
        }
        let t = c.ui.theme;
        let banner_h = if self.is_there { 54 } else { 0 };
        let stacked = c.w < 380;
        let card_h = if stacked { 96 } else { 154 };
        let cards_h = if stacked { card_h * 2 + 12 } else { card_h };
        let hero_h = 72 + 16 + Font::Huge.height() + 8 + Font::Ui.height() + 24 + banner_h + cards_h;
        let top_gap = ((c.view.h - hero_h) / 2).max(8);
        c.space(top_gap);

        // Logo.
        let logo_s = if c.view.h < 340 { 48 } else { 72 };
        c.ui.canvas.mark(Rect::new(c.x + (c.w - logo_s) / 2, c.y, logo_s, logo_s), t);
        c.space(logo_s + 16);

        // Huge title (widened past 440 when the viewport allows so it fits on one line).
        let title = "Welcome to VayraOS";
        let full_w = (c.view.w - 32).max(c.w);
        let title_font = if Font::Huge.width(title) <= full_w { Font::Huge } else { Font::Title };
        c.ui.canvas.centered(Rect::new(c.view.x + 16, c.y, full_w, title_font.height()), title, title_font, t.text);
        c.space(title_font.height() + 8);

        let sub = if self.is_there {
            "VayraOS is already installed. Take the stick out, or install again."
        } else {
            "Try it from the USB stick or install it onto a drive."
        };
        for line in form::lines(sub, c.w.max(full_w.min(520))) {
            let sw = c.w.max(full_w.min(520));
            let sx = c.view.x + (c.view.w - sw) / 2;
            c.ui.canvas.centered(Rect::new(sx, c.y, sw, Font::Ui.height()), line, Font::Ui, t.muted);
            c.space(Font::Ui.height());
        }
        c.space(22);

        if self.is_there {
            let br = Rect::new(c.x, c.y, c.w, 42);
            c.ui.canvas.round(br, 10, mix(t.amber, c.card_bg(), 40));
            c.ui.canvas.symbol(Rect::new(br.x + 12, br.y + 12, 18, 18), "warning", t.amber, t.amber);
            c.ui.canvas.label(
                Rect::new(br.x + 38, br.y, (br.w - 50).max(0), br.h),
                "Already installed. Installing again erases the drive.",
                Font::Small,
                t.text,
            );
            c.space(54);
        }

        // Two large selectable cards: Try or Install.
        let install_title = if self.is_there { "Install again" } else { "Install VayraOS" };
        let cards = [
            (true, "laptop", (0x22_D3EE, 0x08_91B2), "Try VayraOS", "Look around without changing this computer."),
            (false, "storage", (0x60_A5FA, 0x25_63EB), install_title, "Put VayraOS onto a drive of this computer."),
        ];
        if stacked {
            for (is_try, icon, colors, heading, desc) in cards {
                let r = Rect::new(c.x, c.y, c.w, card_h);
                if self.mode_card(c.ui, r, icon, colors, heading, desc, self.try_mode == is_try, false) {
                    self.try_mode = is_try;
                }
                c.space(card_h + 12);
            }
        } else {
            let gap = 12;
            let cw = (c.w - gap) / 2;
            for (i, (is_try, icon, colors, heading, desc)) in cards.into_iter().enumerate() {
                let r = Rect::new(c.x + i as i32 * (cw + gap), c.y, cw, card_h);
                if self.mode_card(c.ui, r, icon, colors, heading, desc, self.try_mode == is_try, true) {
                    self.try_mode = is_try;
                }
            }
            c.space(card_h + 16);
        }
        c.note("Files that you make while you try it are gone when the computer is turned off. \"Install VayraOS\" at the top of the screen installs it later.", t.muted);
    }

    #[allow(clippy::too_many_arguments)]
    fn mode_card(
        &self,
        ui: &mut Ui,
        r: Rect,
        icon: &str,
        colors: (u32, u32),
        heading: &str,
        desc: &str,
        selected: bool,
        vertical: bool,
    ) -> bool {
        let t = ui.theme;
        let over = ui.is_over(r);
        let bg = if selected {
            t.accent_soft
        } else if over {
            t.hover
        } else {
            form::grounds(t).1
        };
        ui.canvas.round(r, 12, bg);
        if selected {
            ui.canvas.outline(r, 12, t.accent);
            ui.canvas.outline(r.inset(1), 11, t.accent);
            let badge = Rect::new(r.right() - 26, r.y + 10, 16, 16);
            ui.canvas.circle(badge.x + 8, badge.y + 8, 8, t.accent);
            ui.canvas.symbol(badge.inset(3), "check", WHITE, WHITE);
        } else {
            ui.canvas.outline(r, 12, if over { t.border } else { t.line });
        }
        let inner = r.inset(16);
        if vertical {
            ui.canvas.tile(Rect::new(inner.x, inner.y, 40, 40), icon, colors);
            ui.canvas.label(Rect::new(inner.x, inner.y + 52, inner.w, 22), heading, Font::Strong, t.text);
            let mut dy = inner.y + 78;
            for line in form::lines(desc, inner.w).into_iter().take(2) {
                ui.canvas.label(Rect::new(inner.x, dy, inner.w, Font::Small.height()), line, Font::Small, t.muted);
                dy += Font::Small.height() + 2;
            }
        } else {
            ui.canvas.tile(Rect::new(inner.x, inner.y + (inner.h - 40) / 2, 40, 40), icon, colors);
            let tx = inner.x + 52;
            let tw = (inner.right() - tx - 18).max(0);
            ui.canvas.label(Rect::new(tx, inner.y + 4, tw, 22), heading, Font::Strong, t.text);
            let mut dy = inner.y + 28;
            for line in form::lines(desc, tw).into_iter().take(2) {
                ui.canvas.label(Rect::new(tx, dy, tw, Font::Small.height()), line, Font::Small, t.muted);
                dy += Font::Small.height();
            }
        }
        ui.pressed(r).is_some()
    }

    fn drives(&mut self, c: &mut Col) {
        c.header(
            "storage",
            (0x60_A5FA, 0x25_63EB),
            "Choose a drive",
            "VayraOS takes the whole drive. Nothing changes until you confirm.",
        );
        if self.targets.is_empty() {
            let r = c.card(210);
            c.ui.empty(
                r,
                "storage",
                "No drive was found",
                "VayraOS can use SATA drives so far.",
                None,
            );
            let t = c.ui.theme;
            c.note("In many computers the drive is only visible after a change in the settings of the firmware (BIOS): look for \"SATA mode\" and change it from \"RAID\" or \"Intel RST\" to \"AHCI\".", t.muted);
            c.note("Another system on this drive may not start any more after that change.", danger_text(t));
            return;
        }
        let step = match c.ui.key().map(|k| k.code) {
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
        let row_h = 56;
        let card = c.rows(self.targets.len(), row_h);
        for (i, d) in self.targets.iter().enumerate() {
            let y = card.y + i as i32 * row_h;
            if i > 0 {
                c.divider(card, y, 42);
            }
            let whole = Rect::new(card.x, y, card.w, row_h);
            let chosen = self.target == Some(i);
            let fits = d.fits();
            if fits {
                c.ui.row(whole, chosen);
            }
            let t = c.ui.theme;
            let icon_colors = if chosen {
                (0x60_A5FA, 0x25_63EB)
            } else if fits {
                (0x94_A3B8, 0x47_5569)
            } else {
                (t.border, t.border)
            };
            c.ui.canvas.tile(Rect::new(whole.x + CARD_PAD, y + (row_h - 32) / 2, 32, 32), "storage", icon_colors);
            let tx = whole.x + CARD_PAD + 44;
            let size_s = d.size();
            let size_w = Font::Ui.width(&size_s);
            let check_room = if chosen { 26 } else { 0 };
            let name_w = (whole.right() - CARD_PAD - size_w - 12 - check_room - tx).max(0);
            let fg = if fits { t.text } else { t.muted };
            c.ui.canvas.label(Rect::new(tx, y + 9, name_w, 20), &d.name, Font::Strong, fg);
            let sub = if fits { d.contents } else { "Too small for VayraOS" };
            c.ui.canvas.label(Rect::new(tx, y + 29, name_w, 16), sub, Font::Small, t.muted);
            c.ui.canvas.label(
                Rect::new(whole.right() - CARD_PAD - check_room - size_w, y, size_w, row_h),
                &size_s,
                Font::Ui,
                t.muted,
            );
            if chosen {
                c.ui.canvas.symbol(Rect::new(whole.right() - CARD_PAD - 18, y + (row_h - 16) / 2, 16, 16), "check", t.accent, t.accent);
            }
            if fits && c.ui.pressed(whole).is_some() {
                self.target = Some(i);
            }
        }
        c.note(
            "Everything on the chosen drive stays untouched until you confirm on the next step.",
            c.ui.theme.muted,
        );
    }

    fn erase(&mut self, c: &mut Col) {
        let Some(d) = self.target.and_then(|i| self.targets.get(i)) else { return };
        let t = c.ui.theme;
        c.header(
            "warning",
            (0xF8_7171, 0xDC_2626),
            "Erase this drive?",
            "Check the drive carefully before you continue.",
        );
        let card = c.rows(3, ROW_H);
        c.value_row(card, 0, ROW_H, "Drive", &d.name);
        c.value_row(card, 1, ROW_H, "Size", &d.size());
        c.value_row(card, 2, ROW_H, "On it now", d.contents);
        c.note(
            "Everything on this drive will be erased, also other systems and their files. Nobody can bring it back.",
            danger_text(t),
        );
        c.caption(&format!("Type {WORD} to go on"));
        let r = c.card(64);
        c.ui.field(Rect { h: 36, ..r }, &mut self.typed);
        self.typed.text.make_ascii_uppercase();
    }

    fn working(&mut self, c: &mut Col) {
        let Some(job) = &self.job else { return };
        if c.ui.event == Event::None {
            c.ui.wake_in(0);
        }
        c.header(
            "storage",
            (0x60_A5FA, 0x25_63EB),
            "Installing",
            "Leave the computer on, and the stick in it.",
        );
        let t = c.ui.theme;
        let r = c.card(88);
        c.ui.canvas.label(Rect { h: 24, ..r }, job.about(), Font::Strong, t.text);
        let percent = job.percent().clamp(0, 100);
        let text = format!("{percent} %");
        let w = Font::Ui.width(&text);
        c.ui.canvas.label(Rect::new(r.right() - w, r.y, w, 24), &text, Font::Ui, t.muted);
        let track = Rect::new(r.x, r.y + 38, r.w, 12);
        c.ui.canvas.round(track, 6, t.line);
        let fill_w = (track.w * percent / 100).max(12).min(track.w);
        c.ui.canvas.round_across(Rect { w: fill_w, ..track }, 6, t.button, mix(t.accent, t.button, 96));
        c.note("If the power fails, start again from the stick.", t.muted);
    }

    fn installed(&mut self, c: &mut Col) {
        c.space(((c.view.h - 290) / 3).max(8));
        c.badge_header("check", GREEN, "VayraOS is installed", "Take the USB stick out, then choose Restart.");
        let card = c.rows(2, ROW_H);
        c.value_row(card, 0, ROW_H, "Step 1", "Take the USB stick out");
        c.value_row(card, 1, ROW_H, "Step 2", "Choose Restart");
        c.note("After that, VayraOS asks a few questions and is ready.", c.ui.theme.muted);
    }

    fn failed(&mut self, c: &mut Col) {
        c.space(((c.view.h - 240) / 3).max(8));
        c.badge_header("warning", RED, "This did not work", "VayraOS is not on the drive, and it does not start from it.");
        c.note(
            "You can try again, or choose another drive.",
            c.ui.theme.muted,
        );
    }

    // --- The first start ---

    fn keep(&mut self, result: Outcome) {
        self.message = result.err().map_or(String::new(), |e| format!("This is not kept: {e}"));
    }

    fn region(&mut self, c: &mut Col) {
        c.header(
            "globe",
            (0x38_BDF8, 0x1D_4ED8),
            "Where are you?",
            "Choose your keyboard layout and time zone.",
        );
        let count = time::PLACES.len();
        let mut to = match c.ui.key().map(|k| k.code) {
            Some(key::DOWN) => Some(self.place.map_or(0, |i| (i + 1).min(count - 1))),
            Some(key::UP) => Some(self.place.map_or(0, |i| i.saturating_sub(1))),
            _ => None,
        };
        c.caption("Keyboard");
        let kcard = c.rows(LAYOUTS.len(), ROW_H);
        for (i, layout) in LAYOUTS.iter().enumerate() {
            if c.choice_row(kcard, i, ROW_H, layout.name, layout.about, i == self.keyboard) {
                self.keyboard = i;
                self.keep(settings::save_keyboard(i));
                tell_desktop(request::KEYBOARD, i as i32);
            }
        }
        let r = c.card(64);
        let field = Rect { h: 36, ..r };
        if c.ui.key().is_none_or(|k| k.code != key::ENTER) {
            c.ui.field(field, &mut self.try_out);
        } else {
            c.ui.draw_field(field, &self.try_out, true);
        }
        if self.try_out.text.is_empty() {
            let color = c.ui.theme.muted;
            c.ui.canvas.label(Rect::new(field.x + 12, field.y, (field.w - 20).max(0), field.h), "Type here to try it", Font::Ui, color);
        }
        c.caption("Place, for the clock");
        let pcard_top = c.y - c.view.y + *c.scroll;
        let pcard = c.rows(count, ROW_H);
        for (i, (name, offset)) in time::PLACES.iter().enumerate() {
            if c.choice_row(pcard, i, ROW_H, name, &time::zone(*offset), self.place == Some(i)) {
                to = Some(i);
            }
        }
        c.note("Summer time is not added by itself. You can change this later in Settings.", c.ui.theme.muted);
        if let Some(i) = to {
            self.show = Some(pcard_top + i as i32 * ROW_H + ROW_H / 2);
            self.place = Some(i);
            self.keep(settings::save_zone(time::PLACES[i].1));
            tell_desktop(request::ZONE, time::PLACES[i].1);
        }
    }

    /// Returns whether Enter was pressed in the last field.
    fn you(&mut self, c: &mut Col) -> bool {
        c.header(
            "user",
            (0x81_8CF8, 0x4F_46E5),
            "About you",
            "Set your name, device name, and an optional password.",
        );
        let has_password = self.disk.has_password;
        let count = if has_password { 2 } else { 4 };
        let labels = ["Your name", "Device name", "Password", "Password again"];
        let mut to = self.active.min(count - 1);
        self.active = to;
        if let Some(k) = c.ui.key().filter(|k| k.code == key::TAB) {
            to = (to + if k.shift() { count - 1 } else { 1 }) % count;
        }
        if c.ui.key().is_some_and(|k| k.typed().is_some() || k.code == key::BACKSPACE) {
            self.message.clear();
        }
        let mut entered = false;
        let t = c.ui.theme;
        for (first, caption) in [(0, "Names"), (2, "Password")].into_iter().filter(|g| g.0 < count) {
            c.caption(caption);
            let card = c.rows(2, ROW_H);
            for (row_i, i) in (first..first + 2).enumerate() {
                let y = card.y + row_i as i32 * ROW_H;
                if row_i > 0 {
                    c.divider(card, y, 0);
                }
                let inner = Rect::new(card.x + CARD_PAD, y, (card.w - 2 * CARD_PAD).max(0), ROW_H);
                c.ui.canvas.label(Rect::new(inner.x, inner.y, 120, ROW_H), labels[i], Font::Ui, t.text);
                let fw = (inner.w - 124).min(280).max(60);
                let fr = Rect::new(inner.right() - fw, inner.y + 6, fw, 32);
                if c.ui.pressed(fr).is_some() {
                    to = i;
                }
                match i == self.active && to == i {
                    true => entered |= c.ui.field(fr, &mut self.fields[i]),
                    false => c.ui.draw_field(fr, &self.fields[i], i == to),
                }
            }
            if first == 0 {
                c.note("Your other devices see the device name.", t.muted);
            }
        }
        if !has_password {
            let new_pw = &self.fields[2].text;
            let again_pw = &self.fields[3].text;
            if !new_pw.is_empty() {
                let (word, pct, color) = password_strength(new_pw);
                let bar_w = (c.w - 140).clamp(60, 180);
                let track = Rect::new(c.x + CARD_PAD, c.y + 6, bar_w, 6);
                c.ui.canvas.round(track, 3, t.line);
                c.ui.canvas.round(Rect { w: (track.w * pct / 100).max(6).min(track.w), ..track }, 3, color);
                c.ui.canvas.label(Rect::new(track.right() + 10, c.y, 100, 18), word, Font::Small, t.muted);
                c.space(22);
            }
            if !again_pw.is_empty() && again_pw != new_pw {
                c.note("The passwords are different.", t.amber);
            } else if !again_pw.is_empty() && again_pw == new_pw && new_pw.chars().count() >= MIN_PASSWORD {
                c.note("Passwords match.", t.green);
            }
            c.note(
                "Your files are encrypted with the password. It is asked for at every start. Nobody can recover a forgotten one.",
                t.muted,
            );
        }
        let is_last = entered && self.active == count - 1;
        if entered && !is_last {
            to = self.active + 1;
        }
        if to != self.active && to < 2 && c.ui.key().is_some() {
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

    fn look(&mut self, c: &mut Col) {
        c.header(
            "appearance",
            (0x81_8CF8, 0x4F_46E5),
            "Choose a look",
            "Pick a color theme for VayraOS.",
        );
        let t = c.ui.theme;
        let now = THEMES.iter().position(|x| core::ptr::eq(x, t)).unwrap_or(0);
        let by_key = match c.ui.key().map(|k| k.code) {
            Some(key::LEFT) => now.checked_sub(1),
            Some(key::RIGHT) => Some(now + 1).filter(|n| *n < THEMES.len()),
            _ => None,
        };
        let mut to = by_key;
        let columns = 2;
        let inside = c.card(2 * 124 + 16);
        let gap = 12;
        let cell_w = (inside.w - gap) / columns;
        for (i, theme) in THEMES.iter().enumerate() {
            let (col_i, row_i) = (i as i32 % columns, i as i32 / columns);
            let all = Rect::new(inside.x + col_i * (cell_w + gap), inside.y + row_i * 124, cell_w, 114);
            let sample = Rect::new(all.x, all.y, all.w, 84);
            self.samples.draw(c.ui, sample, settings::wallpaper_of(i));
            let win_w = (sample.w * 7 / 10).max(40);
            let win_h = 52;
            let win = Rect::new(sample.x + (sample.w - win_w) / 2, sample.y + (sample.h - win_h) / 2 + 2, win_w, win_h);
            let cv = &mut c.ui.canvas;
            cv.round(win, 6, theme.window);
            let side_w = (win.w / 3).max(16);
            cv.fill(Rect::new(win.x + 2, win.y + 12, side_w, win.h - 16), theme.sidebar);
            cv.fill(Rect::new(win.x + 2 + side_w, win.y + 12, 1, win.h - 16), theme.line);
            for (d, dc) in [0xFF_5F57u32, 0xFE_BC2E, 0x28_C840].into_iter().enumerate() {
                cv.circle(win.x + 8 + d as i32 * 6, win.y + 6, 2, dc);
            }
            cv.round(Rect::new(win.x + side_w + 8, win.y + 18, (win.w - side_w - 16) * 2 / 3, 5), 2, theme.accent);
            cv.round(Rect::new(win.x + side_w + 8, win.y + 28, (win.w - side_w - 16).max(4), 4), 2, theme.muted);
            cv.outline(win, 6, theme.border);
            let chosen = core::ptr::eq(theme, t);
            let over = c.ui.is_over(all);
            c.ui.canvas.round_corners(sample, 8, form::grounds(t).1);
            form::frame_sample_r(c.ui, sample, 8, chosen);
            if over && !chosen {
                c.ui.canvas.outline(sample.inset(-1), 9, t.border);
            }
            c.ui.canvas.centered(
                Rect::new(all.x, sample.bottom() + 6, all.w, 24),
                theme.name,
                if chosen { Font::Strong } else { Font::Ui },
                if chosen { t.accent } else { t.text },
            );
            if c.ui.pressed(all).is_some() && !chosen {
                to = Some(i);
            }
        }
        if let Some(i) = to {
            self.keep(settings::save_theme(i));
            tell_desktop(request::THEME, i as i32);
        }
        c.note("You can change it at any time in Settings, and choose another wallpaper there.", t.muted);
    }

    fn look_at_network(&mut self) {
        match net::status() {
            Err(_) => {
                self.net_connected = false;
                self.network = "No network card that VayraOS knows".into();
            }
            Ok(s) => match s.lines().find_map(|l| l.strip_prefix("Address")) {
                Some(address) => {
                    self.net_connected = true;
                    self.network = format!("Connected, {}", address.trim());
                }
                None => {
                    self.net_connected = false;
                    self.network = "Not connected".into();
                }
            },
        }
    }

    fn privacy(&mut self, c: &mut Col) {
        if c.ui.event == Event::None {
            c.ui.wake_in(LOOK_MS);
        }
        c.header(
            "shield",
            (0x34_D399, 0x05_9669),
            "Internet and privacy",
            "Check your network cable and choose your privacy settings.",
        );
        let t = c.ui.theme;
        c.caption("Internet");
        let net_card = c.rows(1, ROW_H);
        let inner = Rect::new(net_card.x + CARD_PAD, net_card.y, (net_card.w - 2 * CARD_PAD).max(0), ROW_H);
        c.ui.canvas.label(inner, "Cable", Font::Ui, t.text);
        let dot_col = if self.net_connected { t.green } else { t.muted };
        let vw = Font::Ui.width(&self.network).min((inner.w - 80).max(0));
        c.ui.canvas.circle(inner.right() - vw - 10, inner.y + ROW_H / 2, 4, dot_col);
        c.ui.canvas.label(Rect::new(inner.right() - vw, inner.y, vw, ROW_H), &self.network, Font::Ui, t.muted);
        c.note("Plug in a network cable. There is no Wi-Fi yet. You can also do this later.", t.muted);

        c.caption("Privacy");
        let pcard = c.rows(1 + self.clipboard.is_some() as usize, ROW_H);
        if c.toggle_row(pcard, 0, ROW_H, "Web pages may run scripts", self.scripts) {
            self.scripts ^= true;
        }
        if let Some(on) = &mut self.clipboard {
            if c.toggle_row(pcard, 1, ROW_H, "Share clipboard with your other device", *on) {
                *on ^= true;
            }
        }
        c.note(
            "Many web pages need scripts, but scripts can also watch what you do. VayraOS itself sends nothing about you to anyone.",
            t.muted,
        );
    }

    fn ready(&mut self, c: &mut Col) {
        let [user, device, password, _] = &self.fields;
        c.badge_header("check", GREEN, "Everything is ready", "Choose Start to begin.");
        let has_user = !user.text.trim().is_empty();
        let card = c.rows(5 + has_user as usize, ROW_H);
        let mut r = 0;
        if has_user {
            c.value_row(card, r, ROW_H, "Your name", user.text.trim());
            r += 1;
        }
        c.value_row(card, r, ROW_H, "Device name", device.text.trim());
        let has_password = self.disk.has_password || !password.text.is_empty();
        c.value_row(card, r + 1, ROW_H, "Password", if has_password { "Yes" } else { "None" });
        c.value_row(card, r + 2, ROW_H, "Keyboard", LAYOUTS[self.keyboard].name);
        c.value_row(card, r + 3, ROW_H, "Place", self.place.map_or("", |i| time::PLACES[i].0));
        c.value_row(card, r + 4, ROW_H, "Look", c.ui.theme.name);
        c.note("All of this can be changed in Settings.", c.ui.theme.muted);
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
