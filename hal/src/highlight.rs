//! Colors for the text of programs and the like. It works line by line and knows just
//! enough of each language to tell words, texts and comments apart.

use alloc::vec::Vec;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Plain,
    Keyword,
    /// Of a type or a function.
    Name,
    Number,
    Text,
    Comment,
}

/// What goes on from one line to the next.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum State {
    #[default]
    Normal,
    /// In a comment, which can hold others in some languages.
    Comment(u8),
    /// In a text that ends with the entry of this number in [`Language::long`].
    Text(u8),
}

pub struct Language {
    /// Ends of file names.
    names: &'static [&'static str],
    keywords: &'static [&'static str],
    /// Start of a comment up to the end of the line.
    comment: &'static [&'static str],
    /// Start and end of longer comments.
    block: Option<(&'static str, &'static str)>,
    nested: bool,
    quotes: &'static str,
    /// Marks at both ends of texts that may have several lines.
    long: &'static [&'static str],
    /// Whether capital letters do not matter in keywords.
    any_case: bool,
}

const NONE: Language = Language {
    names: &[],
    keywords: &[],
    comment: &[],
    block: None,
    nested: false,
    quotes: "\"'",
    long: &[],
    any_case: false,
};

static LANGUAGES: [Language; 9] = [
    Language {
        names: &["rs"],
        keywords: &[
            "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else", "enum",
            "extern", "false", "fn", "for", "if", "impl", "in", "let", "loop", "match", "mod",
            "move", "mut", "pub", "ref", "return", "self", "Self", "static", "struct", "super",
            "trait", "true", "type", "unsafe", "use", "where", "while",
        ],
        comment: &["//"],
        block: Some(("/*", "*/")),
        nested: true,
        quotes: "\"",
        ..NONE
    },
    Language {
        names: &["py"],
        keywords: &[
            "and", "as", "assert", "async", "await", "break", "class", "continue", "def", "del",
            "elif", "else", "except", "False", "finally", "for", "from", "global", "if", "import",
            "in", "is", "lambda", "None", "nonlocal", "not", "or", "pass", "raise", "return",
            "self", "True", "try", "while", "with", "yield",
        ],
        comment: &["#"],
        long: &["\"\"\"", "'''"],
        ..NONE
    },
    Language {
        names: &["c", "h", "cpp", "cc", "hpp", "java", "cs", "go", "swift", "kt", "S"],
        keywords: &[
            "auto", "bool", "boolean", "break", "case", "catch", "char", "class", "const",
            "continue", "default", "defer", "delete", "do", "double", "else", "enum", "extends",
            "extern", "false", "final", "float", "for", "func", "goto", "if", "implements",
            "import", "inline", "int", "interface", "long", "namespace", "new", "nil", "null",
            "nullptr", "package", "private", "protected", "public", "range", "return", "short",
            "signed", "sizeof", "static", "struct", "switch", "template", "this", "throw", "true",
            "try", "type", "typedef", "union", "unsigned", "using", "var", "virtual", "void",
            "volatile", "while", "#define", "#else", "#endif", "#if", "#ifdef", "#ifndef",
            "#include",
        ],
        comment: &["//"],
        block: Some(("/*", "*/")),
        ..NONE
    },
    Language {
        names: &["js", "ts", "mjs", "jsx", "tsx", "json"],
        keywords: &[
            "async", "await", "break", "case", "catch", "class", "const", "continue", "default",
            "delete", "do", "else", "export", "extends", "false", "finally", "for", "from",
            "function", "if", "import", "in", "instanceof", "interface", "let", "new", "null",
            "of", "return", "static", "super", "switch", "this", "throw", "true", "try", "type",
            "typeof", "undefined", "var", "void", "while", "yield",
        ],
        comment: &["//"],
        block: Some(("/*", "*/")),
        long: &["`"],
        ..NONE
    },
    Language {
        names: &["sh", "profile", "bash", "zsh"],
        keywords: &[
            "alias", "break", "case", "cd", "continue", "do", "done", "echo", "elif", "else",
            "esac", "exit", "export", "fi", "for", "function", "if", "in", "read", "return",
            "source", "test", "then", "unset", "until", "while",
        ],
        comment: &["#"],
        long: &["\"", "'"],
        quotes: "",
        ..NONE
    },
    Language {
        names: &["toml", "ini", "cfg", "conf", "yaml", "yml", "lock"],
        keywords: &["true", "false", "null", "yes", "no"],
        comment: &["#", ";"],
        long: &["\"\"\"", "'''"],
        ..NONE
    },
    Language {
        names: &["html", "htm", "xml", "svg"],
        block: Some(("<!--", "-->")),
        keywords: &[
            "a", "body", "button", "div", "form", "h1", "h2", "h3", "head", "html", "img",
            "input", "li", "link", "meta", "p", "path", "script", "span", "style", "svg", "table",
            "td", "th", "title", "tr", "ul", "!doctype",
        ],
        any_case: true,
        quotes: "\"",
        ..NONE
    },
    Language {
        names: &["css"],
        block: Some(("/*", "*/")),
        keywords: &["@media", "@import", "@font-face", "!important", "none", "auto", "inherit"],
        ..NONE
    },
    Language {
        names: &["sql"],
        keywords: &[
            "and", "as", "by", "create", "delete", "drop", "from", "group", "having", "in",
            "insert", "into", "join", "key", "left", "limit", "not", "null", "on", "or", "order",
            "primary", "select", "set", "table", "update", "values", "where",
        ],
        comment: &["--"],
        block: Some(("/*", "*/")),
        any_case: true,
        ..NONE
    },
];

/// The language of a file, by its name.
pub fn language(name: &str) -> Option<&'static Language> {
    let end = name.rsplit('.').next().filter(|e| e.len() < name.len())?;
    LANGUAGES.iter().find(|l| l.names.iter().any(|n| n.eq_ignore_ascii_case(end) && (*n != "S" || end == "S")))
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

impl Language {
    /// Splits a line. Each part is where it ends and what it is; `state` is what the line
    /// before has left, and becomes what this one leaves.
    pub fn line(&self, line: &str, state: &mut State) -> Vec<(usize, Kind)> {
        let mut parts: Vec<(usize, Kind)> = Vec::new();
        let mut add = |end: usize, kind: Kind| match parts.last_mut() {
            Some(last) if last.1 == kind => last.0 = end,
            Some(last) if last.0 == end => {}
            _ => parts.push((end, kind)),
        };
        let mut at = 0;
        while at < line.len() {
            let rest = &line[at..];
            match *state {
                State::Comment(depth) => {
                    let (start, end) = self.block.unwrap_or(("", "\n"));
                    let closes = rest.find(end);
                    let opens = rest.find(start).filter(|o| self.nested && closes.is_none_or(|c| *o < c));
                    (at, *state) = match (opens, closes) {
                        (Some(o), _) => (at + o + start.len(), State::Comment(depth.saturating_add(1))),
                        (None, Some(c)) if depth > 1 => (at + c + end.len(), State::Comment(depth - 1)),
                        (None, Some(c)) => (at + c + end.len(), State::Normal),
                        (None, None) => (line.len(), *state),
                    };
                    add(at, Kind::Comment);
                    continue;
                }
                State::Text(which) => {
                    let end = self.long.get(which as usize).copied().unwrap_or("\n");
                    let length = text_end(rest, end);
                    at += length.unwrap_or(rest.len());
                    *state = if length.is_some() { State::Normal } else { *state };
                    add(at, Kind::Text);
                    continue;
                }
                State::Normal => {}
            }
            let first = rest.chars().next().unwrap_or(' ');
            let after_blank = at == 0 || line[..at].ends_with(char::is_whitespace);
            // `#` within a word, as in `$#`, starts nothing.
            if self.comment.iter().any(|c| rest.starts_with(c) && (*c != "#" && *c != ";" || after_blank)) {
                add(line.len(), Kind::Comment);
                break;
            }
            if let Some((start, _)) = self.block.filter(|(start, _)| rest.starts_with(start)) {
                *state = State::Comment(1);
                at += start.len();
                add(at, Kind::Comment);
                continue;
            }
            if let Some(i) = self.long.iter().position(|l| rest.starts_with(l)) {
                *state = State::Text(i as u8);
                at += self.long[i].len();
                add(at, Kind::Text);
                continue;
            }
            if self.quotes.contains(first) {
                let mark = &rest[..1];
                at += 1 + text_end(&rest[1..], mark).unwrap_or(rest.len() - 1);
                add(at, Kind::Text);
                continue;
            }
            if first.is_ascii_digit() {
                let number = |(i, c): (usize, char)| {
                    !is_word(c) && !(c == '.' && rest[i + 1..].starts_with(|n: char| n.is_ascii_digit()))
                };
                at += rest.char_indices().find(|p| number(*p)).map_or(rest.len(), |(i, _)| i);
                add(at, Kind::Number);
                continue;
            }
            let special = matches!(first, '#' | '@' | '!') && rest[1..].starts_with(is_word);
            if is_word(first) || special {
                let begin = first.len_utf8();
                let word = begin + rest[begin..].find(|c| !is_word(c)).unwrap_or(rest.len() - begin);
                // `@font-face`
                let word = word + if first == '@' { rest[word..].find(|c| !is_word(c) && c != '-').unwrap_or(rest.len() - word) } else { 0 };
                let text = &rest[..word];
                let known = |k: &&str| if self.any_case { k.eq_ignore_ascii_case(text) } else { **k == *text };
                let kind = if self.keywords.iter().any(known) {
                    Kind::Keyword
                } else if special {
                    at += begin;
                    add(at, Kind::Plain);
                    continue;
                } else if rest[word..].starts_with('(') || rest[word..].starts_with("!(") || first.is_uppercase() {
                    Kind::Name
                } else {
                    Kind::Plain
                };
                at += word;
                add(at, kind);
                continue;
            }
            at += first.len_utf8();
            add(at, Kind::Plain);
        }
        parts
    }
}

/// Length of a text up to and with its end mark, which counts only without `\` before it.
fn text_end(text: &str, end: &str) -> Option<usize> {
    let mut chars = text.char_indices();
    while let Some((i, c)) = chars.next() {
        if c == '\\' {
            chars.next();
        } else if text[i..].starts_with(end) {
            return Some(i + end.len());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::format;
    use std::string::String;

    fn show(name: &str, lines: &[&str]) -> String {
        let language = language(name).unwrap();
        let mut state = State::Normal;
        let mut all = String::new();
        for line in lines {
            let mut from = 0;
            for (end, kind) in language.line(line, &mut state) {
                let text = &line[from..end];
                match kind {
                    Kind::Plain => all += text,
                    k => all += &format!("<{}{text}>", &format!("{k:?}")[..1]),
                }
                from = end;
            }
            assert_eq!(from, line.len());
        }
        all
    }

    #[test]
    fn colors_programs() {
        assert_eq!(
            show("a.rs", &["let x: Vec<u8> = f(\"a\\\"b\", 0x1F, 1.5)..2; // न", "/* a /* b */ c", "d */ 'a fn"]),
            "<Klet> x: <NVec><u8> = <Nf>(<T\"a\\\"b\">, <N0x1F>, <N1.5>)..<N2>; <C// न><C/* a /* b */ c><Cd */> 'a <Kfn>"
        );
        assert_eq!(
            show("a.py", &["def f(): # x", "  '''a", "b''' + 'c'", "x = 'open"]),
            "<Kdef> <Nf>(): <C# x>  <T'''a><Tb'''> + <T'c'>x = <T'open>"
        );
        assert_eq!(show(".profile", &["if a $#; then echo \"b", "c\" #d"]), "<Kif> a $#; <Kthen> <Kecho> <T\"b><Tc\"> <C#d>");
        assert_eq!(show("x.HTML", &["<Div a=\"b\"><!-- c", "--> d"]), "<<KDiv> <Ka>=<T\"b\">><C<!-- c><C-->> d");
        assert_eq!(show("a.c", &["#include <a.h>", "#pragma x"]), "<K#include> <a.h>#pragma x");
        assert!(language("a.txt").is_none() && language("rs").is_none() && language("").is_none());
    }

    #[test]
    fn takes_anything() {
        let bits = ["\"", "'", "\\", "/*", "*/", "//", "#", "न", "a", "1", ".", "\"\"\"", "`", "@", "!", " ", "<!--", "é("];
        let mut n = 7u64;
        for i in 0..20_000 {
            let mut text = String::new();
            for _ in 0..8 {
                n = n.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                text += bits[(n >> 33) as usize % bits.len()];
            }
            let mut state = [State::Normal, State::Comment(1), State::Text(0)][i % 3];
            let parts = LANGUAGES[i % 9].line(&text, &mut state);
            assert_eq!(parts.last().unwrap().0, text.len());
            assert!(parts.windows(2).all(|p| p[0].0 < p[1].0));
            assert!(parts.iter().all(|p| text.is_char_boundary(p.0)));
        }
    }
}
