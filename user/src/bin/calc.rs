//! The calculator.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use vayra_user::gfx::{Font, Rect};
use vayra_user::ui::{self, key, App, Ui};
use vayra_user::*;

entry!(main);

/// `<` deletes one digit.
const KEYS: [&[u8; 4]; 5] = [b"C<%/", b"789*", b"456-", b"123+", b"0.n="];
const MAX_DIGITS: usize = 15;

struct Calculator {
    /// What is being typed, or the last result.
    shown: String,
    /// Whether the next digit starts a new number.
    done: bool,
    /// The number and operation waiting for the second number.
    waiting: Option<(f64, u8)>,
}

fn main(_: u64) -> u32 {
    let mut app = Calculator {
        shown: "0".into(),
        done: true,
        waiting: None,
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
        Some(Self { shown: shown.into(), done, waiting })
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
        if let Some(k) = ui.key() {
            self.press(match k.code {
                key::ENTER => b'=',
                key::BACKSPACE => b'<',
                key::ESC => b'C',
                _ => k.typed().map_or(0, |c| c as u8).to_ascii_uppercase(),
            });
        }
        let t = ui.theme;
        let mut area = ui.area.inset(12);
        let top = area.cut_top(64);
        ui.canvas.round(top, 10, t.sidebar);
        if let Some((a, operation)) = self.waiting {
            let text = format!("{} {}", display(a), operation as char);
            ui.muted(top.x + 12, top.y + 6, &text);
        }
        let width = Font::Title.width(&self.shown);
        let line = Rect::new((top.right() - 12 - width).max(top.x + 8), top.y + 26, top.w - 16, 34);
        ui.canvas.text(line.x, line.y, &self.shown, Font::Title, t.text);
        area.cut_top(10);
        let (w, h) = (area.w / 4, area.h / 5);
        for (y, row) in KEYS.iter().enumerate() {
            for (x, &k) in row.iter().enumerate() {
                let r = Rect::new(area.x + x as i32 * w, area.y + y as i32 * h, w, h).inset(3);
                let label = match k {
                    b'<' => "Del".into(),
                    b'n' => "+/-".into(),
                    _ => String::from(k as char),
                };
                let pressed = match k {
                    b'=' => ui.main_button(r, &label, 0x25_63EB),
                    _ => ui.button(r, &label, true),
                };
                if pressed {
                    self.press(k);
                }
            }
        }
    }
}
