//! The text editor's document: lines, cursor, selection, undo. Every change goes through
//! [`Text::replace`], which is what makes undo simple.

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

/// Line, and byte position in it (always on a character boundary).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub struct Pos {
    pub line: usize,
    pub at: usize,
}

struct Change {
    start: Pos,
    removed: String,
    added: String,
    /// Cursor before the change.
    cursor: Pos,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Move {
    Left,
    Right,
    Up(usize),
    Down(usize),
    LineStart,
    LineEnd,
    Start,
    End,
}

const MAX_UNDO: usize = 500;

pub struct Text {
    lines: Vec<String>,
    pub cursor: Pos,
    /// The other end of the selection.
    anchor: Option<Pos>,
    /// Column that moving up and down tries to keep, in characters.
    column: Option<usize>,
    undo: Vec<Change>,
    redo: Vec<Change>,
    /// Whether typing continues the last undo step.
    typing: bool,
}

/// Where text inserted at `start` ends.
fn end_of(start: Pos, text: &str) -> Pos {
    match text.rfind('\n') {
        None => Pos {
            line: start.line,
            at: start.at + text.len(),
        },
        Some(last) => Pos {
            line: start.line + text.matches('\n').count(),
            at: text.len() - last - 1,
        },
    }
}

impl Text {
    pub fn new(content: &str) -> Self {
        Self {
            lines: content.split('\n').map(String::from).collect(),
            cursor: Pos::default(),
            anchor: None,
            column: None,
            undo: Vec::new(),
            redo: Vec::new(),
            typing: false,
        }
    }

    pub fn lines(&self) -> &[String] {
        &self.lines
    }

    pub fn content(&self) -> String {
        self.lines.join("\n")
    }

    pub fn selection(&self) -> Option<(Pos, Pos)> {
        let a = self.anchor.filter(|a| *a != self.cursor)?;
        Some((a.min(self.cursor), a.max(self.cursor)))
    }

    pub fn between(&self, (from, to): (Pos, Pos)) -> String {
        if from.line == to.line {
            return self.lines[from.line][from.at..to.at].into();
        }
        let mut text = String::from(&self.lines[from.line][from.at..]);
        for line in &self.lines[from.line + 1..to.line] {
            text.push('\n');
            text.push_str(line);
        }
        text.push('\n');
        text.push_str(&self.lines[to.line][..to.at]);
        text
    }

    /// Replaces a range without recording it; returns the old text and the new end.
    fn replace(&mut self, from: Pos, to: Pos, text: &str) -> (String, Pos) {
        let removed = self.between((from, to));
        let mut joined = String::from(&self.lines[from.line][..from.at]);
        joined.push_str(text);
        joined.push_str(&self.lines[to.line][to.at..]);
        let new = joined.split('\n').map(String::from);
        self.lines.splice(from.line..=to.line, new);
        (removed, end_of(from, text))
    }

    fn change(&mut self, from: Pos, to: Pos, text: &str) {
        let cursor = self.cursor;
        let (removed, end) = self.replace(from, to, text);
        self.cursor = end;
        self.anchor = None;
        self.column = None;
        self.redo.clear();
        let one_letter = removed.is_empty() && text.len() == 1 && text != "\n" && text != " ";
        match self.undo.last_mut() {
            Some(last) if self.typing && one_letter && end_of(last.start, &last.added) == from => {
                last.added.push_str(text)
            }
            _ => {
                if self.undo.len() == MAX_UNDO {
                    self.undo.remove(0);
                }
                self.undo.push(Change {
                    start: from,
                    removed,
                    added: text.into(),
                    cursor,
                });
            }
        }
        self.typing = one_letter;
    }

    /// Types or pastes `text` over the selection.
    pub fn insert(&mut self, text: &str) {
        let (from, to) = self.selection().unwrap_or((self.cursor, self.cursor));
        if from != to || !text.is_empty() {
            self.change(from, to, text);
        }
    }

    pub fn backspace(&mut self) {
        self.erase(Move::Left);
    }

    pub fn delete(&mut self) {
        self.erase(Move::Right);
    }

    fn erase(&mut self, towards: Move) {
        let other = self.target(towards);
        let (from, to) = self
            .selection()
            .unwrap_or((other.min(self.cursor), other.max(self.cursor)));
        if from != to {
            self.change(from, to, "");
        }
    }

    pub fn undo(&mut self) -> bool {
        let Some(c) = self.undo.pop() else { return false };
        self.replace(c.start, end_of(c.start, &c.added), &c.removed);
        self.jump(c.cursor);
        self.redo.push(c);
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(c) = self.redo.pop() else { return false };
        let (_, end) = self.replace(c.start, end_of(c.start, &c.removed), &c.added);
        self.jump(end);
        self.undo.push(c);
        true
    }

    fn jump(&mut self, to: Pos) {
        self.cursor = to;
        self.anchor = None;
        self.column = None;
        self.typing = false;
    }

    fn chars_before(&self, p: Pos) -> usize {
        self.lines[p.line][..p.at].chars().count()
    }

    /// The position `column` characters into `line`, or its end.
    pub fn at_column(&self, line: usize, column: usize) -> Pos {
        let line = line.min(self.lines.len() - 1);
        let text = &self.lines[line];
        let at = text.char_indices().nth(column).map_or(text.len(), |(i, _)| i);
        Pos { line, at }
    }

    fn target(&self, m: Move) -> Pos {
        let Pos { line, at } = self.cursor;
        let text = &self.lines[line];
        let last = self.lines.len() - 1;
        let end = |line: usize| Pos {
            line,
            at: self.lines[line].len(),
        };
        let column = || self.column.unwrap_or_else(|| self.chars_before(self.cursor));
        match m {
            Move::Left => match text[..at].chars().next_back() {
                Some(c) => Pos {
                    line,
                    at: at - c.len_utf8(),
                },
                None if line > 0 => end(line - 1),
                None => self.cursor,
            },
            Move::Right => match text[at..].chars().next() {
                Some(c) => Pos {
                    line,
                    at: at + c.len_utf8(),
                },
                None if line < last => Pos { line: line + 1, at: 0 },
                None => self.cursor,
            },
            Move::Up(_) if line == 0 => Pos::default(),
            Move::Up(n) => self.at_column(line.saturating_sub(n), column()),
            Move::Down(_) if line == last => end(last),
            Move::Down(n) => self.at_column(line + n, column()),
            Move::LineStart => Pos { line, at: 0 },
            Move::LineEnd => end(line),
            Move::Start => Pos::default(),
            Move::End => end(last),
        }
    }

    pub fn go(&mut self, m: Move, select: bool) {
        let column = matches!(m, Move::Up(_) | Move::Down(_))
            .then(|| self.column.unwrap_or_else(|| self.chars_before(self.cursor)));
        let to = match (m, self.selection()) {
            // Without Shift, Left and Right first collapse the selection.
            (Move::Left, Some((from, _))) if !select => from,
            (Move::Right, Some((_, to))) if !select => to,
            _ => self.target(m),
        };
        self.place(to, select);
        self.column = column;
    }

    /// Puts the cursor at `to`, extending the selection if `select`.
    pub fn place(&mut self, to: Pos, select: bool) {
        self.anchor = select.then(|| self.anchor.unwrap_or(self.cursor));
        self.cursor = to;
        self.column = None;
        self.typing = false;
    }

    pub fn select_all(&mut self) {
        self.place(Pos::default(), false);
        self.go(Move::End, true);
    }
}

impl Default for Text {
    fn default() -> Self {
        Self {
            lines: vec![String::new()],
            ..Self::new("")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typing_is_one_undo_step_per_word() {
        let mut t = Text::new("");
        "one two".chars().for_each(|c| t.insert(c.encode_utf8(&mut [0; 4])));
        t.insert("\n");
        assert_eq!(t.content(), "one two\n");
        let mut seen = Vec::new();
        while t.undo() {
            seen.push(t.content());
        }
        assert_eq!(seen, ["one two", "one ", "one", ""]);
        while t.redo() {}
        assert_eq!(t.content(), "one two\n");
    }

    #[test]
    fn moves_over_lines_and_wide_characters() {
        let mut t = Text::new("aé中\nx\nlong line");
        t.go(Move::LineEnd, false);
        t.go(Move::Down(1), false);
        t.go(Move::Down(1), false);
        assert_eq!(t.cursor, Pos { line: 2, at: 3 }); // The column survives a short line.
        t.go(Move::Start, false);
        (0..3).for_each(|_| t.go(Move::Right, true));
        assert_eq!(t.between(t.selection().unwrap()), "aé中");
        t.insert("");
        t.delete();
        assert_eq!(t.content(), "x\nlong line");
    }

    /// Random edits against a plain string, then all of them undone and redone.
    #[test]
    fn matches_a_plain_string_and_undoes_everything() {
        let mut seed = 0x1234_5678_9ABCu64;
        let mut rnd = |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 9) as usize % n
        };
        let start = "héllo\nwörld\n\nend";
        let mut t = Text::new(start);
        let mut plain = String::from(start);
        let index = |t: &Text, p: Pos| {
            t.lines()[..p.line].iter().map(|l| l.len() + 1).sum::<usize>() + p.at
        };
        for _ in 0..400 {
            let to = t.at_column(rnd(t.lines().len()), rnd(8));
            t.place(to, rnd(3) == 0);
            let (from, to) = t.selection().unwrap_or((t.cursor, t.cursor));
            let (a, b) = (index(&t, from), index(&t, to));
            match rnd(4) {
                0 if a == b => {
                    if let Some(c) = plain[..a].chars().next_back() {
                        plain.replace_range(a - c.len_utf8()..a, "");
                    }
                    t.backspace();
                }
                _ => {
                    let new = ["x", "\n", "é\nz", "", "ab c"][rnd(5)];
                    plain.replace_range(a..b, new);
                    t.insert(new);
                }
            }
            assert_eq!(t.content(), plain);
        }
        while t.undo() {}
        assert_eq!(t.content(), start);
        while t.redo() {}
        assert_eq!(t.content(), plain);
    }
}
