//! The text editor's document: lines, cursor, selection, undo. Every change goes through
//! [`Text::replace`], which is what makes undo simple.

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

/// How many cells a character takes where all are equally wide: none if it is drawn over
/// the one before.
pub fn char_width(c: char) -> usize {
    let nothing = matches!(c,
        '\u{300}'..='\u{36F}' | '\u{483}'..='\u{489}' | '\u{591}'..='\u{5BD}' | '\u{610}'..='\u{61A}'
        | '\u{64B}'..='\u{65F}' | '\u{900}'..='\u{902}' | '\u{93A}' | '\u{93C}' | '\u{941}'..='\u{948}'
        | '\u{94D}' | '\u{951}'..='\u{957}' | '\u{962}'..='\u{963}' | '\u{1AB0}'..='\u{1AFF}'
        | '\u{1DC0}'..='\u{1DFF}' | '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}'
        | '\u{2060}'..='\u{2064}' | '\u{20D0}'..='\u{20FF}' | '\u{FE00}'..='\u{FE0F}'
        | '\u{FE20}'..='\u{FE2F}' | '\u{FEFF}');
    !nothing as usize
}

pub fn text_width(text: &str) -> usize {
    text.chars().map(char_width).sum()
}

/// Whether the cursor should not stop before it, because it belongs to the letter before.
pub fn is_mark(c: char) -> bool {
    char_width(c) == 0 || matches!(c, '\u{903}' | '\u{93B}' | '\u{93E}'..='\u{940}' | '\u{949}'..='\u{94F}')
}

/// How many bytes at the start of a text have to be drawn together: a letter with its
/// signs, and in Devanagari with the letters it is joined to.
pub fn syllable(text: &str) -> usize {
    let mut chars = text.char_indices();
    let mut last = chars.next().map_or(' ', |(_, c)| c);
    for (i, c) in chars {
        let joined = last == '\u{94D}' && matches!(c, '\u{915}'..='\u{939}' | '\u{958}'..='\u{95F}');
        if !joined && !is_mark(c) {
            return i;
        }
        // Joiners in between change nothing.
        if !matches!(c, '\u{200C}' | '\u{200D}') {
            last = c;
        }
    }
    text.len()
}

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
    WordLeft,
    WordRight,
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
    /// Column that moving up and down tries to keep, in cells.
    column: Option<usize>,
    undo: Vec<Change>,
    redo: Vec<Change>,
    /// Whether typing continues the last undo step.
    typing: bool,
    /// The first line that is different since [`Text::take_changed`].
    changed: usize,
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
            changed: 0,
        }
    }

    pub fn take_changed(&mut self) -> usize {
        core::mem::replace(&mut self.changed, usize::MAX)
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
        self.changed = self.changed.min(from.line);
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
        let one_letter = removed.is_empty() && text.chars().count() == 1 && text != "\n" && text != " ";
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

    /// Takes away only the last sign of a letter that has several.
    pub fn backspace(&mut self) {
        let Pos { line, at } = self.cursor;
        match self.lines[line][..at].chars().next_back() {
            Some(c) if self.selection().is_none() => {
                self.change(Pos { line, at: at - c.len_utf8() }, self.cursor, "");
            }
            _ => self.erase(Move::Left),
        }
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

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    fn jump(&mut self, to: Pos) {
        self.cursor = to;
        self.anchor = None;
        self.column = None;
        self.typing = false;
    }

    fn chars_before(&self, p: Pos) -> usize {
        text_width(&self.lines[p.line][..p.at])
    }

    /// The position `column` cells into `line`, or its end.
    pub fn at_column(&self, line: usize, column: usize) -> Pos {
        let line = line.min(self.lines.len() - 1);
        let text = &self.lines[line];
        let mut before = 0;
        let found = text.char_indices().find(|(_, c)| {
            let here = before >= column && !is_mark(*c);
            before += char_width(*c);
            here
        });
        Pos { line, at: found.map_or(text.len(), |(i, _)| i) }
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
            Move::Left => match text[..at].char_indices().next_back() {
                Some(_) => {
                    let start = text[..at].char_indices().rev().find(|(_, c)| !is_mark(*c));
                    Pos { line, at: start.map_or(0, |(i, _)| i) }
                }
                None if line > 0 => end(line - 1),
                None => self.cursor,
            },
            Move::Right => match text[at..].chars().next() {
                Some(_) => {
                    let next = text[at..].char_indices().skip(1).find(|(_, c)| !is_mark(*c));
                    Pos { line, at: next.map_or(text.len(), |(i, _)| at + i) }
                }
                None if line < last => Pos { line: line + 1, at: 0 },
                None => self.cursor,
            },
            Move::WordLeft => {
                let word = text[..at].trim_end_matches(|c| !is_word(c));
                match word.char_indices().rev().find(|(_, c)| !is_word(*c)) {
                    _ if word.is_empty() && line > 0 && at == 0 => end(line - 1),
                    Some((i, c)) => Pos { line, at: i + c.len_utf8() },
                    None => Pos { line, at: 0 },
                }
            }
            Move::WordRight => {
                let rest = text[at..].trim_start_matches(|c| !is_word(c));
                let after = rest.trim_start_matches(is_word);
                match line < last && at == text.len() {
                    true => Pos { line: line + 1, at: 0 },
                    false => Pos { line, at: text.len() - after.len() },
                }
            }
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

    pub fn select(&mut self, (from, to): (Pos, Pos)) {
        self.place(from, false);
        self.place(to, true);
    }

    /// The word around `at`, or nothing.
    pub fn word_at(&self, at: Pos) -> (Pos, Pos) {
        let text = &self.lines[at.line];
        let start = text[..at.at].trim_end_matches(is_word).len();
        let end = text.len() - text[at.at..].trim_start_matches(is_word).len();
        (Pos { line: at.line, at: start }, Pos { line: at.line, at: end })
    }

    /// The first place of `what` at or after `from`, and then from the start; or, if
    /// `back`, the last one before it. Capital letters count only if there are some in
    /// `what`.
    pub fn find(&self, what: &str, from: Pos, back: bool) -> Option<(Pos, Pos)> {
        if what.is_empty() {
            return None;
        }
        let exact = what.chars().any(char::is_uppercase);
        let count = self.lines.len();
        // The line of the cursor comes twice: for what is after and what is before it.
        for i in 0..=count {
            let line = if back { from.line + 2 * count - i } else { from.line + i } % count;
            let text = &self.lines[line];
            let mut hits = text.char_indices().map(|(at, _)| at).filter(|at| match (i, back) {
                (0, false) => *at >= from.at,
                (0, true) => *at < from.at,
                _ => true,
            });
            let fits = |at: &usize| found_at(&text[*at..], what, exact).is_some();
            let hit = if back { hits.filter(fits).last() } else { hits.find(fits) };
            if let Some(at) = hit {
                let len = found_at(&text[at..], what, exact).unwrap_or(0);
                return Some((Pos { line, at }, Pos { line, at: at + len }));
            }
        }
        None
    }

    /// How often `what` is there, and which of them starts at `at`, counted from 1.
    pub fn count(&self, what: &str, at: Pos) -> (usize, usize) {
        let exact = what.chars().any(char::is_uppercase);
        let (mut count, mut number) = (0, 0);
        for (line, text) in self.lines.iter().enumerate() {
            let mut from = 0;
            while let Some((start, len)) = find_in(&text[from..], what, exact) {
                count += 1;
                if (Pos { line, at: from + start }) == at {
                    number = count;
                }
                from += start + len;
            }
        }
        (count, number)
    }

    /// In one step, which can be undone. Returns how many there were.
    pub fn replace_all(&mut self, what: &str, with: &str) -> usize {
        let exact = what.chars().any(char::is_uppercase);
        let mut count = 0;
        let mut new = String::new();
        for (i, line) in self.lines.iter().enumerate() {
            if i > 0 {
                new.push('\n');
            }
            let mut rest = &line[..];
            while let Some((start, len)) = find_in(rest, what, exact) {
                new.push_str(&rest[..start]);
                new.push_str(with);
                rest = &rest[start + len..];
                count += 1;
            }
            new.push_str(rest);
        }
        if count > 0 {
            let cursor = self.cursor;
            let last = self.lines.len() - 1;
            self.change(Pos::default(), Pos { line: last, at: self.lines[last].len() }, &new);
            let column = self.lines.get(cursor.line).map_or(0, |l| l.floor_char_boundary(cursor.at));
            let line = cursor.line.min(self.lines.len() - 1);
            self.jump(Pos { line, at: column.min(self.lines[line].len()) });
        }
        count
    }

    pub fn select_all(&mut self) {
        self.place(Pos::default(), false);
        self.go(Move::End, true);
    }
}

/// Where in a line `what` is, by the rules of [`Text::find`].
pub fn hits(line: &str, what: &str) -> Vec<(usize, usize)> {
    let exact = what.chars().any(char::is_uppercase);
    let mut all = Vec::new();
    let mut from = 0;
    while let Some((start, len)) = find_in(&line[from..], what, exact) {
        all.push((from + start, from + start + len));
        from += start + len;
    }
    all
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || is_mark(c)
}

/// Length of what fits to `what` at the start of `text`.
fn found_at(text: &str, what: &str, exact: bool) -> Option<usize> {
    if exact {
        return text.starts_with(what).then_some(what.len());
    }
    let mut rest = text.chars();
    for w in what.chars().flat_map(char::to_lowercase) {
        // Letters whose small form has several characters are not found; they are very rare.
        if !rest.next()?.to_lowercase().eq([w]) {
            return None;
        }
    }
    Some(text.len() - rest.as_str().len())
}

/// Place and length of the first `what`.
fn find_in(text: &str, what: &str, exact: bool) -> Option<(usize, usize)> {
    if what.is_empty() {
        return None;
    }
    text.char_indices().find_map(|(i, _)| Some((i, found_at(&text[i..], what, exact)?)))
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
    fn letters_with_signs() {
        let mut t = Text::new("नमस्ते é");
        t.go(Move::Right, false);
        t.go(Move::Right, false);
        assert_eq!(t.cursor.at, 6);
        t.go(Move::Right, false);
        assert_eq!(&t.content()[6..t.cursor.at], "स्");
        t.delete();
        assert_eq!(t.content(), "नमस् é");
        t.backspace();
        assert_eq!(t.content(), "नमस é");
        assert_eq!((text_width("नमस्ते"), text_width("कि")), (4, 2));
        let t = Text::new("किताब");
        assert_eq!(t.at_column(0, 1).at, 6); // Not between a letter and its vowel.
    }

    #[test]
    fn syllables() {
        let mut text = "नमस्तेक्षिae\u{301}";
        let mut parts = Vec::new();
        while !text.is_empty() {
            let (first, rest) = text.split_at(syllable(text));
            parts.push(first);
            text = rest;
        }
        assert_eq!(parts, ["न", "म", "स्ते", "क्षि", "a", "e\u{301}"]);
        assert_eq!(syllable(""), 0);
    }

    #[test]
    fn finds_and_replaces() {
        let mut t = Text::new("Ab ab\nxabAB\nÄb äb");
        let at = |line, at| Pos { line, at };
        assert_eq!(t.find("ab", at(0, 0), false), Some((at(0, 0), at(0, 2))));
        assert_eq!(t.find("ab", at(0, 1), false), Some((at(0, 3), at(0, 5))));
        assert_eq!(t.find("AB", at(0, 0), false), Some((at(1, 3), at(1, 5))));
        assert_eq!(t.find("ab", at(1, 4), false), Some((at(0, 0), at(0, 2)))); // From the start.
        assert_eq!(t.find("ab", at(0, 3), true), Some((at(0, 0), at(0, 2))));
        assert_eq!(t.find("ab", at(0, 0), true), Some((at(1, 3), at(1, 5))));
        assert_eq!(t.find("ÄB", at(0, 0), false), None);
        assert_eq!(t.find("äb", at(2, 1 + 1), false), Some((at(2, 4), at(2, 7))));
        assert_eq!((t.find("", at(0, 0), false), t.find("zz", at(1, 1), true)), (None, None));
        assert_eq!(t.count("ab", at(1, 1)), (4, 3));
        assert_eq!(t.replace_all("ab", "c"), 4);
        assert_eq!(t.content(), "c c\nxcc\nÄb äb");
        assert!(t.undo());
        assert_eq!(t.content(), "Ab ab\nxabAB\nÄb äb");
    }

    #[test]
    fn moves_by_words() {
        let mut t = Text::new("fn main_x() {\nनमस्ते दुनिया");
        let mut stops = Vec::new();
        for _ in 0..6 {
            t.go(Move::WordRight, false);
            stops.push((t.cursor.line, t.cursor.at));
        }
        assert_eq!(stops, [(0, 2), (0, 9), (0, 13), (1, 0), (1, 18), (1, 37)]);
        t.go(Move::WordLeft, false);
        assert_eq!(t.cursor.at, 19);
        assert_eq!(t.word_at(Pos { line: 0, at: 5 }), (Pos { line: 0, at: 3 }, Pos { line: 0, at: 9 }));
    }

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
