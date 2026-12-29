//! The language of the command shell: reading it, and running what it says with the help of
//! a [`Host`] that starts programs.

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

/// What is needed to run commands.
pub trait Host {
    fn variable(&self, name: &str) -> Option<String>;
    fn set_variable(&mut self, name: &str, value: &str);
    fn alias(&self, name: &str) -> Option<String>;
    /// Names in a folder, for `*` and `?`. Empty if it cannot be read.
    fn names(&mut self, folder: &str) -> Vec<String>;
    /// `Some(true)` for a folder, `Some(false)` for a file.
    fn is_folder(&mut self, path: &str) -> Option<bool>;
    /// Runs programs where each gets the output of the one before, reports what goes wrong,
    /// and returns the status of the last one.
    fn run(&mut self, stages: Vec<Stage>) -> i32;
    /// Starts a shell of its own for this, and does not wait for it. Returns the status.
    fn start(&mut self, script: Script) -> i32;
    /// Until [`Self::end_redirect`], everything reads from `input` and writes to `output` (with
    /// `true` to add to the file), unless it says otherwise itself.
    fn redirect(&mut self, input: Option<String>, output: Option<(String, bool)>) -> Result<(), String>;
    fn end_redirect(&mut self);
    /// Collects the output of what runs from now on, or stops that and returns it.
    fn collect(&mut self, on: bool) -> Vec<u8>;
    /// Whether the user wants everything to stop.
    fn interrupted(&mut self) -> bool;
    fn error(&mut self, message: &str);
    /// The text of a script.
    fn script(&mut self, path: &str) -> Result<String, String>;
}

/// One program and what belongs to it.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Stage {
    /// Set for this program only.
    pub variables: Vec<(String, String)>,
    pub words: Vec<String>,
    pub input: Option<String>,
    /// With `true` to add to the file.
    pub output: Option<(String, bool)>,
    /// Not a program, but what a shell of its own has to do. `words` only says what it is.
    pub script: Option<Script>,
}

/// Commands for another shell, and what it has to know. Aliases were replaced already.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Script {
    pub text: String,
    status: i32,
    args: Vec<String>,
    depth: usize,
}

impl Script {
    /// As a list of texts, followed by `more`.
    pub fn encode(&self, more: impl IntoIterator<Item = String>) -> Vec<u8> {
        let numbers = [self.status.to_string(), self.depth.to_string(), self.args.len().to_string()];
        let mut data = Vec::new();
        for text in [self.text.clone()].into_iter().chain(numbers).chain(self.args.iter().cloned()).chain(more) {
            data.extend((text.len() as u32).to_le_bytes());
            data.extend(text.into_bytes());
        }
        data
    }

    /// Also returns what followed.
    pub fn decode(mut data: &[u8]) -> Option<(Self, Vec<String>)> {
        let mut all = VecDeque::new();
        while let Some((len, rest)) = data.split_first_chunk() {
            let (text, rest) = rest.split_at_checked(u32::from_le_bytes(*len) as usize)?;
            all.push_back(String::from_utf8(text.into()).ok()?);
            data = rest;
        }
        let text = all.pop_front()?;
        let status = all.pop_front()?.parse().ok()?;
        let depth = all.pop_front()?.parse().ok()?;
        let count: usize = all.pop_front()?.parse().ok()?;
        if !data.is_empty() || count > all.len() {
            return None;
        }
        let args = all.drain(..count).collect();
        Some((Self { text, status, args, depth }, all.into()))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// More has to follow, like the `fi` of an `if`.
    Incomplete,
    Wrong(String),
}

fn wrong<T>(message: &str) -> Result<T, Error> {
    Err(Error::Wrong(message.into()))
}

// --- Reading ---

#[derive(Debug, Clone, PartialEq, Eq)]
enum What {
    Text(String),
    Variable(String),
    /// `$( ... )`
    Output(String),
    /// `$(( ... ))`
    Sum(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Part {
    what: What,
    quoted: bool,
}

type Word = Vec<Part>;

#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    Word(Word),
    /// `;`, `&`, `|`, `&&`, `||`, `<`, `>`, `>>` or a new line.
    Mark(&'static str),
}

/// `text` so that it stands for nothing but itself.
fn quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

/// The text for which [`read_tokens`] gives these.
fn write_tokens(tokens: &[Token]) -> String {
    let mut text = String::new();
    for token in tokens {
        if !text.is_empty() && !text.ends_with('\n') {
            text.push(' ');
        }
        match token {
            Token::Mark(mark) => text += mark,
            Token::Word(parts) => for (i, Part { what, quoted }) in parts.iter().enumerate() {
                let part = match what {
                    // From the first quote of "$NAME", which is a word without this, too.
                    What::Text(t) if t.is_empty() && matches!(parts.get(i + 1), Some(Part { what: What::Variable(name), quoted: true }) if name != "@") => continue,
                    What::Text(t) if *quoted => quote(t),
                    // At the end it would be a mark.
                    What::Text(t) if i + 1 == parts.len() && t.ends_with('&') => format!("{}\\&", &t[..t.len() - 1]),
                    What::Text(t) => t.clone(),
                    What::Variable(name) => format!("${{{name}}}"),
                    What::Output(commands) => format!("$({commands})"),
                    What::Sum(sum) => format!("$(({sum}))"),
                };
                let more = *quoted && !matches!(what, What::Text(_));
                text += &if more { format!("\"{part}\"") } else { part };
            },
        }
    }
    text
}

struct Lexer<'a> {
    rest: core::iter::Peekable<core::str::Chars<'a>>,
    tokens: VecDeque<Token>,
    word: Option<Word>,
}

fn is_name(text: &str) -> bool {
    let mut chars = text.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn read_tokens(text: &str) -> Result<VecDeque<Token>, Error> {
    let mut l = Lexer { rest: text.chars().peekable(), tokens: VecDeque::new(), word: None };
    while let Some(c) = l.rest.next() {
        match c {
            '\\' => match l.rest.next() {
                Some('\n') => {}
                Some(c) => l.push(c, true),
                None => return wrong("nothing after \\"),
            },
            '\'' => {
                l.start_quote();
                loop {
                    match l.rest.next().ok_or(Error::Incomplete)? {
                        '\'' => break,
                        c => l.push(c, true),
                    }
                }
            }
            '"' => {
                l.start_quote();
                loop {
                    match l.rest.next().ok_or(Error::Incomplete)? {
                        '"' => break,
                        '$' => l.dollar(true)?,
                        '\\' => match l.rest.next().ok_or(Error::Incomplete)? {
                            '\n' => {}
                            c => l.push(c, true),
                        },
                        c => l.push(c, true),
                    }
                }
            }
            '$' => l.dollar(false)?,
            ' ' | '\t' | '\r' => l.end_word(),
            '\n' => l.mark("\n"),
            ';' => l.mark(";"),
            '#' if l.word.is_none() => while l.rest.next_if(|c| *c != '\n').is_some() {},
            '<' => l.mark("<"),
            '>' if l.rest.next_if_eq(&'>').is_some() => l.mark(">>"),
            '>' => l.mark(">"),
            '|' if l.rest.next_if_eq(&'|').is_some() => l.mark("||"),
            '|' => l.mark("|"),
            '&' if l.rest.next_if_eq(&'&').is_some() => l.mark("&&"),
            // Inside of a word, as in addresses of web pages, it is nothing special.
            '&' if l.word.is_none() || l.rest.peek().is_none_or(|c| c.is_whitespace() || ";|<>".contains(*c)) => l.mark("&"),
            c => l.push(c, false),
        }
    }
    l.end_word();
    Ok(l.tokens)
}

impl Lexer<'_> {
    fn end_word(&mut self) {
        self.tokens.extend(self.word.take().map(Token::Word));
    }

    fn mark(&mut self, mark: &'static str) {
        self.end_word();
        self.tokens.push_back(Token::Mark(mark));
    }

    fn part(&mut self, what: What, quoted: bool) {
        self.word.get_or_insert_default().push(Part { what, quoted });
    }

    /// `""` is a word, too.
    fn start_quote(&mut self) {
        self.part(What::Text(String::new()), true);
    }

    fn push(&mut self, c: char, is_quoted: bool) {
        match self.word.get_or_insert_default().last_mut() {
            Some(Part { what: What::Text(t), quoted }) if *quoted == is_quoted => t.push(c),
            _ => self.part(What::Text(c.into()), is_quoted),
        }
    }

    /// Up to the bracket that closes the one before.
    fn inside(&mut self) -> Result<String, Error> {
        let (mut text, mut depth, mut quote) = (String::new(), 1, None);
        loop {
            let c = self.rest.next().ok_or(Error::Incomplete)?;
            match (c, quote) {
                (c, Some(q)) if c == q => quote = None,
                ('\'' | '"', None) => quote = Some(c),
                ('(', None) => depth += 1,
                (')', None) => depth -= 1,
                _ => {}
            }
            if depth == 0 {
                return Ok(text);
            }
            text.push(c);
        }
    }

    fn dollar(&mut self, quoted: bool) -> Result<(), Error> {
        let what = match self.rest.peek() {
            Some('(') => {
                self.rest.next();
                let text = self.inside()?;
                match text.strip_prefix('(').and_then(|t| t.strip_suffix(')')) {
                    Some(sum) => What::Sum(sum.into()),
                    None => What::Output(text),
                }
            }
            Some('{') => {
                self.rest.next();
                let mut name = String::new();
                loop {
                    match self.rest.next().ok_or(Error::Incomplete)? {
                        '}' => break,
                        c => name.push(c),
                    }
                }
                let known = is_name(&name) || name.parse::<usize>().is_ok() || ["?", "@", "#", "*", "!"].contains(&&*name);
                if !known {
                    return Err(Error::Wrong(format!("${{{name}}} is not understood")));
                }
                What::Variable(name)
            }
            Some('?' | '@' | '#' | '*' | '!' | '0'..='9') => {
                What::Variable(self.rest.next().unwrap_or_default().into())
            }
            Some(c) if c.is_ascii_alphabetic() || *c == '_' => {
                let mut name = String::new();
                while let Some(c) = self.rest.next_if(|c| c.is_ascii_alphanumeric() || *c == '_') {
                    name.push(c);
                }
                What::Variable(name)
            }
            _ => {
                self.push('$', true);
                return Ok(());
            }
        };
        self.part(what, quoted);
        Ok(())
    }
}

#[derive(Debug, Clone, Default)]
struct Simple {
    variables: Vec<(String, Word)>,
    words: Vec<Word>,
    input: Option<Word>,
    output: Option<(Word, bool)>,
    /// Instead of a program: an `if`, `while` or `for`, whose name is in `words`.
    script: Option<String>,
}

#[derive(Debug, Clone)]
enum Command {
    /// Programs in a row.
    Pipe(Vec<Simple>),
    /// With the input and output of the second one.
    Redirected(Box<Command>, Simple),
    /// In a shell of its own, for which nobody waits.
    Start(String),
    /// Conditions with what to do, and what else.
    If(Vec<(List, List)>, List),
    /// Repeats for as long as the condition is as given.
    While(bool, List, List),
    /// Without words: for the arguments of the script.
    For(String, Option<Vec<Word>>, List),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum When {
    Always,
    Worked,
    Failed,
}

#[derive(Debug, Clone)]
struct Step {
    when: When,
    /// With `!` in front.
    negate: bool,
    command: Box<Command>,
}

type List = Vec<Step>;

struct Parser<'a> {
    tokens: VecDeque<Token>,
    /// Those before `tokens`, with aliases replaced.
    taken: Vec<Token>,
    alias: &'a dyn Fn(&str) -> Option<String>,
}

fn plain(token: Option<&Token>) -> Option<&str> {
    match token {
        Some(Token::Word(w)) => match &w[..] {
            [Part { what: What::Text(t), quoted: false }] => Some(t),
            _ => None,
        },
        _ => None,
    }
}

const KEYWORDS: [&str; 11] =
    ["if", "then", "elif", "else", "fi", "while", "until", "for", "do", "done", "!"];

impl<'a> Parser<'a> {
    fn new(tokens: VecDeque<Token>, alias: &'a dyn Fn(&str) -> Option<String>) -> Self {
        Self { tokens, taken: Vec::new(), alias }
    }

    fn take(&mut self) -> Option<Token> {
        let token = self.tokens.pop_front();
        self.taken.extend(token.clone());
        token
    }

    fn skip_lines(&mut self) {
        while matches!(self.tokens.front(), Some(Token::Mark("\n"))) {
            self.take();
        }
    }

    /// Commands up to one of these words, which is taken.
    fn block(&mut self, ends: &[&'static str]) -> Result<(List, &'static str), Error> {
        let mut list = List::new();
        loop {
            self.skip_lines();
            if self.tokens.is_empty() {
                return Err(Error::Incomplete);
            }
            if let Some(end) = plain(self.tokens.front()).and_then(|w| ends.iter().find(|e| **e == w)) {
                if list.is_empty() {
                    return Err(Error::Wrong(format!("nothing before {end}")));
                }
                self.take();
                return Ok((list, end));
            }
            self.line(&mut list)?;
        }
    }

    /// Commands up to the end of the line, a `;` or a `&`.
    fn line(&mut self, list: &mut List) -> Result<(), Error> {
        let mut when = When::Always;
        let (first, start) = (list.len(), self.taken.len());
        loop {
            let mut negate = false;
            while plain(self.tokens.front()) == Some("!") {
                self.take();
                negate = !negate;
            }
            let command = Box::new(self.command()?);
            list.push(Step { when, negate, command });
            when = match self.take() {
                None | Some(Token::Mark("\n" | ";")) => return Ok(()),
                Some(Token::Mark("&")) => {
                    // All of `a && b &` runs there.
                    list.truncate(first);
                    let text = write_tokens(&self.taken[start..self.taken.len() - 1]);
                    list.push(Step { when: When::Always, negate: false, command: Box::new(Command::Start(text)) });
                    return Ok(());
                }
                Some(Token::Mark("&&")) => When::Worked,
                Some(Token::Mark("||")) => When::Failed,
                Some(Token::Mark(m)) => return Err(Error::Wrong(format!("{m} is not expected here"))),
                Some(Token::Word(_)) => return wrong("a ; or a new line is missing"),
            };
            self.skip_lines();
            if self.tokens.is_empty() {
                return Err(Error::Incomplete);
            }
        }
    }

    /// One program, or an `if` and the like, or several of these in a pipe.
    fn command(&mut self) -> Result<Command, Error> {
        let mut all = Vec::new();
        loop {
            self.expand_alias()?;
            let start = self.taken.len();
            let word = plain(self.tokens.front()).filter(|w| KEYWORDS.contains(w)).map(String::from);
            let (compound, end) = match &word {
                Some(word) => (Some(self.compound(word)?), self.taken.len()),
                None => (None, start),
            };
            let mut simple = self.simple(compound.is_some())?;
            let more = matches!(self.tokens.front(), Some(Token::Mark("|")));
            if let Some(command) = compound {
                if !more && all.is_empty() {
                    let as_usual = simple.input.is_none() && simple.output.is_none();
                    return Ok(if as_usual { command } else { Command::Redirected(Box::new(command), simple) });
                }
                simple.words.extend(word.map(|w| Vec::from([Part { what: What::Text(w), quoted: true }])));
                simple.script = Some(write_tokens(&self.taken[start..end]));
            }
            let empty = simple.words.is_empty();
            all.push(simple);
            if empty && (more || all.len() > 1) {
                return wrong("a command is missing beside |");
            }
            if !more {
                return Ok(Command::Pipe(all));
            }
            self.take();
            self.skip_lines();
            if self.tokens.is_empty() {
                return Err(Error::Incomplete);
            }
        }
    }

    fn compound(&mut self, word: &str) -> Result<Command, Error> {
        self.take();
        match word {
            "if" => {
                let mut branches = Vec::new();
                loop {
                    let condition = self.block(&["then"])?.0;
                    let (body, end) = self.block(&["elif", "else", "fi"])?;
                    branches.push((condition, body));
                    match end {
                        "fi" => return Ok(Command::If(branches, List::new())),
                        "else" => return Ok(Command::If(branches, self.block(&["fi"])?.0)),
                        _ => {}
                    }
                }
            }
            "while" | "until" => {
                let condition = self.block(&["do"])?.0;
                Ok(Command::While(word == "while", condition, self.block(&["done"])?.0))
            }
            "for" => {
                let name = match self.take() {
                    None => return Err(Error::Incomplete),
                    t => plain(t.as_ref()).filter(|n| is_name(n)).map(String::from),
                };
                let Some(name) = name else { return wrong("for needs a name") };
                let mut words = None;
                if plain(self.tokens.front()) == Some("in") {
                    self.take();
                    let all = words.insert(Vec::new());
                    while let Some(Token::Word(_)) = self.tokens.front() {
                        let Some(Token::Word(w)) = self.take() else { break };
                        all.push(w);
                    }
                }
                if let Some(Token::Mark(";")) = self.tokens.front() {
                    self.take();
                }
                self.skip_lines();
                match self.take() {
                    None => return Err(Error::Incomplete),
                    t if plain(t.as_ref()) == Some("do") => {}
                    _ => return wrong("for needs a do"),
                }
                Ok(Command::For(name, words, self.block(&["done"])?.0))
            }
            _ => Err(Error::Wrong(format!("{word} is not expected here"))),
        }
    }

    /// Replaces the name of a command by what it stands for.
    fn expand_alias(&mut self) -> Result<(), Error> {
        let mut done: Vec<String> = Vec::new();
        while let Some(name) = plain(self.tokens.front()).map(String::from) {
            let Some(text) = (self.alias)(&name).filter(|_| !done.contains(&name)) else { break };
            self.tokens.pop_front();
            for token in read_tokens(&text)?.into_iter().rev() {
                self.tokens.push_front(token);
            }
            done.push(name);
        }
        Ok(())
    }

    /// With `only_files`: just what may follow an `if` and the like.
    fn simple(&mut self, only_files: bool) -> Result<Simple, Error> {
        let mut s = Simple::default();
        loop {
            match self.tokens.front() {
                Some(Token::Word(_)) if !only_files => {
                    let Some(Token::Word(word)) = self.take() else { continue };
                    match assignment(&word).filter(|_| s.words.is_empty()) {
                        Some(a) => s.variables.push(a),
                        None => s.words.push(word),
                    }
                }
                Some(Token::Mark(mark @ ("<" | ">" | ">>"))) => {
                    let mark = *mark;
                    self.take();
                    let Some(Token::Word(word)) = self.take() else {
                        return Err(Error::Wrong(format!("{mark} needs a file name")));
                    };
                    let twice = match mark {
                        "<" => s.input.replace(word).is_some(),
                        _ => s.output.replace((word, mark == ">>")).is_some(),
                    };
                    if twice {
                        return Err(Error::Wrong(format!("only one {mark} is possible")));
                    }
                }
                other => {
                    let nothing = !only_files
                        && s.words.is_empty()
                        && s.variables.is_empty()
                        && s.input.is_none()
                        && s.output.is_none();
                    return match other {
                        Some(Token::Mark(m)) if nothing => {
                            let m = if *m == "\n" { "the end of the line" } else { m };
                            Err(Error::Wrong(format!("a command is missing before {m}")))
                        }
                        _ => Ok(s),
                    };
                }
            }
        }
    }
}

/// `NAME=value`
fn assignment(word: &Word) -> Option<(String, Word)> {
    let Some(Part { what: What::Text(first), quoted: false }) = word.first() else { return None };
    let (name, value) = first.split_once('=').filter(|(name, _)| is_name(name))?;
    let mut rest = word.clone();
    rest[0].what = What::Text(value.into());
    Some((name.into(), rest))
}

/// Whether `text` can be run as it is.
pub fn check(text: &str, alias: &dyn Fn(&str) -> Option<String>) -> Result<(), Error> {
    let mut parser = Parser::new(read_tokens(text)?, alias);
    loop {
        parser.skip_lines();
        if parser.tokens.is_empty() {
            return Ok(());
        }
        parser.line(&mut List::new())?;
    }
}

// --- Running ---

/// How to go on after a command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Flow {
    Next,
    Break,
    Continue,
    Exit,
}

/// Commands that belong to the language.
const OWN: [&str; 10] = [".", "exit", "break", "continue", "test", "[", "true", ":", "false", "source"];

/// How deep scripts and `$( )` may be in each other.
const MAX_DEPTH: usize = 16;

pub struct Shell {
    /// Of the last command; 0 is success.
    pub status: i32,
    /// Name of the script and its arguments.
    pub args: Vec<String>,
    depth: usize,
}

/// A character, and whether `*` and `?` have their special meaning.
type Char = (char, bool);

impl Shell {
    pub fn new(args: Vec<String>) -> Self {
        Self { status: 0, args, depth: 0 }
    }

    /// A shell of its own for `script`, which it runs. Returns the status.
    pub fn run_script(script: Script, host: &mut dyn Host) -> i32 {
        let Script { text, status, args, depth } = script;
        let mut shell = Self { status, args, depth };
        shell.run_with(&text, false, host);
        shell.status
    }

    fn script(&self, text: String) -> Script {
        Script { text, status: self.status, args: self.args.clone(), depth: self.depth }
    }

    /// Runs a script or a line. `false` if it has asked to exit, or was interrupted.
    pub fn run(&mut self, text: &str, host: &mut dyn Host) -> bool {
        self.run_with(text, true, host)
    }

    fn run_with(&mut self, text: &str, aliases: bool, host: &mut dyn Host) -> bool {
        if self.depth == MAX_DEPTH {
            host.error("too many scripts in each other");
            self.status = 2;
            return true;
        }
        self.depth += 1;
        let flow = self.run_text(text, aliases, host).unwrap_or_else(|e| {
            host.error(match &e {
                Error::Incomplete => "the end is missing",
                Error::Wrong(message) => message,
            });
            self.status = 2;
            Flow::Next
        });
        self.depth -= 1;
        flow != Flow::Exit
    }

    fn run_text(&mut self, text: &str, aliases: bool, host: &mut dyn Host) -> Result<Flow, Error> {
        let mut tokens = read_tokens(text)?;
        loop {
            // Line by line, so that aliases work after the line that makes them.
            let mut list = List::new();
            let alias = |name: &str| host.alias(name).filter(|_| aliases);
            let mut parser = Parser::new(tokens, &alias);
            parser.skip_lines();
            if parser.tokens.is_empty() {
                return Ok(Flow::Next);
            }
            parser.line(&mut list)?;
            tokens = parser.tokens;
            if self.list(&list, host) == Flow::Exit {
                return Ok(Flow::Exit);
            }
        }
    }

    fn list(&mut self, list: &List, host: &mut dyn Host) -> Flow {
        for step in list {
            let wanted = match step.when {
                When::Always => true,
                When::Worked => self.status == 0,
                When::Failed => self.status != 0,
            };
            if !wanted {
                continue;
            }
            if host.interrupted() {
                self.status = 130;
                return Flow::Exit;
            }
            let flow = self.command(&step.command, host).unwrap_or_else(|message| {
                host.error(&message);
                self.status = 1;
                Flow::Next
            });
            if flow != Flow::Next {
                return flow;
            }
            if step.negate {
                self.status = (self.status == 0) as i32;
            }
        }
        Flow::Next
    }

    fn command(&mut self, command: &Command, host: &mut dyn Host) -> Result<Flow, String> {
        match command {
            Command::Pipe(all) => return self.pipe(all, host),
            Command::Start(text) => self.status = host.start(self.script(text.clone())),
            Command::Redirected(command, files) => {
                let input = files.input.as_ref().map(|w| self.word(w, host)).transpose()?;
                let output = match &files.output {
                    Some((word, append)) => Some((self.word(word, host)?, *append)),
                    None => None,
                };
                host.redirect(input, output)?;
                let flow = self.command(command, host);
                host.end_redirect();
                return flow;
            }
            Command::If(branches, otherwise) => {
                for (condition, body) in branches {
                    let flow = self.list(condition, host);
                    if flow != Flow::Next {
                        return Ok(flow);
                    }
                    if self.status == 0 {
                        return Ok(self.list(body, host));
                    }
                }
                self.status = 0;
                return Ok(self.list(otherwise, host));
            }
            Command::While(wanted, condition, body) => {
                let mut status = 0;
                loop {
                    let flow = self.list(condition, host);
                    if flow != Flow::Next {
                        return Ok(flow);
                    }
                    if (self.status == 0) != *wanted {
                        break;
                    }
                    match self.list(body, host) {
                        Flow::Exit => return Ok(Flow::Exit),
                        Flow::Break => break,
                        _ => status = self.status,
                    }
                }
                self.status = status;
            }
            Command::For(name, words, body) => {
                let values = match words {
                    Some(words) => self.words(words, host)?,
                    None => self.args.get(1..).unwrap_or(&[]).to_vec(),
                };
                self.status = 0;
                for value in values {
                    host.set_variable(name, &value);
                    match self.list(body, host) {
                        Flow::Exit => return Ok(Flow::Exit),
                        Flow::Break => break,
                        _ => {}
                    }
                }
            }
        }
        Ok(Flow::Next)
    }

    fn pipe(&mut self, all: &[Simple], host: &mut dyn Host) -> Result<Flow, String> {
        let mut stages = Vec::new();
        let before = self.status;
        for simple in all {
            let mut stage = Stage { words: self.words(&simple.words, host)?, ..Stage::default() };
            for (name, value) in &simple.variables {
                stage.variables.push((name.clone(), self.word(value, host)?));
            }
            if let Some(word) = &simple.input {
                stage.input = Some(self.word(word, host)?);
            }
            if let Some((word, append)) = &simple.output {
                stage.output = Some((self.word(word, host)?, *append));
            }
            // What the shell does itself, it cannot do here while the others run.
            let is_own = all.len() > 1 && stage.words.first().is_some_and(|w| OWN.contains(&w.as_str()));
            let text = simple.script.clone().or_else(|| {
                let words = stage.words.iter().map(|w| quote(w)).collect::<Vec<_>>();
                is_own.then(|| words.join(" "))
            });
            stage.script = text.map(|text| self.script(text));
            stages.push(stage);
        }
        if let [Stage { variables, words, input: None, output: None, script: None }] = &stages[..] {
            let args: Vec<&str> = words.iter().map(String::as_str).collect();
            match &args[..] {
                [] => {
                    // Keeps the status of `$( )`, as in `if x=$(...)`.
                    if self.status == before {
                        self.status = 0;
                    }
                    variables.iter().for_each(|(name, value)| host.set_variable(name, value));
                    return Ok(Flow::Next);
                }
                ["exit", rest @ ..] => {
                    self.status = match rest {
                        [] => before,
                        [n, ..] => n.parse().map_err(|_| format!("exit: {n} is not a number"))?,
                    };
                    return Ok(Flow::Exit);
                }
                ["break"] => return Ok(Flow::Break),
                ["continue"] => return Ok(Flow::Continue),
                ["test", test @ ..] | ["[", test @ .., "]"] => {
                    self.status = !self.test(test, host).map_err(|e| format!("test: {e}"))? as i32;
                    return Ok(Flow::Next);
                }
                ["[", ..] => return Err("[ needs a ] at the end".into()),
                ["true" | ":", ..] | ["false", ..] => {
                    self.status = (args[0] == "false") as i32;
                    return Ok(Flow::Next);
                }
                ["." | "source", file, ..] => {
                    let text = host.script(file)?;
                    return Ok(if self.run(&text, host) { Flow::Next } else { Flow::Exit });
                }
                _ => {}
            }
        }
        self.status = host.run(stages);
        Ok(if host.interrupted() { Flow::Exit } else { Flow::Next })
    }

    fn test(&mut self, args: &[&str], host: &mut dyn Host) -> Result<bool, String> {
        let number = |t: &str| t.parse::<i64>().map_err(|_| format!("{t} is not a number"));
        Ok(match args {
            [] => false,
            [text] => !text.is_empty(),
            ["!", rest @ ..] => !self.test(rest, host)?,
            ["-e", path] => host.is_folder(path).is_some(),
            ["-f", path] => host.is_folder(path) == Some(false),
            ["-d", path] => host.is_folder(path) == Some(true),
            ["-z", text] => text.is_empty(),
            ["-n", text] => !text.is_empty(),
            [a, "=" | "==", b] => a == b,
            [a, "!=", b] => a != b,
            [a, "-eq", b] => number(a)? == number(b)?,
            [a, "-ne", b] => number(a)? != number(b)?,
            [a, "-lt", b] => number(a)? < number(b)?,
            [a, "-le", b] => number(a)? <= number(b)?,
            [a, "-gt", b] => number(a)? > number(b)?,
            [a, "-ge", b] => number(a)? >= number(b)?,
            _ => return Err(format!("{} is not understood", args.join(" "))),
        })
    }

    // --- What words stand for ---

    fn variable(&self, name: &str, host: &dyn Host) -> String {
        match name {
            "?" => self.status.to_string(),
            "#" => self.args.len().saturating_sub(1).to_string(),
            "@" | "*" => self.args.get(1..).unwrap_or(&[]).join(" "),
            _ => match name.parse::<usize>() {
                Ok(n) => self.args.get(n).cloned().unwrap_or_default(),
                Err(_) => host.variable(name).unwrap_or_default(),
            },
        }
    }

    fn value(&mut self, what: &What, host: &mut dyn Host) -> Result<String, String> {
        Ok(match what {
            What::Text(text) => text.clone(),
            What::Variable(name) => self.variable(name, host),
            What::Sum(text) => {
                let look = |name: &str| self.variable(name, host);
                Sum { rest: text.trim_start(), look: &look, depth: 0 }.all()?.to_string()
            }
            What::Output(text) => {
                host.collect(true);
                // Like in a shell of its own: `exit` ends only this.
                self.run(text, host);
                let output = host.collect(false);
                String::from_utf8_lossy(&output).trim_end_matches('\n').into()
            }
        })
    }

    /// Where exactly one is needed: nothing is split, and `*` is nothing special.
    fn word(&mut self, word: &Word, host: &mut dyn Host) -> Result<String, String> {
        word.iter().map(|part| self.value(&part.what, host)).collect()
    }

    fn words(&mut self, words: &[Word], host: &mut dyn Host) -> Result<Vec<String>, String> {
        let mut all = Vec::new();
        for word in words {
            for field in self.fields(word, host)? {
                all.extend(expand(&field, host));
            }
        }
        Ok(all)
    }

    fn fields(&mut self, word: &Word, host: &mut dyn Host) -> Result<Vec<Vec<Char>>, String> {
        let mut done = Vec::new();
        let mut field: Option<Vec<Char>> = None;
        for Part { what, quoted } in word {
            if *quoted && *what == What::Variable("@".into()) {
                // Every argument stays one word.
                for (i, arg) in self.args.iter().skip(1).enumerate() {
                    if i > 0 {
                        done.extend(field.take());
                    }
                    field.get_or_insert_default().extend(arg.chars().map(|c| (c, false)));
                }
                continue;
            }
            let value = self.value(what, host)?;
            if *quoted || matches!(what, What::Text(_)) {
                field.get_or_insert_default().extend(value.chars().map(|c| (c, !quoted)));
                continue;
            }
            for c in value.chars() {
                if c.is_whitespace() {
                    done.extend(field.take());
                } else {
                    field.get_or_insert_default().push((c, true));
                }
            }
        }
        done.extend(field);
        Ok(done)
    }
}

fn is_pattern(text: &[Char]) -> bool {
    text.iter().any(|c| matches!(c, ('*' | '?', true)))
}

/// Names of files if there are `*` or `?`, unless none fits.
fn expand(field: &[Char], host: &mut dyn Host) -> Vec<String> {
    let plain = |text: &[Char]| text.iter().map(|c| c.0).collect::<String>();
    if !is_pattern(field) {
        return Vec::from([plain(field)]);
    }
    let mut found = Vec::from([String::new()]);
    for (i, part) in field.split(|c| c.0 == '/').enumerate() {
        let mut next = Vec::new();
        for start in &found {
            let start = if i > 0 { format!("{start}/") } else { start.clone() };
            if !is_pattern(part) {
                let path = start + &plain(part);
                if part.is_empty() || host.is_folder(&path).is_some() {
                    next.push(path);
                }
                continue;
            }
            let hidden = part[0].0 == '.';
            let mut names = host.names(if start.is_empty() { "." } else { &start });
            names.retain(|n| n.starts_with('.') == hidden && fits(part, n));
            names.sort();
            next.extend(names.iter().map(|n| format!("{start}{n}")));
        }
        found = next;
    }
    if found.is_empty() {
        found.push(plain(field));
    }
    found
}

fn fits(pattern: &[Char], name: &str) -> bool {
    let name: Vec<char> = name.chars().collect();
    let (mut p, mut n) = (0, 0);
    // Where to go on if the last `*` has to stand for one more character.
    let mut again = None;
    while n < name.len() {
        match pattern.get(p) {
            Some(('*', true)) => {
                again = Some((p, n));
                p += 1;
            }
            Some((c, special)) if *c == name[n] || (*c == '?' && *special) => (p, n) = (p + 1, n + 1),
            _ => match &mut again {
                Some((star, from)) => {
                    *from += 1;
                    (p, n) = (*star + 1, *from);
                }
                None => return false,
            },
        }
    }
    pattern[p..].iter().all(|c| *c == ('*', true))
}

/// Works out `$(( ))`.
struct Sum<'a> {
    rest: &'a str,
    look: &'a dyn Fn(&str) -> String,
    depth: usize,
}

/// Those further down bind closer. Longer ones come before their beginnings.
const OPERATORS: [&[&str]; 4] = [&["==", "!="], &["<=", ">=", "<", ">"], &["+", "-"], &["*", "/", "%"]];

impl Sum<'_> {
    fn all(&mut self) -> Result<i64, String> {
        let value = self.level(0)?;
        match self.rest {
            "" => Ok(value),
            rest => Err(format!("$(( )): {rest} is not understood")),
        }
    }

    fn take(&mut self, text: &str) -> bool {
        let rest = self.rest.strip_prefix(text);
        self.rest = rest.unwrap_or(self.rest).trim_start();
        rest.is_some()
    }

    fn level(&mut self, level: usize) -> Result<i64, String> {
        let Some(operators) = OPERATORS.get(level) else { return self.single() };
        let mut a = self.level(level + 1)?;
        while let Some(operator) = operators.iter().find(|o| self.take(o)) {
            let b = self.level(level + 1)?;
            a = match *operator {
                "==" => Some((a == b) as i64),
                "!=" => Some((a != b) as i64),
                "<=" => Some((a <= b) as i64),
                ">=" => Some((a >= b) as i64),
                "<" => Some((a < b) as i64),
                ">" => Some((a > b) as i64),
                "+" => a.checked_add(b),
                "-" => a.checked_sub(b),
                "*" => a.checked_mul(b),
                "/" => a.checked_div(b),
                _ => a.checked_rem(b),
            }
            .ok_or("$(( )): division by zero, or too large")?;
        }
        Ok(a)
    }

    fn single(&mut self) -> Result<i64, String> {
        self.depth += 1;
        if self.depth > 50 {
            return Err("$(( )): too long".into());
        }
        let value = if self.take("(") {
            let value = self.level(0)?;
            if !self.take(")") {
                return Err("$(( )): a ) is missing".into());
            }
            value
        } else if self.take("-") {
            self.single()?.checked_neg().ok_or("$(( )): too large")?
        } else {
            let text = self.rest.strip_prefix('$').unwrap_or(self.rest);
            let end = text.find(|c: char| !c.is_ascii_alphanumeric() && c != '_').unwrap_or(text.len());
            let (word, rest) = text.split_at(end);
            self.rest = rest.trim_start();
            let value = if word.starts_with(|c: char| c.is_ascii_digit()) { word.into() } else { (self.look)(word) };
            match value.trim() {
                "" if !word.is_empty() => 0,
                v => v.parse().map_err(|_| format!("$(( )): {:?} is not a number", if v.is_empty() { rest } else { v }))?,
            }
        };
        self.depth -= 1;
        Ok(value)
    }
}

// --- Completing names ---

/// The word that is being typed.
#[derive(Debug, PartialEq, Eq)]
pub struct Partial {
    pub word: String,
    /// It is the name of a command.
    pub is_command: bool,
    quote: Option<char>,
}

pub fn partial(text: &str) -> Partial {
    let mut p = Partial { word: String::new(), is_command: true, quote: None };
    let mut in_word = false;
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match (c, p.quote) {
            (c, Some(q)) if c == q => p.quote = None,
            ('\'' | '"', None) => (p.quote, in_word) = (Some(c), true),
            ('\\', None | Some('"')) => {
                p.word.extend(chars.next());
                in_word = true;
            }
            (' ' | '\t' | '<' | '>' | '|' | ';' | '&', None) => {
                let keyword = KEYWORDS.contains(&&*p.word) && p.word != "for";
                let assigns = p.word.split_once('=').is_some_and(|(name, _)| is_name(name));
                p.is_command = match c {
                    '|' | ';' | '&' => true,
                    '<' | '>' => false,
                    _ => p.is_command && (!in_word || keyword || assigns),
                };
                p.word.clear();
                in_word = false;
            }
            (c, _) => {
                p.word.push(c);
                in_word = true;
            }
        }
    }
    p
}

impl Partial {
    /// What to add so that the word goes on with `rest`. `last`: nothing else can follow.
    pub fn insert(&self, rest: &str, last: bool) -> String {
        let mut text = String::new();
        for c in rest.chars() {
            let special = match self.quote {
                Some('\'') => false,
                Some(_) => "\"\\$".contains(c),
                None => " \t\"'\\$<>|;&*?#".contains(c),
            };
            if special {
                text.push('\\');
            }
            text.push(c);
        }
        if last {
            text.extend(self.quote);
            text.push(' ');
        }
        text
    }
}

/// How far all of these are the same.
pub fn common_start(names: &[String]) -> &str {
    let Some((first, others)) = names.split_first() else { return "" };
    let mut len = first.len();
    for other in others {
        let same = first.char_indices().zip(other.chars()).find(|((_, a), b)| a != b);
        len = len.min(same.map_or(other.len(), |((i, _), _)| i));
    }
    &first[..len]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[derive(Default)]
    struct Fake {
        variables: BTreeMap<String, String>,
        aliases: BTreeMap<String, String>,
        output: Vec<String>,
        errors: Vec<String>,
        stages: Vec<Vec<Stage>>,
        files: Vec<String>,
        left: Option<usize>,
    }

    impl Host for Fake {
        fn variable(&self, name: &str) -> Option<String> {
            self.variables.get(name).cloned()
        }
        fn set_variable(&mut self, name: &str, value: &str) {
            self.variables.insert(name.into(), value.into());
        }
        fn alias(&self, name: &str) -> Option<String> {
            self.aliases.get(name).cloned()
        }
        fn names(&mut self, folder: &str) -> Vec<String> {
            let names: &[&str] = match folder {
                "." => &["b.txt", "a.txt", "c d.txt", ".hidden", "src"],
                "src/" => &["main.rs", "lib.rs"],
                _ => &[],
            };
            names.iter().map(|n| n.to_string()).collect()
        }
        fn is_folder(&mut self, path: &str) -> Option<bool> {
            match path {
                "src" => Some(true),
                "a.txt" | "src/lib.rs" | "src/main.rs" => Some(false),
                _ => None,
            }
        }
        fn start(&mut self, script: Script) -> i32 {
            self.stages.push(vec![Stage { script: Some(script), ..Stage::default() }]);
            0
        }
        fn redirect(&mut self, input: Option<String>, output: Option<(String, bool)>) -> Result<(), String> {
            if input.as_deref() == Some("none") {
                return Err("none: no".into());
            }
            self.files.push(format!("{input:?} {output:?}"));
            Ok(())
        }
        fn end_redirect(&mut self) {
            self.files.push("end".into());
        }
        fn run(&mut self, stages: Vec<Stage>) -> i32 {
            let last = stages.last().unwrap().clone();
            self.stages.push(stages);
            if let Some(script) = last.script {
                let (script, more) = Script::decode(&script.encode(["more".to_string()])).unwrap();
                assert_eq!(more, ["more"]);
                return Shell::run_script(script, self);
            }
            match last.words[0].as_str() {
                "echo" => {
                    let text = last.words[1..].join(" ") + "\n";
                    self.output.last_mut().unwrap().push_str(&text);
                    0
                }
                "args" => {
                    let text = format!("{:?}\n", &last.words[1..]);
                    self.output.last_mut().unwrap().push_str(&text);
                    0
                }
                "alias" => {
                    let (a, b) = last.words[1].split_once('=').unwrap();
                    self.aliases.insert(a.into(), b.into());
                    0
                }
                _ => 3,
            }
        }
        fn collect(&mut self, on: bool) -> Vec<u8> {
            if on {
                self.output.push(String::new());
                return Vec::new();
            }
            self.output.pop().unwrap().into_bytes()
        }
        fn interrupted(&mut self) -> bool {
            self.left.as_mut().is_some_and(|n| {
                *n = n.saturating_sub(1);
                *n == 0
            })
        }
        fn script(&mut self, path: &str) -> Result<String, String> {
            if path == "a.txt" { Ok("echo in a.txt; . a.txt".into()) } else { Err(format!("{path}: no")) }
        }
        fn error(&mut self, message: &str) {
            self.errors.push(message.into());
        }
    }

    fn run(text: &str, args: &[&str]) -> (String, i32, Fake) {
        let mut fake = Fake::default();
        fake.output.push(String::new());
        let mut shell = Shell::new(args.iter().map(|a| a.to_string()).collect());
        shell.run(text, &mut fake);
        (fake.output[0].clone(), shell.status, fake)
    }

    fn shows(text: &str, expected: &str) {
        let (output, _, fake) = run(text, &["script", "one", "two three"]);
        assert_eq!(output, expected, "{text} {:?}", fake.errors);
    }

    #[test]
    fn words_and_quotes() {
        shows(r#"args a  "b c" 'd $x' e\ f "" # comment"#, "[\"a\", \"b c\", \"d $x\", \"e f\", \"\"]\n");
        shows("x='1 2'; args $x \"$x\" a${x}b $none \"$none\"", "[\"1\", \"2\", \"1 2\", \"a1\", \"2b\", \"\"]\n");
        shows("args \"$@\" $# $1 x\"$@\"", "[\"one\", \"two three\", \"2\", \"one\", \"xone\", \"two three\"]\n");
        shows("args http://a/?x=1&y=2 a#b $", "[\"http://a/?x=1&y=2\", \"a#b\", \"$\"]\n");
        shows("echo नमस्ते 'ü ß'", "नमस्ते ü ß\n");
    }

    #[test]
    fn names_of_files() {
        shows("args *.txt", "[\"a.txt\", \"b.txt\", \"c d.txt\"]\n");
        shows("args ?.txt s*/*.rs .h* '*.txt' \\*.txt *.zip", "[\"a.txt\", \"b.txt\", \"src/lib.rs\", \"src/main.rs\", \".hidden\", \"*.txt\", \"*.txt\", \"*.zip\"]\n");
        shows("p='*.txt'; args $p \"$p\"", "[\"a.txt\", \"b.txt\", \"c d.txt\", \"*.txt\"]\n");
        shows("for f in s*; do args $f/l*; done", "[\"src/lib.rs\"]\n");
    }

    #[test]
    fn pipes_and_files() {
        let (_, status, fake) = run("A=1 cat < 'in file' | sort -r | tee >> out$x", &[]);
        assert_eq!(status, 3);
        let words = |w: &[&str]| w.iter().map(|w| w.to_string()).collect::<Vec<_>>();
        assert_eq!(
            fake.stages,
            [[
                Stage {
                    variables: vec![("A".into(), "1".into())],
                    words: words(&["cat"]),
                    input: Some("in file".into()),
                    ..Stage::default()
                },
                Stage { words: words(&["sort", "-r"]), ..Stage::default() },
                Stage { words: words(&["tee"]), output: Some(("out".into(), true)), ..Stage::default() },
            ]]
        );
    }

    #[test]
    fn conditions_and_loops() {
        shows("if [ 2 -gt 1 ] && test -d src; then echo yes; else echo no; fi", "yes\n");
        shows("if false; then echo 1\nelif ! true\nthen echo 2\nelse\necho 3\nfi", "3\n");
        shows("nothing || echo $?; echo a && echo b || echo c; ! true || echo d", "3\na\nb\nd\n");
        shows("i=0\nwhile [ $i -lt 5 ]; do\n i=$((i + 1))\n if [ $i = 2 ]; then continue; fi\n if [ $i = 4 ]; then break; fi\n echo $i\ndone\necho end $i", "1\n3\nend 4\n");
        shows("until [ \"$x\" = aaa ]; do x=a$x; done; echo $x", "aaa\n");
        shows("for a; do echo \"<$a>\"; done; for b in; do echo no; done", "<one>\n<two three>\n");
        shows("echo 1; exit 5; echo 2", "1\n");
        assert_eq!(run("echo 1; exit 5; echo 2", &[]).1, 5);
        assert_eq!(run("nothing; exit", &[]).1, 3);
    }

    #[test]
    fn sums_and_output() {
        shows("echo $((2 + 3 * (4 - 1) % 5)) $((7/2)) $((-3 < 2)) $((n+1))", "6 3 1 1\n");
        shows("x=$(echo a; echo \"b  $(echo c)\"); args $x \"$x\"", "[\"a\", \"b\", \"c\", \"a\\nb  c\"]\n");
        assert_eq!(run("echo $((1/0))", &[]).2.errors.len(), 1);
        assert_eq!(run("echo $((1+))", &[]).2.errors.len(), 1);
        shows("if x=$(nothing); then echo 1; else echo 2; fi", "2\n");
    }

    #[test]
    fn compounds_in_pipes() {
        shows("nothing | for i in 1 2 \"3  4\"; do echo \"$i\"; done", "1\n2\n3  4\n");
        shows("nothing | if [ $# = 2 ]; then args \"$@\" 'a'\\''b' \"$1 $(echo \"x  y\")\" $((1 + 2)) \\$x a\\ b \"\"; fi",
            "[\"one\", \"two three\", \"a'b\", \"one x  y\", \"3\", \"$x\", \"a b\", \"\"]\n");
        // It is a shell of its own.
        shows("x=1; nothing | while true; do x=2; exit 5; done; echo $?", "5\n");
        shows("nothing | exit 4; echo $?; echo a | false || echo b; for i in 1 2; do nothing | break; echo $i; done", "4\nb\n1\n2\n");
        shows("alias e='echo e'\nalias echo='echo f'\nnothing | if true; then e; 'echo' 1; fi", "f e\n1\n");
        let (_, _, fake) = run("if a\nthen b # c\nfi < 'x y' | while d; do e; done >> f | g", &[]);
        let names: Vec<_> = fake.stages[0].iter().map(|s| s.words.join(" ")).collect();
        assert_eq!(names, ["if", "while", "g"]);
        assert_eq!(fake.stages[0][0].script.as_ref().unwrap().text, "if a \nthen b \nfi");
        assert_eq!((fake.stages[0][0].input.as_deref(), &fake.stages[0][1].output), (Some("x y"), &Some(("f".into(), true))));
    }

    #[test]
    fn files_for_compounds() {
        let (output, status, fake) = run("i=1; if true; then i=2; echo a; fi < in$i >> out; echo $i", &[]);
        assert_eq!((output.as_str(), status, &fake.files[..]), ("a\n2\n", 0, &["Some(\"in1\") Some((\"out\", true))".to_string(), "end".into()][..]));
        let (output, _, fake) = run("for i in 1 2; do while true; do break; done > a; exit; done < b; echo c", &[]);
        assert_eq!((output.as_str(), fake.files.len()), ("", 4));
        let (output, _, fake) = run("while true; do echo a; done < none; echo $?", &[]);
        assert_eq!((output.as_str(), fake.files.len(), &fake.errors[..]), ("1\n", 0, &["none: no".to_string()][..]));
    }

    #[test]
    fn background() {
        let texts = |text: &str| {
            let fake = run(text, &["sh", "a b"]).2;
            assert_eq!(fake.errors, [""; 0], "{text}");
            fake.stages.iter().map(|s| match &s[0].script { Some(s) => format!("& {}", s.text), None => s[0].words.join(" ") }).collect::<Vec<_>>()
        };
        assert_eq!(texts("a & b"), ["& a", "b"]);
        assert_eq!(texts("x; a 'b c' | d && e http://f?g=1&h=2 & "), ["x", "& a 'b c' | d && e http://f?g=1&h=2"]);
        assert_eq!(texts("if true; then ! a \"$1\" & fi"), ["& ! a \"${1}\""]);
        assert_eq!(texts("while a; do b; done > c& \n d"), ["& while a ; do b ; done > c", "d"]);
        shows("false & echo $?", "0\n");
    }

    /// What is written is understood as before.
    #[test]
    fn tokens_as_text() {
        let bits = ["a", " ", "'", "\"", "$(", ")", "$((1+2))", "${b}", "$@", "$", "\\", "|", "&", ";", "\n", ">", "<", "#", "=", "*", "न", "'c d'", "\"$e\"", "f'g'\"h\""];
        let (mut n, mut good) = (1u64, 0);
        for _ in 0..200_000 {
            let mut text = String::new();
            for _ in 0..n % 12 {
                n = n.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                text += bits[(n >> 33) as usize % bits.len()];
            }
            n = n.wrapping_add(1);
            // Texts without anything in them make no difference, except if a word has nothing else.
            let simple = |tokens: VecDeque<Token>| {
                tokens.into_iter().map(|t| match t {
                    Token::Word(mut parts) => {
                        let mut all = Word::new();
                        parts.retain(|p| p.what != What::Text(String::new()));
                        for p in parts {
                            match (all.last_mut(), &p.what) {
                                (Some(Part { what: What::Text(a), quoted }), What::Text(b)) if *quoted == p.quoted => *a += b,
                                _ => all.push(p),
                            }
                        }
                        Token::Word(all)
                    }
                    t => t,
                }).collect::<Vec<_>>()
            };
            let Ok(tokens) = read_tokens(&text) else { continue };
            if text.contains("&\\\n") {
                continue; // The & gets a \, with which it means the same.
            }
            let written = write_tokens(&Vec::from(tokens.clone()));
            assert_eq!(read_tokens(&written).map(simple), Ok(simple(tokens)), "{text:?} {written:?}");
            good += 1;
        }
        assert!(good > 50_000, "{good}");
    }

    #[test]
    fn aliases() {
        shows("alias ll='echo long'\nll x | cat; ll a; alias echo='echo e'\necho b; 'll' c", "long a\ne b\n");
        shows("alias a='echo 1; echo'\na 2", "1\n2\n");
    }

    #[test]
    fn mistakes() {
        let none = |_: &str| None;
        for text in ["if true", "if true; then", "echo 'a", "a |", "a &&", "while a; do b", "for x in 1 2", "echo $(a", "\"$"] {
            assert_eq!(check(text, &none), Err(Error::Incomplete), "{text}");
        }
        for text in ["fi", "a | | b", "| a", "a >", "a > b > c", "& a", "a & & b", "a | &", "a && & b", "then x", "for 1 in a; do b; done", "if a; then b; fi c", "if a; then b; fi | | c", "if a; then b; fi > c > d", "echo ${a-b}", "; a", "if then a; fi"] {
            assert!(matches!(check(text, &none), Err(Error::Wrong(_))), "{text}");
        }
        for text in ["", "  # nothing", "a; b;", "a\n\n\nb", "> file", "a |\n b", "if a; then b; fi; c", "a b=c", "a &", "a & b", "a&\nb", "a | b && c & d &", "if a & then b & fi &", "if a; then b; fi | c > d", "a | for x; do y; done &", "while a; do b; done < c > d | e"] {
            assert_eq!(check(text, &none), Ok(()), "{text}");
        }
        // Whatever comes in, it must not crash.
        let bits = ["if ", "then ", "$(", ")", "'", "\"", "$((", "${", "}", "|", ";", "\n", "a ", "fi ", "&", "\\", "do ", "for x in ", "done "];
        let mut n = 1u64;
        for _ in 0..20_000 {
            let mut text = String::new();
            for _ in 0..n % 9 {
                n = n.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                text += bits[(n >> 33) as usize % bits.len()];
            }
            n = n.wrapping_add(1);
            let _ = check(&text, &none);
        }
        let deep = "$(".repeat(5000) + &")".repeat(5000);
        run(&deep, &[]);
        assert_eq!(run(&format!("echo $(({}))", "(".repeat(100_000)), &[]).2.errors.len(), 1);
    }

    #[test]
    fn scripts_in_scripts() {
        let (output, status, fake) = run("source a.txt", &[]);
        assert_eq!((output.lines().count(), status, fake.errors.len()), (MAX_DEPTH - 1, 2, 1));
        assert_eq!(run(". b", &[]).1, 1);
    }

    #[test]
    fn stops_when_interrupted() {
        let mut fake = Fake { left: Some(50), ..Fake::default() };
        let mut shell = Shell::new(Vec::new());
        assert!(!shell.run("while true; do true; done", &mut fake));
        assert_eq!(shell.status, 130);
    }

    #[test]
    fn completes() {
        let p = |text| {
            let p = partial(text);
            (p.word, p.is_command)
        };
        assert_eq!(p("ca"), ("ca".into(), true));
        assert_eq!(p("cat my\\ fi"), ("my fi".into(), false));
        assert_eq!(p("cat a | gr"), ("gr".into(), true));
        assert_eq!(p("cat \"my fi"), ("my fi".into(), false));
        assert_eq!(p("if te"), ("te".into(), true));
        assert_eq!(p("A=1 "), ("".into(), true));
        assert_eq!(p("ls > "), ("".into(), false));
        assert_eq!(partial("cat my").insert(" file", true), "\\ file ");
        assert_eq!(partial("cat \"my").insert(" file", true), " file\" ");
        let names = ["नमस्ते".to_string(), "नमन".to_string()];
        assert_eq!(common_start(&names), "नम");
        assert_eq!(common_start(&["ab".into(), "a".into()]), "a");
    }
}
