//! Text console logic shared by the kernel's serial console and the Terminal app:
//! line editing, handing lines to waiting programs, and the scrolling text itself.

use alloc::collections::VecDeque;
use alloc::vec::Vec;

pub const CTRL_C: u8 = 3;
pub const CTRL_D: u8 = 4;
pub const BACKSPACE: u8 = 8;
pub const CLEAR_SCREEN: u8 = 12;
/// Next and previous line of the history (Ctrl-N, Ctrl-P).
pub const NEXT_LINE: u8 = 14;
pub const PREVIOUS_LINE: u8 = 16;
const DELETE: u8 = 127;

const MAX_LINES: usize = 400;
const MAX_LINE: usize = 512;
const MAX_READERS: usize = 8;
const MAX_TYPED: usize = 16;
const MAX_HISTORY: usize = 50;

pub trait Backend {
    /// Where one waiting program gets its line.
    type Reader;
    /// `false` if that program is gone.
    fn answer(&mut self, reader: Self::Reader, line: &[u8]) -> bool;
    fn dismiss(&mut self, reader: Self::Reader);
    /// Ends `pid` on behalf of `sender`; `false` if there was nothing to end.
    fn interrupt(&mut self, sender: u32, pid: u32) -> bool;
    /// Shows what was typed. Erasing a character is `"\x08 \x08"`.
    fn echo(&mut self, text: &[u8]);
}

pub struct Input<R> {
    edit: Vec<u8>,
    /// Lines typed ahead of the program that will read them.
    typed: VecDeque<Vec<u8>>,
    /// With `true` for those that want a secret.
    readers: VecDeque<(R, bool)>,
    foreground: Option<(u32, u32)>,
    history: Vec<Vec<u8>>,
    history_at: usize,
}

impl<R> Input<R> {
    pub const fn new() -> Self {
        Self {
            edit: Vec::new(),
            typed: VecDeque::new(),
            readers: VecDeque::new(),
            foreground: None,
            history: Vec::new(),
            history_at: 0,
        }
    }

    pub fn set_foreground(&mut self, sender: u32, pid: u32) {
        self.foreground = Some((sender, pid));
    }

    pub fn read(&mut self, reader: R, secret: bool, backend: &mut impl Backend<Reader = R>) {
        if self.readers.len() == MAX_READERS {
            return backend.dismiss(reader);
        }
        self.readers.push_back((reader, secret));
        self.deliver(backend);
    }

    fn is_secret(&self) -> bool {
        self.readers.front().is_some_and(|r| r.1)
    }

    pub fn key(&mut self, key: u8, backend: &mut impl Backend<Reader = R>) {
        match key {
            CTRL_C => {
                self.edit.clear();
                self.typed.clear();
                backend.echo(b"^C\n");
                let ended = self.foreground.take().is_some_and(|(s, p)| backend.interrupt(s, p));
                if !ended {
                    self.enter(b"\n".to_vec(), backend); // Lets the shell show a new prompt.
                }
            }
            CTRL_D if self.edit.is_empty() => self.enter(Vec::new(), backend),
            BACKSPACE | DELETE => {
                if self.edit.pop().is_some() && !self.is_secret() {
                    backend.echo(b"\x08 \x08");
                }
            }
            PREVIOUS_LINE | NEXT_LINE if self.is_secret() => {}
            PREVIOUS_LINE if self.history_at > 0 => self.recall(self.history_at - 1, backend),
            NEXT_LINE if self.history_at < self.history.len() => {
                self.recall(self.history_at + 1, backend)
            }
            b'\n' => {
                backend.echo(b"\n");
                let mut line = core::mem::take(&mut self.edit);
                let forget = line.is_empty() || self.is_secret();
                if !forget && self.history.last() != Some(&line) {
                    if self.history.len() == MAX_HISTORY {
                        self.history.remove(0);
                    }
                    self.history.push(line.clone());
                }
                self.history_at = self.history.len();
                line.push(b'\n');
                self.enter(line, backend);
            }
            b' '..=b'~' if self.edit.len() < MAX_LINE / 2 => {
                self.edit.push(key);
                if !self.is_secret() {
                    backend.echo(&[key]);
                }
            }
            _ => {}
        }
    }

    fn recall(&mut self, at: usize, backend: &mut impl Backend<Reader = R>) {
        for _ in 0..self.edit.len() {
            backend.echo(b"\x08 \x08");
        }
        self.history_at = at;
        self.edit = self.history.get(at).cloned().unwrap_or_default();
        backend.echo(&self.edit);
    }

    fn enter(&mut self, line: Vec<u8>, backend: &mut impl Backend<Reader = R>) {
        if self.typed.len() < MAX_TYPED {
            self.typed.push_back(line);
        }
        self.deliver(backend);
    }

    fn deliver(&mut self, backend: &mut impl Backend<Reader = R>) {
        while !self.typed.is_empty() && !self.readers.is_empty() {
            let (reader, _) = self.readers.pop_front().expect("checked");
            // If that program ended meanwhile, the next one gets the line.
            if backend.answer(reader, &self.typed[0]) {
                self.typed.pop_front();
            }
        }
    }
}

/// The text shown so far.
pub struct Screen {
    /// The last one is still being written.
    lines: VecDeque<Vec<u8>>,
}

impl Screen {
    pub fn new() -> Self {
        Self {
            lines: VecDeque::from([Vec::new()]),
        }
    }

    pub fn print(&mut self, text: &[u8]) {
        for &b in text {
            match b {
                b'\n' => self.new_line(),
                b'\t' => {
                    let column = self.lines.back().map_or(0, Vec::len);
                    (column..(column / 8 + 1) * 8).for_each(|_| self.put(b' '));
                }
                BACKSPACE => drop(self.lines.back_mut().map(Vec::pop)),
                CLEAR_SCREEN => *self = Self::new(),
                b'\r' => {}
                _ => self.put(b),
            }
        }
    }

    fn put(&mut self, b: u8) {
        if self.lines.back().map_or(0, Vec::len) >= MAX_LINE {
            self.new_line();
        }
        if let Some(line) = self.lines.back_mut() {
            line.push(b);
        }
    }

    fn new_line(&mut self) {
        if self.lines.len() == MAX_LINES {
            self.lines.pop_front();
        }
        self.lines.push_back(Vec::new());
    }

    /// Calls `f(row, text, is_last)` for the rows of a window of the given size, wrapping
    /// long lines. `scroll` counts rows hidden below; the amount really used is returned.
    pub fn rows(
        &self,
        columns: usize,
        height: usize,
        scroll: usize,
        mut f: impl FnMut(usize, &[u8], bool),
    ) -> usize {
        let count = |line: &Vec<u8>| line.len() / columns + 1;
        let total: usize = self.lines.iter().map(count).sum();
        let scroll = scroll.min(total.saturating_sub(height));
        let first = total.saturating_sub(height + scroll);
        let mut row = 0;
        for line in &self.lines {
            for part in 0..count(line) {
                if (first..first + height).contains(&row) {
                    let end = line.len().min((part + 1) * columns);
                    f(row - first, &line[part * columns..end], row + 1 == total);
                }
                row += 1;
            }
        }
        scroll
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Fake {
        shown: Vec<u8>,
        answers: Vec<(u32, Vec<u8>)>,
        gone: Vec<u32>,
        ended: Vec<u32>,
    }

    impl Backend for Fake {
        type Reader = u32;
        fn answer(&mut self, reader: u32, line: &[u8]) -> bool {
            let alive = !self.gone.contains(&reader);
            if alive {
                self.answers.push((reader, line.to_vec()));
            }
            alive
        }
        fn dismiss(&mut self, reader: u32) {
            self.gone.push(reader);
        }
        fn interrupt(&mut self, _: u32, pid: u32) -> bool {
            self.ended.push(pid);
            true
        }
        fn echo(&mut self, text: &[u8]) {
            self.shown.extend_from_slice(text);
        }
    }

    fn typed(input: &mut Input<u32>, fake: &mut Fake, keys: &[u8]) {
        keys.iter().for_each(|k| input.key(*k, fake));
    }

    #[test]
    fn edits_recalls_and_delivers_lines() {
        let (mut input, mut fake) = (Input::new(), Fake::default());
        typed(&mut input, &mut fake, b"lx\x08s\nsecond\n");
        fake.gone.push(1);
        for reader in 1..=3 {
            input.read(reader, false, &mut fake); // 1 is gone, so its line goes to 2.
        }
        typed(&mut input, &mut fake, &[PREVIOUS_LINE, PREVIOUS_LINE, PREVIOUS_LINE, b'!', b'\n']);
        input.read(4, false, &mut fake);
        assert_eq!(
            fake.answers,
            [(2, b"ls\n".to_vec()), (3, b"second\n".to_vec()), (4, b"ls!\n".to_vec())]
        );
        let mut screen = Screen::new();
        screen.print(&fake.shown);
        let mut rows = Vec::new();
        screen.rows(80, 10, 0, |_, text, _| rows.push(text.to_vec()));
        assert_eq!(rows, [&b"ls"[..], b"second", b"ls!", b""]);
    }

    #[test]
    fn interrupt_ends_the_program_or_gives_a_new_prompt() {
        let (mut input, mut fake) = (Input::new(), Fake::default());
        input.set_foreground(7, 9);
        input.read(1, false, &mut fake);
        typed(&mut input, &mut fake, &[b'x', CTRL_C]);
        assert_eq!((fake.ended.len(), fake.answers.len()), (1, 0));
        typed(&mut input, &mut fake, &[CTRL_C]);
        assert_eq!(fake.answers, [(1, b"\n".to_vec())]);
    }

    #[test]
    fn secrets_are_not_shown_or_remembered() {
        let (mut input, mut fake) = (Input::new(), Fake::default());
        input.read(1, true, &mut fake);
        typed(&mut input, &mut fake, b"pasx\x08s\n");
        assert_eq!(fake.answers, [(1, b"pass\n".to_vec())]);
        assert_eq!(fake.shown, b"\n");
        input.read(2, false, &mut fake);
        typed(&mut input, &mut fake, &[PREVIOUS_LINE, b'\n']);
        assert_eq!(fake.answers[1], (2, b"\n".to_vec()));
    }

    #[test]
    fn wraps_and_scrolls() {
        let mut screen = Screen::new();
        screen.print(b"abcdef\n1\n2\n3");
        let show = |scroll| {
            let mut rows = Vec::new();
            let used = screen.rows(4, 2, scroll, |_, t, last| rows.push((t.to_vec(), last)));
            (used, rows)
        };
        assert_eq!(show(0), (0, vec![(b"2".to_vec(), false), (b"3".to_vec(), true)]));
        assert_eq!(show(99), (3, vec![(b"abcd".to_vec(), false), (b"ef".to_vec(), false)]));
    }
}
