//! Text console logic shared by the kernel's serial console and the Terminal app:
//! line editing, handing lines to waiting programs, and the scrolling text itself.

use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::vec::Vec;

use crate::text::{char_width, is_mark, text_width};

// What keys send. A terminal on the serial port may also send escape sequences for them.
pub const HOME: u8 = 1; // Ctrl-A
pub const LEFT: u8 = 2; // Ctrl-B
pub const CTRL_C: u8 = 3;
/// The end of the input. Within a line, deletes the character at the cursor.
pub const CTRL_D: u8 = 4;
pub const END: u8 = 5; // Ctrl-E
pub const RIGHT: u8 = 6; // Ctrl-F
/// In output: one cell to the left.
pub const BACKSPACE: u8 = 8;
/// Completes a name, if a shell is reading.
pub const TAB: u8 = 9;
/// Deletes up to the end of the line (Ctrl-K).
pub const DELETE_REST: u8 = 11;
pub const CLEAR_SCREEN: u8 = 12;
/// Next and previous line of the history (Ctrl-N, Ctrl-P).
pub const NEXT_LINE: u8 = 14;
pub const PREVIOUS_LINE: u8 = 16;
/// Deletes what is before the cursor (Ctrl-U).
pub const DELETE_BEFORE: u8 = 21;
/// Deletes the word before the cursor (Ctrl-W).
pub const DELETE_WORD: u8 = 23;
const ESCAPE: u8 = 27;
const DELETE: u8 = 127;
/// What a shell reads after Ctrl-C.
const CANCEL: &[u8] = &[CTRL_C, b'\n'];

const MAX_LINES: usize = 5000;
/// Cells of a line on the screen.
const MAX_LINE: usize = 4096;
/// Characters of a line that is typed.
const MAX_EDIT: usize = 1000;
const MAX_READERS: usize = 8;
const MAX_TYPED: usize = 16;
const MAX_HISTORY: usize = 200;
/// Shells in shells whose programs Ctrl-C can end.
const MAX_FOREGROUND: usize = 16;
/// Keys typed while names are being completed.
const MAX_HELD: usize = 256;

pub trait Backend {
    /// Where one waiting program gets its line.
    type Reader;
    /// `false` if that program is gone.
    fn answer(&mut self, reader: Self::Reader, line: &[u8]) -> bool;
    fn dismiss(&mut self, reader: Self::Reader);
    /// Ends `pid` on behalf of `sender`; `false` if there was nothing to end.
    fn interrupt(&mut self, sender: u32, pid: u32) -> bool;
    /// Shows what was typed, with [`BACKSPACE`] to move back.
    fn echo(&mut self, text: &[u8]);
}

/// Puts characters together from bytes that arrive one by one.
#[derive(Default)]
struct Decoder {
    bytes: [u8; 4],
    len: usize,
}

impl Decoder {
    const fn new() -> Self {
        Self { bytes: [0; 4], len: 0 }
    }

    /// The character that `byte` completes. What is not text becomes U+FFFD.
    fn push(&mut self, byte: u8) -> Option<char> {
        if byte < 0x80 || byte >= 0xC0 {
            self.len = 0;
        }
        self.bytes[self.len] = byte;
        self.len += 1;
        let wanted = match self.bytes[0] {
            0..0x80 => 1,
            0xC0..0xE0 => 2,
            0xE0..0xF0 => 3,
            0xF0..0xF8 => 4,
            _ => 1,
        };
        if self.len < wanted {
            return None;
        }
        let text = core::str::from_utf8(&self.bytes[..self.len]).ok();
        self.len = 0;
        Some(text.and_then(|t| t.chars().next()).unwrap_or(char::REPLACEMENT_CHARACTER))
    }
}

/// What a program wants to read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reading {
    Line,
    Secret,
    /// A line in which Tab completes names.
    Edit,
}

pub struct Input<R> {
    edit: Vec<char>,
    /// How many characters are before the cursor.
    cursor: usize,
    decoder: Decoder,
    /// Escape sequence so far: 1 after the escape, 2 after `[` or `O`, else a digit.
    escape: u8,
    /// Lines typed ahead of the program that will read them.
    typed: VecDeque<Vec<u8>>,
    /// Each with what the user is to see once it is its turn.
    readers: VecDeque<(R, Reading, Vec<u8>)>,
    /// The shell is to complete a name: keys wait until it goes on reading.
    completing: bool,
    held: Vec<u8>,
    /// Programs and who has started them; the last ones are ended first.
    foreground: Vec<(u32, Vec<u32>)>,
    /// Is told if Ctrl-C has found nothing to end.
    watcher: Option<R>,
    history: Vec<Vec<char>>,
    history_at: usize,
}

fn width(text: &[char]) -> usize {
    text.iter().map(|c| char_width(*c)).sum()
}

impl<R> Input<R> {
    pub const fn new() -> Self {
        Self {
            edit: Vec::new(),
            cursor: 0,
            decoder: Decoder::new(),
            escape: 0,
            typed: VecDeque::new(),
            readers: VecDeque::new(),
            completing: false,
            held: Vec::new(),
            foreground: Vec::new(),
            watcher: None,
            history: Vec::new(),
            history_at: 0,
        }
    }

    /// `pids`, as little endian `u32`s, are what `sender` wants Ctrl-C to end.
    pub fn set_foreground(&mut self, sender: u32, pids: &[u8]) {
        // Whatever was started from there later is over.
        if let Some(i) = self.foreground.iter().position(|f| f.0 == sender) {
            self.foreground.truncate(i);
        }
        if self.foreground.len() < MAX_FOREGROUND {
            let pids = pids.chunks_exact(4).filter_map(|p| p.try_into().ok()).map(u32::from_le_bytes);
            self.foreground.push((sender, pids.collect()));
        }
    }

    pub fn watch(&mut self, watcher: R, backend: &mut impl Backend<Reader = R>) {
        if let Some(old) = self.watcher.replace(watcher) {
            backend.dismiss(old);
        }
    }

    pub fn read(&mut self, reader: R, what: Reading, backend: &mut impl Backend<Reader = R>) {
        self.read_after(reader, what, b"", backend);
    }

    /// `prompt` is shown when what is typed next is for this reader: not while another one
    /// still waits, or a secret would be given to that and shown.
    pub fn read_after(&mut self, reader: R, what: Reading, prompt: &[u8], backend: &mut impl Backend<Reader = R>) {
        if self.readers.len() == MAX_READERS {
            return backend.dismiss(reader);
        }
        self.readers.push_back((reader, what, prompt.to_vec()));
        self.prompt(backend);
        self.go_on(backend);
    }

    fn prompt(&mut self, backend: &mut impl Backend<Reader = R>) {
        if let Some((.., prompt)) = self.readers.front_mut().filter(|r| !r.2.is_empty()) {
            backend.echo(&core::mem::take(prompt));
        }
    }

    /// The shell has completed a name with `insert` and reads on. `redraw`: something was
    /// printed below the line.
    pub fn read_on(&mut self, reader: R, insert: &[u8], redraw: bool, backend: &mut impl Backend<Reader = R>) {
        if redraw {
            backend.echo(self.edit.iter().collect::<String>().as_bytes());
            back(width(&self.edit[self.cursor..]), backend);
        }
        self.insert(&String::from_utf8_lossy(insert), backend);
        self.read(reader, Reading::Edit, backend);
    }

    fn go_on(&mut self, backend: &mut impl Backend<Reader = R>) {
        self.completing = false;
        for key in core::mem::take(&mut self.held) {
            self.key(key, backend);
        }
        self.deliver(backend);
    }

    /// Nobody will type any more: whoever waits for that is told.
    pub fn close(&mut self, backend: &mut impl Backend<Reader = R>) {
        self.readers.drain(..).for_each(|r| backend.dismiss(r.0));
        self.watcher.take().into_iter().for_each(|w| backend.dismiss(w));
    }

    /// The last line that was entered.
    pub fn last_line(&self) -> Option<String> {
        Some(self.history.last()?.iter().collect())
    }

    fn is_secret(&self) -> bool {
        self.readers.front().is_some_and(|r| r.1 == Reading::Secret)
    }

    pub fn key(&mut self, key: u8, backend: &mut impl Backend<Reader = R>) {
        if self.completing && key != CTRL_C {
            if self.held.len() < MAX_HELD {
                self.held.push(key);
            }
            return;
        }
        let Some(key) = self.without_escapes(key) else { return };
        let (len, at) = (self.edit.len(), self.cursor);
        match key {
            CTRL_C => self.interrupt(backend),
            CTRL_D if self.edit.is_empty() => self.enter(Vec::new(), backend),
            CTRL_D => {
                let end = (at + 1..len).find(|i| !is_mark(self.edit[*i])).unwrap_or(len);
                self.remove(at..end.max(at), backend);
            }
            BACKSPACE | DELETE => self.remove(at.saturating_sub(1)..at, backend),
            DELETE_REST => self.remove(at..len, backend),
            DELETE_BEFORE => self.remove(0..at, backend),
            DELETE_WORD => {
                let blank = |c: &char| *c == ' ';
                let end = self.edit[..at].iter().rposition(|c| !blank(c)).map_or(0, |i| i + 1);
                let start = self.edit[..end].iter().rposition(blank).map_or(0, |i| i + 1);
                self.remove(start..at, backend);
            }
            HOME => self.place(0, backend),
            END => self.place(len, backend),
            LEFT => {
                let to = (0..at).rev().find(|i| !is_mark(self.edit[*i])).unwrap_or(0);
                self.place(to, backend);
            }
            RIGHT => {
                let to = (at + 1..len).find(|i| !is_mark(self.edit[*i])).unwrap_or(len);
                self.place(to, backend);
            }
            TAB => self.complete(backend),
            PREVIOUS_LINE | NEXT_LINE if self.is_secret() => {}
            PREVIOUS_LINE if self.history_at > 0 => self.recall(self.history_at - 1, backend),
            NEXT_LINE if self.history_at < self.history.len() => {
                self.recall(self.history_at + 1, backend)
            }
            b'\n' => {
                if !self.is_secret() {
                    self.place(len, backend);
                }
                backend.echo(b"\n");
                let line = core::mem::take(&mut self.edit);
                self.cursor = 0;
                let forget = line.is_empty() || self.is_secret();
                let mut bytes = line.iter().collect::<String>().into_bytes();
                if !forget && self.history.last() != Some(&line) {
                    if self.history.len() == MAX_HISTORY {
                        self.history.remove(0);
                    }
                    self.history.push(line);
                }
                self.history_at = self.history.len();
                bytes.push(b'\n');
                self.enter(bytes, backend);
            }
            _ => {
                if let Some(c) = self.decoder.push(key) {
                    self.insert(c.encode_utf8(&mut [0; 4]), backend);
                }
            }
        }
    }

    /// Turns what terminals send for arrows and the like into the keys above.
    fn without_escapes(&mut self, key: u8) -> Option<u8> {
        let state = core::mem::take(&mut self.escape);
        match (state, key) {
            (_, ESCAPE) => self.escape = 1,
            (1, b'[' | b'O') => self.escape = 2,
            (1, _) => {}
            (2, b'A') => return Some(PREVIOUS_LINE),
            (2, b'B') => return Some(NEXT_LINE),
            (2, b'C') => return Some(RIGHT),
            (2, b'D') => return Some(LEFT),
            (2, b'H') | (b'1' | b'7', b'~') => return Some(HOME),
            (2, b'F') | (b'4' | b'8', b'~') => return Some(END),
            (b'3', b'~') => return (!self.edit.is_empty()).then_some(CTRL_D),
            (2, b'0'..=b'9') => self.escape = key,
            // Something longer, up to a letter or a tilde.
            (2.., b'0'..=b'9' | b';') => self.escape = b'x',
            (0, _) => return Some(key),
            _ => {}
        }
        None
    }

    fn interrupt(&mut self, backend: &mut impl Backend<Reader = R>) {
        self.edit.clear();
        self.cursor = 0;
        self.typed.clear();
        self.held.clear();
        self.history_at = self.history.len();
        self.completing = false;
        backend.echo(b"^C\n");
        while let Some((sender, pids)) = self.foreground.pop() {
            // All of them, not only the first.
            if pids.iter().filter(|p| backend.interrupt(sender, **p)).count() > 0 {
                return;
            }
        }
        let told = self.watcher.take().is_some_and(|w| backend.answer(w, &[]));
        if !told || !self.readers.is_empty() {
            self.enter(CANCEL.to_vec(), backend); // Lets the shell show a new prompt.
        }
    }

    /// Asks the shell what could follow.
    fn complete(&mut self, backend: &mut impl Backend<Reader = R>) {
        if self.readers.is_empty() {
            // Typed before the shell reads: it and what follows wait for that.
            self.completing = true;
            self.held.push(TAB);
            return;
        }
        if self.readers.front().is_none_or(|r| r.1 != Reading::Edit) {
            return;
        }
        let Some((reader, ..)) = self.readers.pop_front() else { return };
        let (before, after) = self.edit.split_at(self.cursor);
        let mut text: String = before.iter().collect();
        text.push(TAB as char);
        text.extend(after);
        self.completing = backend.answer(reader, text.as_bytes());
        self.prompt(backend);
    }

    fn insert(&mut self, text: &str, backend: &mut impl Backend<Reader = R>) {
        let mut new = self.edit.clone();
        let mut at = self.cursor;
        for c in text.chars().filter(|c| !c.is_control()) {
            if new.len() < MAX_EDIT {
                new.insert(at, c);
                at += 1;
            }
        }
        self.change(new, at, backend);
    }

    fn remove(&mut self, what: core::ops::Range<usize>, backend: &mut impl Backend<Reader = R>) {
        let mut new = self.edit.clone();
        let at = what.start;
        new.drain(what);
        self.change(new, at, backend);
    }

    fn place(&mut self, at: usize, backend: &mut impl Backend<Reader = R>) {
        self.change(self.edit.clone(), at, backend);
    }

    fn recall(&mut self, at: usize, backend: &mut impl Backend<Reader = R>) {
        self.history_at = at;
        let line = self.history.get(at).cloned().unwrap_or_default();
        let end = line.len();
        self.change(line, end, backend);
    }

    /// Shows only what is different.
    fn change(&mut self, new: Vec<char>, at: usize, backend: &mut impl Backend<Reader = R>) {
        let old = core::mem::replace(&mut self.edit, new);
        let (was, new) = (core::mem::replace(&mut self.cursor, at), &self.edit);
        if self.is_secret() {
            return;
        }
        let mut same = old.iter().zip(new).take_while(|(a, b)| a == b).count();
        if same == old.len() && same == new.len() {
            same = at;
        }
        // A mark belongs to the character before it.
        let has_mark = |t: &[char]| t.get(same).is_some_and(|c| char_width(*c) == 0);
        if has_mark(&old) || has_mark(new) {
            same = old[..same].iter().rposition(|c| char_width(*c) > 0).unwrap_or(0);
        }
        if was >= same {
            back(width(&old[same..was]), backend);
        } else {
            backend.echo(old[was..same].iter().collect::<String>().as_bytes());
        }
        if old == *new {
            return;
        }
        backend.echo(new[same..].iter().collect::<String>().as_bytes());
        let rest = width(&old[same..]).saturating_sub(width(&new[same..]));
        (0..rest).for_each(|_| backend.echo(b" "));
        back(rest + width(&new[at..]), backend);
    }

    fn enter(&mut self, line: Vec<u8>, backend: &mut impl Backend<Reader = R>) {
        if self.typed.len() < MAX_TYPED {
            self.typed.push_back(line);
        }
        self.deliver(backend);
    }

    fn deliver(&mut self, backend: &mut impl Backend<Reader = R>) {
        while !self.typed.is_empty() && !self.readers.is_empty() {
            let (reader, what, _) = self.readers.pop_front().expect("checked");
            let line = match &self.typed[0][..] {
                CANCEL if what != Reading::Edit => b"\n",
                line => line,
            };
            // If that program ended meanwhile, the next one gets the line.
            if backend.answer(reader, line) {
                self.typed.pop_front();
            }
            self.prompt(backend);
        }
    }
}

fn back(cells: usize, backend: &mut impl Backend) {
    (0..cells).for_each(|_| backend.echo(&[BACKSPACE]));
}

/// A line that is complete.
struct Line {
    text: String,
    /// In cells.
    width: usize,
}

impl Line {
    fn part(&self, from: usize, to: usize) -> &str {
        columns(&self.text, self.width, from, to)
    }
}

/// The cells `from..to` of a text.
fn columns(text: &str, width: usize, from: usize, to: usize) -> &str {
    let (from, to) = (from.min(width), to.min(width));
    if text.len() == width {
        return &text[from..to];
    }
    let place = |column: usize| {
        let mut at = 0;
        let found = text.char_indices().find(|(_, c)| {
            // A mark stays with what is before it.
            let here = at >= column && char_width(*c) > 0;
            at += char_width(*c);
            here
        });
        found.map_or(text.len(), |(i, _)| i)
    };
    &text[place(from)..place(to)]
}

/// A place in the text: the number of the line since the start, and the cell in it.
pub type Place = (usize, usize);

/// What one row of a window shows.
pub struct Row<'a> {
    pub row: usize,
    /// Of its first cell.
    pub place: Place,
    pub text: &'a str,
    /// Cell in this row.
    pub cursor: Option<usize>,
}

/// The text shown so far.
pub struct Screen {
    lines: VecDeque<Line>,
    /// How many lines at the start are gone.
    gone: usize,
    /// The line that is still being written: each cell with its marks.
    last: Vec<String>,
    column: usize,
    decoder: Decoder,
}

impl Default for Screen {
    fn default() -> Self {
        Self::new()
    }
}

impl Screen {
    pub const fn new() -> Self {
        Self {
            lines: VecDeque::new(),
            gone: 0,
            last: Vec::new(),
            column: 0,
            decoder: Decoder::new(),
        }
    }

    pub fn print(&mut self, text: &[u8]) {
        for &b in text {
            match b {
                b'\n' => self.new_line(),
                b'\t' => (self.column..(self.column / 8 + 1) * 8).for_each(|_| self.put(' ')),
                BACKSPACE => self.column = self.column.saturating_sub(1),
                CLEAR_SCREEN => {
                    self.gone += self.lines.len() + 1;
                    self.lines.clear();
                    self.last.clear();
                    self.column = 0;
                }
                b'\r' => self.column = 0,
                0..b' ' | DELETE => {}
                _ => {
                    if let Some(c) = self.decoder.push(b) {
                        self.put(c);
                    }
                }
            }
        }
    }

    fn put(&mut self, c: char) {
        if char_width(c) == 0 {
            const MAX_MARKS: usize = 24;
            let before = self.column.checked_sub(1).and_then(|i| self.last.get_mut(i));
            before.filter(|cell| cell.len() < MAX_MARKS).into_iter().for_each(|cell| cell.push(c));
            return;
        }
        if self.column >= MAX_LINE {
            self.new_line();
        }
        while self.last.len() <= self.column {
            self.last.push(" ".into());
        }
        let cell = &mut self.last[self.column];
        cell.clear();
        cell.push(c);
        self.column += 1;
    }

    fn new_line(&mut self) {
        if self.lines.len() == MAX_LINES {
            self.lines.pop_front();
            self.gone += 1;
        }
        let line = self.last_line();
        self.lines.push_back(line);
        self.last.clear();
        self.column = 0;
    }

    fn last_line(&self) -> Line {
        Line { text: self.last.concat(), width: self.last.len() }
    }

    /// Calls `f` for the rows of a window of the given size, wrapping long lines. `scroll`
    /// counts rows hidden below; the amount really used is returned.
    pub fn rows(&self, columns: usize, height: usize, scroll: usize, mut f: impl FnMut(Row)) -> usize {
        let last = self.last_line();
        // The cursor may be behind the end of the line.
        let end = last.width.max(self.column);
        let count = |width: usize| width / columns + 1;
        let total = self.lines.iter().map(|l| count(l.width)).sum::<usize>() + count(end);
        let scroll = scroll.min(total.saturating_sub(height));
        let first = total.saturating_sub(height + scroll);
        let mut row = 0;
        for (i, line) in self.lines.iter().chain([&last]).enumerate() {
            let is_last = i == self.lines.len();
            for part in 0..count(if is_last { end } else { line.width }) {
                if (first..first + height).contains(&row) {
                    let start = part * columns;
                    f(Row {
                        row: row - first,
                        place: (self.gone + i, start),
                        text: line.part(start, start + columns),
                        cursor: self.column.checked_sub(start).filter(|c| is_last && *c < columns),
                    });
                }
                row += 1;
            }
        }
        scroll
    }

    /// The text between two places, without the breaks of long lines.
    pub fn text(&self, from: Place, to: Place) -> String {
        let last = self.last_line();
        let mut text = String::new();
        for (i, line) in self.lines.iter().chain([&last]).enumerate() {
            let number = self.gone + i;
            if (from.0..=to.0).contains(&number) {
                if !text.is_empty() || number > from.0.max(self.gone) {
                    text.push('\n');
                }
                let start = if number == from.0 { from.1 } else { 0 };
                let end = if number == to.0 { to.1 } else { usize::MAX };
                text.push_str(line.part(start, end).trim_end());
            }
        }
        text
    }

    /// The word at a place, for a double click.
    pub fn word(&self, at: Place) -> (Place, Place) {
        let last = self.last_line();
        let line = self.lines.iter().chain([&last]).nth(at.0.wrapping_sub(self.gone));
        let Some(line) = line else { return (at, at) };
        let blank = |i: usize| line.part(i, i + 1).trim().is_empty();
        if at.1 >= line.width || blank(at.1) {
            return (at, at);
        }
        let start = (0..at.1).rev().find(|i| blank(*i)).map_or(0, |i| i + 1);
        let end = (at.1..line.width).find(|i| blank(*i)).unwrap_or(line.width);
        ((at.0, start), (at.0, end))
    }

    /// Lines so far, to see whether something was added.
    pub fn len(&self) -> usize {
        self.gone + self.lines.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0 && text_width(&self.last.concat()) == 0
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
            let alive = !self.gone.contains(&pid);
            if alive {
                self.ended.push(pid);
            }
            alive
        }
        fn echo(&mut self, text: &[u8]) {
            self.shown.extend_from_slice(text);
        }
    }

    fn shown(screen: &Screen) -> Vec<String> {
        let mut rows = Vec::new();
        screen.rows(80, 10, 0, |r| rows.push(r.text.trim_end().to_string()));
        rows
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
            input.read(reader, Reading::Line, &mut fake); // 1 is gone, so its line goes to 2.
        }
        typed(&mut input, &mut fake, &[PREVIOUS_LINE, PREVIOUS_LINE, PREVIOUS_LINE, b'!', b'\n']);
        input.read(4, Reading::Line, &mut fake);
        assert_eq!(
            fake.answers,
            [(2, b"ls\n".to_vec()), (3, b"second\n".to_vec()), (4, b"ls!\n".to_vec())]
        );
        let mut screen = Screen::new();
        screen.print(&fake.shown);
        assert_eq!(shown(&screen), ["ls", "second", "ls!", ""]);
    }

    #[test]
    fn interrupt_ends_the_program_or_gives_a_new_prompt() {
        let (mut input, mut fake) = (Input::new(), Fake::default());
        input.set_foreground(7, &9u32.to_le_bytes());
        input.read(1, Reading::Line, &mut fake);
        typed(&mut input, &mut fake, &[b'x', CTRL_C]);
        assert_eq!((fake.ended.len(), fake.answers.len()), (1, 0));
        typed(&mut input, &mut fake, &[CTRL_C]);
        assert_eq!(fake.answers, [(1, b"\n".to_vec())]);
    }

    #[test]
    fn secrets_are_not_shown_or_remembered() {
        let (mut input, mut fake) = (Input::new(), Fake::default());
        input.read(1, Reading::Secret, &mut fake);
        typed(&mut input, &mut fake, b"pasx\x08s\n");
        assert_eq!(fake.answers, [(1, b"pass\n".to_vec())]);
        assert_eq!(fake.shown, b"\n");
        input.read(2, Reading::Line, &mut fake);
        typed(&mut input, &mut fake, &[PREVIOUS_LINE, b'\n']);
        assert_eq!(fake.answers[1], (2, b"\n".to_vec()));
    }

    #[test]
    fn a_secret_is_asked_for_when_it_is_its_turn() {
        let (mut input, mut fake) = (Input::new(), Fake::default());
        input.read(2, Reading::Line, &mut fake);
        input.read_after(3, Reading::Secret, b"Password: ", &mut fake);
        typed(&mut input, &mut fake, b"ab");
        assert_eq!(fake.shown, b"ab");
        typed(&mut input, &mut fake, b"\npass\n");
        assert_eq!(fake.shown, b"ab\nPassword: \n");
        assert_eq!(fake.answers, [(2, b"ab\n".to_vec()), (3, b"pass\n".to_vec())]);
    }

    #[test]
    fn wraps_and_scrolls() {
        let mut screen = Screen::new();
        screen.print(b"abcdef\n1\n2\n3");
        let show = |scroll| {
            let mut rows = Vec::new();
            let used = screen.rows(4, 2, scroll, |r| rows.push((r.text.to_string(), r.cursor)));
            (used, rows)
        };
        assert_eq!(show(0), (0, vec![("2".to_string(), None), ("3".to_string(), Some(1))]));
        assert_eq!(show(99), (3, vec![("abcd".to_string(), None), ("ef".to_string(), None)]));
        assert_eq!(screen.text((0, 2), (2, 1)), "cdef\n1\n2");
        assert_eq!(screen.word((0, 3)), ((0, 0), (0, 6)));
        screen.print(b"\x0cnew");
        assert_eq!(shown(&screen), ["new"]);
        for i in 0..MAX_LINES + 10 {
            screen.print(format!("{i}\n").as_bytes());
        }
        assert_eq!(screen.lines.len(), MAX_LINES);
        let mut first = None;
        screen.rows(80, 1, usize::MAX, |r| first = Some((r.place.0, r.text.to_string())));
        assert_eq!(first.map(|f| f.1), Some("10".to_string()));
    }

    /// Whatever the user does, the screen must show the line and the cursor.
    #[test]
    fn shows_every_change() {
        let keys = [
            "a", "b ", "नि", "क्ष", "é", "e\u{301}", "\x01", "\x02", "\x02", "\x04x", "\x05", "\x06", "\x08", "\x0b", "\x15",
            "\x17", "\x10", "\x0e", "\n", "\x1b[A", "\x1b[D", "\x1b[C", "\x1b[3~", "\x1b[1;5C", "\x1bOH", "wort ",
        ];
        let mut input = Input::new();
        let mut n = 1u64;
        let mut screen = Screen::new();
        for _ in 0..20_000 {
            n = n.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            let mut fake = Fake::default();
            typed(&mut input, &mut fake, keys[(n >> 33) as usize % keys.len()].as_bytes());
            input.typed.clear();
            screen.print(&fake.shown);
            let line: String = input.edit.iter().collect();
            assert_eq!(screen.last.concat().trim_end(), line.trim_end().trim_start_matches(|c| char_width(c) == 0));
            assert_eq!(screen.column, width(&input.edit[..input.cursor]));
        }
    }

    #[test]
    fn edits_within_a_line() {
        let (mut input, mut fake) = (Input::new(), Fake::default());
        typed(&mut input, &mut fake, "echo wrld\x02\x02\x02o\x01\x1b[3~E\x05!\n".as_bytes());
        typed(&mut input, &mut fake, "one two  three\x17\x17\x1b[Dx\n".as_bytes());
        typed(&mut input, &mut fake, "नमस्ते\x08\x08\n".as_bytes());
        (1..=3).for_each(|r| input.read(r, Reading::Line, &mut fake));
        let answers: Vec<_> = fake.answers.iter().map(|a| core::str::from_utf8(&a.1).unwrap()).collect();
        assert_eq!(answers, ["Echo world!\n", "onex \n", "नमस्\n"]);
    }

    #[test]
    fn completes_names() {
        let (mut input, mut fake) = (Input::new(), Fake::default());
        // Before the shell reads, and for a program that cannot complete it.
        typed(&mut input, &mut fake, b"a\tb");
        assert_eq!((&input.edit[..], fake.answers.len()), (&['a'][..], 0));
        input.read(8, Reading::Line, &mut fake);
        typed(&mut input, &mut fake, b"\n");
        assert_eq!(fake.answers, [(8, b"ab\n".to_vec())]);
        (input, fake) = (Input::new(), Fake::default());
        typed(&mut input, &mut fake, b"p\tq");
        input.read(1, Reading::Edit, &mut fake);
        assert_eq!(fake.answers, [(1, b"p\t".to_vec())]);
        input.read_on(2, b"_", false, &mut fake);
        assert_eq!(input.edit, ['p', '_', 'q']);

        (input, fake) = (Input::new(), Fake::default());
        input.read(1, Reading::Edit, &mut fake);
        typed(&mut input, &mut fake, b"ab\x02\tX\n");
        assert_eq!(fake.answers, [(1, b"a\tb".to_vec())]);
        input.read_on(2, b"123", false, &mut fake);
        assert_eq!(fake.answers[1], (2, b"a123Xb\n".to_vec()));
        let mut screen = Screen::new();
        screen.print(&fake.shown);
        assert_eq!(shown(&screen), ["a123Xb", ""]);
        // Ctrl-C while the shell is still thinking.
        input.read(3, Reading::Edit, &mut fake);
        typed(&mut input, &mut fake, b"q\t\x03");
        input.read_on(4, b"", false, &mut fake);
        assert_eq!(fake.answers.last(), Some(&(4, b"\x03\n".to_vec())));
    }

    #[test]
    fn interrupts_the_innermost_programs() {
        let (mut input, mut fake) = (Input::new(), Fake::default());
        let pids = |p: &[u32]| p.iter().flat_map(|p| p.to_le_bytes()).collect::<Vec<u8>>();
        fake.gone = vec![22];
        input.set_foreground(1, &pids(&[10]));
        input.set_foreground(10, &pids(&[20, 21]));
        input.set_foreground(20, &pids(&[22]));
        input.watch(77, &mut fake);
        typed(&mut input, &mut fake, &[CTRL_C]);
        assert_eq!(fake.ended, [20, 21]);
        typed(&mut input, &mut fake, &[CTRL_C]);
        assert_eq!(fake.ended, [20, 21, 10]);
        assert!(fake.answers.is_empty());
        typed(&mut input, &mut fake, &[CTRL_C]);
        assert_eq!(fake.answers, [(77, Vec::new())]);
        input.set_foreground(1, &pids(&[10]));
        input.set_foreground(10, &pids(&[20]));
        input.set_foreground(1, &pids(&[11]));
        typed(&mut input, &mut fake, &[CTRL_C]);
        assert_eq!(fake.ended.last(), Some(&11));
        assert!(input.foreground.is_empty());
    }
}
