//! The calculator.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use vayra_user::gfx::{mix, Font, Rect, WHITE};
use vayra_user::ui::{self, key, App, Event, Ui};
use vayra_user::*;

entry!(main);

/// `<` deletes one digit; `n` flips the sign.
const KEYS: [&[u8; 4]; 5] = [b"C<%/", b"789*", b"456-", b"123+", b"0.n="];
const MAX_DIGITS: usize = 15;
const FLASH_MS: u64 = 120;
/// App accent orange (matching Icon::Calculator), readable with white text (5.18:1).
const OP_COLOR: u32 = 0xC2_410C;

struct Calculator {
    /// What is being typed, or the last result.
    shown: String,
    /// Whether the next digit starts a new number.
    done: bool,
    /// The number and operation waiting for the second number.
    waiting: Option<(f64, u8)>,
    /// Key held by the mouse.
    pressed_key: Option<u8>,
    /// Key flashed briefly after a keyboard press.
    flash_key: Option<u8>,
    flash_until: u64,
}

fn main(_: u64) -> u32 {
    let mut app = Calculator {
        shown: "0".into(),
        done: true,
        waiting: None,
        pressed_key: None,
        flash_key: None,
        flash_until: 0,
    };
    if let Some(before) = env::take_state().as_deref().and_then(Calculator::from_state) {
        app = before;
    }
    ui::run("calc", (300, 400), None, &mut app)
}

/// Without the tiny errors of binary fractions, such as 0.1 + 0.2.
fn display(x: f64) -> String {
    if !x.is_finite() {
        return "Error".into();
    }
    if x != 0.0 && !(1e-6..1e15).contains(&x.abs()) {
        return format!("{x:.8e}");
    }
    // About 15 digits are exact; those before the point leave fewer for after it.
    let before = format!("{:.0}", x.abs()).len();
    let text = format!("{x:.*}", MAX_DIGITS.saturating_sub(before).min(10));
    let text = match text.contains('.') {
        true => text.trim_end_matches('0').trim_end_matches('.'),
        false => &text,
    };
    if text == "-0" { "0".into() } else { text.into() }
}

fn op_sign(op: u8) -> &'static str {
    match op {
        b'/' => "\u{00F7}",
        b'*' => "\u{00D7}",
        b'-' => "\u{2212}",
        b'+' => "+",
        b'=' => "=",
        _ => "",
    }
}

fn parse_pasted(raw: &str) -> Option<f64> {
    let s = raw.trim();
    if s.is_empty() || s.len() > 64 {
        return None;
    }
    let ok = s.bytes().all(|b| b.is_ascii_digit() || matches!(b, b'-' | b'+' | b'.' | b'e' | b'E'));
    if !ok {
        return None;
    }
    s.parse::<f64>().ok().filter(|v| v.is_finite())
}

fn pick_result_font(text: &str, max_w: i32, max_h: i32) -> Font {
    let fonts = [Font::Huge, Font::Title, Font::Ui];
    for font in fonts {
        if font.height() <= max_h && font.width(text) <= max_w {
            return font;
        }
    }
    Font::Ui
}

impl Calculator {
    /// The opposite of [`App::state`]. The other device may send anything.
    fn from_state(state: &[u8]) -> Option<Self> {
        let mut lines = core::str::from_utf8(state).ok()?.lines();
        let shown = lines.next().filter(|s| s.len() <= 32 && s.parse::<f64>().is_ok())?;
        let done = lines.next()? == "done";
        let waiting = lines.next().and_then(|w| {
            let (operation, number) = w.split_at_checked(1)?;
            let operation = "+-*/".contains(operation).then(|| operation.as_bytes()[0])?;
            Some((number.parse().ok()?, operation))
        });
        Some(Self {
            shown: shown.into(),
            done,
            waiting,
            pressed_key: None,
            flash_key: None,
            flash_until: 0,
        })
    }

    fn value(&self) -> f64 {
        self.shown.parse().unwrap_or(f64::NAN)
    }

    fn calculate(&mut self) {
        if let Some((a, operation)) = self.waiting.take() {
            let b = self.value();
            self.shown = display(match operation {
                b'+' => a + b,
                b'-' => a - b,
                b'*' => a * b,
                _ => a / b,
            });
        }
        self.done = true;
    }

    fn flash(&mut self, k: u8, ui: &mut Ui) {
        if matches!(k, b'0'..=b'9' | b'.' | b'+' | b'-' | b'*' | b'/' | b'=' | b'%' | b'<' | b'C' | b'n') {
            self.flash_key = Some(k);
            self.flash_until = time_ms().saturating_add(FLASH_MS);
            ui.wake_in(FLASH_MS);
        }
    }

    fn press(&mut self, k: u8) {
        if self.shown == "Error" && k != b'C' {
            self.press(b'C');
        }
        match k {
            b'0'..=b'9' | b'.' => {
                if core::mem::take(&mut self.done) {
                    self.shown = "0".into();
                }
                if k == b'.' && self.shown.contains('.') || self.shown.len() >= MAX_DIGITS {
                    return;
                }
                if self.shown == "0" && k != b'.' {
                    self.shown.clear();
                }
                self.shown.push(k as char);
            }
            b'+' | b'-' | b'*' | b'/' => {
                // Pressed twice: only the operation changes.
                if !self.done || self.waiting.is_none() {
                    self.calculate();
                }
                self.waiting = Some((self.value(), k));
                self.done = true;
            }
            b'=' => self.calculate(),
            b'%' => {
                self.shown = display(self.value() / 100.0);
                self.done = true;
            }
            b'n' => self.shown = display(-self.value()),
            b'<' if !self.done => {
                self.shown.pop();
                if self.shown.is_empty() || self.shown == "-" {
                    self.shown = "0".into();
                }
            }
            b'C' => {
                self.shown = "0".into();
                self.waiting = None;
                self.done = true;
            }
            _ => {}
        }
    }
}

impl App for Calculator {
    fn state(&self) -> Option<Vec<u8>> {
        let shown = if self.shown == "Error" { "0" } else { &self.shown };
        let mut text = format!("{shown}\n{}\n", if self.done { "done" } else { "typing" });
        if let Some((number, operation)) = self.waiting {
            text += &format!("{}{number:e}\n", operation as char);
        }
        Some(text.into_bytes())
    }

    fn frame(&mut self, ui: &mut Ui) {
        if self.flash_key.is_some() {
            let now = time_ms();
            if now >= self.flash_until {
                self.flash_key = None;
            } else if ui.event == Event::Tick {
                ui.wake_in(self.flash_until.saturating_sub(now).max(1));
            }
        }
        if matches!(ui.event, Event::Up) {
            self.pressed_key = None;
        }
        if let Some(k) = ui.key() {
            match k.shortcut() {
                Some(b'c') => {
                    windows::copy(&self.shown);
                }
                Some(b'v') => {
                    if let Some(v) = windows::paste().as_deref().and_then(parse_pasted) {
                        self.shown = display(v);
                        self.done = true;
                    }
                }
                _ => {
                    let mapped = match k.code {
                        key::ENTER => b'=',
                        key::BACKSPACE => b'<',
                        key::ESC => b'C',
                        _ => k.typed().and_then(|c| u8::try_from(c).ok()).map_or(0, |b| b.to_ascii_uppercase()),
                    };
                    if mapped != 0 {
                        self.press(mapped);
                        self.flash(mapped, ui);
                    }
                }
            }
        }

        let t = ui.theme;
        let pad = 12;
        let mut area = ui.area.inset(pad);
        let gap = if area.h < 240 { 4 } else { 8 };
        let disp_h = (area.h * 28 / 100).clamp(52, 160);
        let top = area.cut_top(disp_h);
        area.cut_top(gap);

        // Expression in Small above the right-aligned result.
        let inner_w = (top.w - 8).max(0);
        let expr_h = Font::Small.height();
        if let Some((a, op)) = self.waiting {
            let expr = if self.done {
                format!("{} {}", display(a), op_sign(op))
            } else {
                format!("{} {} {}", display(a), op_sign(op), self.shown)
            };
            let ew = Font::Small.width(&expr).min(inner_w);
            let er = Rect::new(top.right() - 4 - ew, top.y + 4, ew, expr_h);
            ui.canvas.label(er, &expr, Font::Small, t.muted);
        }
        let max_res_h = (top.h - expr_h - 6).max(Font::Ui.height());
        let res_font = pick_result_font(&self.shown, inner_w, max_res_h);
        let res_h = res_font.height();
        let res_w = res_font.width(&self.shown).min(inner_w);
        let res_y = (top.bottom() - res_h - 4).max(top.y + expr_h + 2);
        let res_r = Rect::new(top.right() - 4 - res_w, res_y, res_w, res_h);
        ui.canvas.label(res_r, &self.shown, res_font, t.text);

        if area.is_empty() {
            return;
        }
        let grid_w = area.w.max(4);
        let grid_h = area.h.max(5);
        let fn_bg = if t.is_light() {
            mix(t.card, t.border, 140)
        } else {
            mix(t.raised, t.border, 90)
        };
        let fn_hover = if t.is_light() {
            mix(0, fn_bg, 22)
        } else {
            mix(WHITE, fn_bg, 22)
        };
        let fn_press = if t.is_light() {
            mix(0, fn_bg, 44)
        } else {
            mix(0, fn_bg, 38)
        };
        let is_clear_all = self.shown == "0" && self.waiting.is_none();

        for (ry, row) in KEYS.iter().enumerate() {
            let y0 = area.y + (grid_h + gap) * ry as i32 / 5;
            let y1 = area.y + (grid_h + gap) * (ry as i32 + 1) / 5 - gap;
            let kh = (y1 - y0).max(1);
            for (cx, &k) in row.iter().enumerate() {
                let x0 = area.x + (grid_w + gap) * cx as i32 / 4;
                let x1 = area.x + (grid_w + gap) * (cx as i32 + 1) / 4 - gap;
                let kw = (x1 - x0).max(1);
                let r = Rect::new(x0, y0, kw, kh);
                let over = ui.is_over(r);
                let active = self.pressed_key == Some(k) || self.flash_key == Some(k);
                let is_op = matches!(k, b'/' | b'*' | b'-' | b'+' | b'=');
                let is_fn = matches!(k, b'C' | b'<' | b'%' | b'n');
                let running = matches!(k, b'/' | b'*' | b'-' | b'+')
                    && self.waiting.is_some_and(|(_, op)| op == k);

                let (bg, fg, ring) = if running {
                    let bg = if active {
                        0xFF_E4CC
                    } else if over {
                        0xFF_F1E6
                    } else {
                        WHITE
                    };
                    (bg, OP_COLOR, t.is_light())
                } else if is_op {
                    let bg = if active {
                        mix(0, OP_COLOR, 42)
                    } else if over {
                        mix(WHITE, OP_COLOR, 18)
                    } else {
                        OP_COLOR
                    };
                    (bg, WHITE, false)
                } else if is_fn {
                    let bg = if active {
                        fn_press
                    } else if over {
                        fn_hover
                    } else {
                        fn_bg
                    };
                    (bg, t.text, false)
                } else {
                    let bg = if active {
                        t.pressed
                    } else if over {
                        t.hover
                    } else {
                        t.card
                    };
                    (bg, t.text, false)
                };

                let radius = (kw.min(kh) * 24 / 100).clamp(8, 24);
                ui.canvas.round(r, radius, bg);
                if ring {
                    ui.canvas.outline(r, radius, OP_COLOR);
                }
                if k == b'<' {
                    let side = (kw.min(kh) - 10).clamp(12, 20);
                    let icon_r = Rect::new(r.x + (r.w - side) / 2, r.y + (r.h - side) / 2, side, side);
                    ui.canvas.symbol(icon_r, "arrow-left", fg, fg);
                } else {
                    let label = match k {
                        b'C' if is_clear_all => "AC",
                        b'C' => "C",
                        b'n' => "\u{00B1}",
                        b'/' | b'*' | b'-' | b'+' | b'=' => op_sign(k),
                        b'%' => "%",
                        b'.' => ".",
                        b'0' => "0",
                        b'1' => "1",
                        b'2' => "2",
                        b'3' => "3",
                        b'4' => "4",
                        b'5' => "5",
                        b'6' => "6",
                        b'7' => "7",
                        b'8' => "8",
                        b'9' => "9",
                        _ => "",
                    };
                    let font = if kh >= 38 {
                        if is_fn { Font::Strong } else { Font::Title }
                    } else if kh >= 28 {
                        Font::Strong
                    } else {
                        Font::Ui
                    };
                    ui.canvas.centered(r, label, font, fg);
                }

                if ui.pressed(r).is_some() {
                    self.pressed_key = Some(k);
                    self.press(k);
                }
            }
        }
    }
}
