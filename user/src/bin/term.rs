//! The Terminal: a console in a window, with a shell running in it.
#![no_std]
#![no_main]

extern crate alloc;

use new_os_abi::syscall::console;
use new_os_hal::console::{
    Backend, Input, Screen, BACKSPACE, CTRL_C, CTRL_D, NEXT_LINE, PREVIOUS_LINE,
};
use vayra_user::env::Command;
use vayra_user::gfx::{Font, Rect, MONO_H, MONO_W};
use vayra_user::ui::{self, key, App, Event, Ui};
use vayra_user::*;

entry!(main);

struct Terminal {
    shell: u64,
    input: Input<Cap>,
    shown: Shown,
    /// Rows hidden below the window.
    scroll: usize,
}

struct Shown(Screen);

impl Backend for Shown {
    type Reader = Cap;

    fn answer(&mut self, reader: Cap, line: &[u8]) -> bool {
        let sent = reader.try_send(line).is_ok();
        let _ = reader.close();
        sent
    }

    fn dismiss(&mut self, reader: Cap) {
        let _ = reader.close();
    }

    fn interrupt(&mut self, sender: u32, pid: u32) -> bool {
        // A program may only name one that it started itself.
        descends(pid as u64, sender as u64) && kill(pid as u64).is_ok()
    }

    fn echo(&mut self, text: &[u8]) {
        self.0.print(text);
    }
}

fn main(_: u64) -> u32 {
    let start = || {
        let both = endpoint()?;
        let to_us = both.restrict(Rights::WRITE)?;
        let messages = both.restrict(Rights::READ)?;
        watch_children(both)?;
        both.close()?;
        if files::stat("/Documents").is_ok() {
            env::set_folder("/Documents".into());
        }
        let shell = Command {
            console: Some(to_us),
            ..Command::new("sh", &[])
        };
        let shell = shell.start()?;
        to_us.close()?;
        Ok((messages, shell))
    };
    let (messages, shell) = match start() {
        Ok(m) => m,
        Err(e) => {
            let e: SysError = e;
            eprintln!("term: {e:?}");
            return 1;
        }
    };
    let mut app = Terminal {
        shell,
        input: Input::new(),
        shown: Shown(Screen::new()),
        scroll: 0,
    };
    ui::run("term", (680, 420), Some(messages), &mut app)
}

impl App for Terminal {
    fn message(&mut self, ui: &mut Ui, data: &[u8], cap: Option<Cap>, sender: u64) {
        if let Some((pid, _)) = ended_child(sender, data) {
            ui.quit |= pid == self.shell; // It was left with `exit`.
            return;
        }
        match (data.split_first(), cap) {
            (Some((&console::WRITE, text)), cap) => {
                self.shown.echo(text);
                cap.map(Cap::close);
            }
            (Some((&(console::READ | console::READ_SECRET), _)), Some(reader)) => {
                self.input.read(reader, data[0] == console::READ_SECRET, &mut self.shown)
            }
            (Some((&console::FOREGROUND, pid)), _) => {
                if let Ok(pid) = pid.try_into() {
                    self.input.set_foreground(sender as u32, u32::from_le_bytes(pid));
                }
            }
            (_, cap) => drop(cap.map(Cap::close)),
        }
    }

    fn frame(&mut self, ui: &mut Ui) {
        const GREEN: u32 = 0x34_D399;
        ui.canvas.fill(ui.area, 0x0B_1020);
        let area = ui.area.inset(8);
        let columns = (area.w / MONO_W).max(1) as usize;
        let rows = (area.h / MONO_H).max(1) as usize;
        match ui.event {
            Event::Wheel(steps) => {
                self.scroll = self.scroll.saturating_add_signed(-3 * steps as isize)
            }
            Event::Key(k) => {
                let byte = match (k.code, k.shortcut()) {
                    (key::PAGE_UP, _) => return self.scroll += rows - 1,
                    (key::PAGE_DOWN, _) => {
                        self.scroll = self.scroll.saturating_sub(rows - 1);
                        return;
                    }
                    (key::ENTER, _) => b'\n',
                    (key::BACKSPACE, _) => BACKSPACE,
                    (key::UP, _) => PREVIOUS_LINE,
                    (key::DOWN, _) => NEXT_LINE,
                    (_, Some(b'c')) => CTRL_C,
                    (_, Some(b'd')) => CTRL_D,
                    (_, Some(b'v')) => {
                        // Pasting must not run anything: only Enter does.
                        for b in windows::paste().unwrap_or_default().bytes() {
                            let b = if b.is_ascii_control() { b' ' } else { b };
                            self.input.key(b, &mut self.shown);
                        }
                        0
                    }
                    _ => k.typed().map_or(0, |c| c as u8),
                };
                if byte != 0 {
                    self.input.key(byte, &mut self.shown);
                }
                self.scroll = 0;
            }
            _ => {}
        }
        self.scroll = self.shown.0.rows(columns, rows, self.scroll, |row, text, last| {
            let y = area.y + row as i32 * MONO_H;
            let text = core::str::from_utf8(text).unwrap_or("?");
            let x = ui.canvas.text(area.x, y, text, Font::Mono, 0xE2_E8F0);
            if last {
                ui.canvas.fill(Rect::new(x, y, MONO_W, MONO_H), GREEN);
            }
        });
    }
}
