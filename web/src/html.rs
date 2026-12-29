//! From HTML text to a tree. As browsers do, it makes something of any input.

use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::Value;

pub const MAX_NODES: usize = 60_000;
/// What is deeper is put at this depth. Layout calls itself for each level.
pub const MAX_DEPTH: usize = 100;

#[derive(Debug, Default)]
pub struct Node {
    pub parent: usize,
    pub children: Vec<usize>,
    /// Its place among the children of its parent.
    pub place: usize,
    /// Lower case; empty for text.
    pub tag: String,
    pub attrs: Vec<(String, String)>,
    pub text: String,
}

/// What a form sends, and where.
#[derive(Debug, PartialEq, Eq)]
pub struct Submission {
    pub address: String,
    /// Without, everything is in the address.
    pub post: Option<Post>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Post {
    /// Content type.
    pub kind: String,
    pub data: String,
    /// Files that belong into the data: where, and the numbers of their fields.
    pub files: Vec<(usize, usize)>,
}

/// What the user entered into the fields of a page.
pub trait Entered {
    fn text(&self, field: usize) -> Option<String>;

    /// The name of the file that was chosen.
    fn file(&self, _field: usize) -> Option<String> {
        None
    }
}

impl<F: Fn(usize) -> Option<String>> Entered for F {
    fn text(&self, field: usize) -> Option<String> {
        self(field)
    }
}

/// More are not kept open: every new tag looks through them.
const MAX_OPEN: usize = 400;

const HTML: usize = 1;

/// Node 0 is above everything else.
#[derive(Debug, Default)]
pub struct Document {
    pub nodes: Vec<Node>,
    /// The element under the mouse and those around it.
    pub over: Vec<usize>,
}

pub const WINDOWS: [char; 32] = [
    '\u{20AC}', '\u{81}', '\u{201A}', '\u{192}', '\u{201E}', '\u{2026}', '\u{2020}', '\u{2021}', '\u{2C6}', '\u{2030}',
    '\u{160}', '\u{2039}', '\u{152}', '\u{8D}', '\u{17D}', '\u{8F}', '\u{90}', '\u{2018}', '\u{2019}', '\u{201C}',
    '\u{201D}', '\u{2022}', '\u{2013}', '\u{2014}', '\u{2DC}', '\u{2122}', '\u{161}', '\u{203A}', '\u{153}', '\u{9D}',
    '\u{17E}', '\u{178}',
];

/// Names of characters, those that pages use.
const NAMES: &[(&str, char)] = &[
    ("amp", '&'), ("lt", '<'), ("gt", '>'), ("quot", '"'), ("apos", '\''), ("nbsp", '\u{A0}'),
    ("iexcl", '\u{A1}'), ("cent", '\u{A2}'), ("pound", '\u{A3}'), ("yen", '\u{A5}'), ("sect", '\u{A7}'),
    ("copy", '\u{A9}'), ("laquo", '\u{AB}'), ("shy", '\u{AD}'), ("reg", '\u{AE}'), ("deg", '\u{B0}'),
    ("plusmn", '\u{B1}'), ("sup2", '\u{B2}'), ("sup3", '\u{B3}'), ("micro", '\u{B5}'), ("para", '\u{B6}'),
    ("middot", '\u{B7}'), ("sup1", '\u{B9}'), ("raquo", '\u{BB}'), ("frac14", '\u{BC}'), ("frac12", '\u{BD}'),
    ("frac34", '\u{BE}'), ("iquest", '\u{BF}'), ("times", '\u{D7}'), ("divide", '\u{F7}'),
    ("Agrave", 'À'), ("Aacute", 'Á'), ("Acirc", 'Â'), ("Atilde", 'Ã'), ("Auml", 'Ä'), ("Aring", 'Å'),
    ("AElig", 'Æ'), ("Ccedil", 'Ç'), ("Egrave", 'È'), ("Eacute", 'É'), ("Ecirc", 'Ê'), ("Euml", 'Ë'),
    ("Iacute", 'Í'), ("Ntilde", 'Ñ'), ("Oacute", 'Ó'), ("Ocirc", 'Ô'), ("Ouml", 'Ö'), ("Oslash", 'Ø'),
    ("Uacute", 'Ú'), ("Uuml", 'Ü'), ("szlig", 'ß'), ("agrave", 'à'), ("aacute", 'á'), ("acirc", 'â'),
    ("atilde", 'ã'), ("auml", 'ä'), ("aring", 'å'), ("aelig", 'æ'), ("ccedil", 'ç'), ("egrave", 'è'),
    ("eacute", 'é'), ("ecirc", 'ê'), ("euml", 'ë'), ("igrave", 'ì'), ("iacute", 'í'), ("icirc", 'î'),
    ("iuml", 'ï'), ("ntilde", 'ñ'), ("ograve", 'ò'), ("oacute", 'ó'), ("ocirc", 'ô'), ("otilde", 'õ'),
    ("ouml", 'ö'), ("oslash", 'ø'), ("ugrave", 'ù'), ("uacute", 'ú'), ("ucirc", 'û'), ("uuml", 'ü'),
    ("ndash", '\u{2013}'), ("mdash", '\u{2014}'), ("lsquo", '\u{2018}'), ("rsquo", '\u{2019}'),
    ("sbquo", '\u{201A}'), ("ldquo", '\u{201C}'), ("rdquo", '\u{201D}'), ("bdquo", '\u{201E}'),
    ("bull", '\u{2022}'), ("hellip", '\u{2026}'), ("prime", '\u{2032}'), ("lsaquo", '\u{2039}'),
    ("rsaquo", '\u{203A}'), ("euro", '\u{20AC}'), ("trade", '\u{2122}'), ("larr", '\u{2190}'),
    ("uarr", '\u{2191}'), ("rarr", '\u{2192}'), ("darr", '\u{2193}'), ("harr", '\u{2194}'),
    ("minus", '\u{2212}'), ("infin", '\u{221E}'), ("equiv", '\u{2261}'), ("not", '\u{AC}'), ("sum", '\u{2211}'), ("hearts", '\u{2665}'),
    ("dagger", '\u{2020}'), ("spades", '\u{2660}'), ("asymp", '\u{2248}'), ("ne", '\u{2260}'),
    ("le", '\u{2264}'), ("ge", '\u{2265}'), ("ensp", '\u{2002}'), ("emsp", '\u{2003}'),
    ("thinsp", '\u{2009}'), ("zwnj", '\u{200C}'), ("zwj", '\u{200D}'), ("alpha", 'α'), ("beta", 'β'),
    ("gamma", 'γ'), ("delta", 'δ'), ("pi", 'π'), ("sigma", 'σ'), ("omega", 'ω'), ("Delta", 'Δ'),
    ("Omega", 'Ω'), ("check", '\u{2713}'), ("star", '\u{2606}'), ("num", '#'), ("lpar", '('), ("rpar", ')'),
];

/// Replaces `&amp;` and the like.
pub fn unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at + 1..];
        let (c, used) = reference(rest).unwrap_or(('&', 0));
        out.push(c);
        rest = &rest[used..];
    }
    out + rest
}

/// The character after `&`, and how long its name is.
fn reference(rest: &str) -> Option<(char, usize)> {
    let semicolon = |used: usize| used + rest[used..].starts_with(';') as usize;
    if let Some(number) = rest.strip_prefix('#') {
        let hex = number.starts_with(['x', 'X']);
        let digits = &number[hex as usize..];
        let radix = if hex { 16 } else { 10 };
        let len = digits.find(|c: char| !c.is_digit(radix)).unwrap_or(digits.len());
        let n = u32::from_str_radix(digits.get(..len).filter(|d| !d.is_empty())?, radix).unwrap_or(0xFFFD);
        let c = match n {
            0x80..=0x9F => WINDOWS[n as usize - 0x80],
            0 => '\u{FFFD}',
            n => char::from_u32(n).unwrap_or('\u{FFFD}'),
        };
        return Some((c, semicolon(1 + hex as usize + len)));
    }
    let len = rest.find(|c: char| !c.is_ascii_alphanumeric()).unwrap_or(rest.len());
    let c = NAMES.iter().find(|(name, _)| *name == &rest[..len])?.1;
    // Without the semicolon it may be a part of an address: `?a=1&copy=2`.
    let ended = rest[len..].starts_with(';') || !rest[len..].starts_with('=') && len < rest.len();
    ended.then(|| (c, semicolon(len)))
}

pub fn is_void(tag: &str) -> bool {
    matches!(
        tag,
        "area" | "base" | "br" | "col" | "embed" | "hr" | "img" | "input" | "link" | "meta" | "source" | "track" | "wbr"
    )
}

/// See [`Document::parse_with_comments`].
pub const COMMENT: &str = "!--";

/// Their content is text, not HTML.
fn is_raw(tag: &str) -> bool {
    matches!(tag, "script" | "style" | "textarea" | "title" | "xmp" | "iframe" | "noembed" | "noframes")
}

/// These do not start the body.
fn is_for_head(tag: &str) -> bool {
    matches!(tag, "head" | "title" | "meta" | "link" | "style" | "script" | "base" | "noscript" | "template")
}

/// Whether an open `open` ends where a `new` starts.
fn ends_before(open: &str, new: &str) -> bool {
    match open {
        "p" => matches!(
            new,
            "address" | "article" | "aside" | "blockquote" | "center" | "details" | "dir" | "div" | "dl" | "fieldset"
                | "figcaption" | "figure" | "footer" | "form" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "header" | "hr"
                | "main" | "menu" | "nav" | "ol" | "p" | "pre" | "section" | "table" | "ul" | "li" | "dt" | "dd"
        ),
        "li" => new == "li",
        "dt" | "dd" => matches!(new, "dt" | "dd"),
        "option" => matches!(new, "option" | "optgroup"),
        "td" | "th" => matches!(new, "td" | "th" | "tr" | "tbody" | "tfoot" | "thead"),
        "tr" => matches!(new, "tr" | "tbody" | "tfoot" | "thead"),
        "thead" | "tbody" | "tfoot" => matches!(new, "tbody" | "tfoot" | "thead"),
        "head" => new == "body",
        "a" => new == "a",
        _ => false,
    }
}

/// What an implied end does not reach beyond.
fn is_wall(tag: &str, new: &str) -> bool {
    match new {
        "li" => matches!(tag, "ul" | "ol" | "menu"),
        "td" | "th" | "tr" | "tbody" | "thead" | "tfoot" => tag == "table",
        "dt" | "dd" => tag == "dl",
        _ => matches!(tag, "table" | "td" | "th" | "button" | "select"),
    }
}

impl Document {
    pub fn parse(text: &str) -> Self {
        Self::read(text, false)
    }

    /// With the comments, which scripts use to find places: elements called [`COMMENT`] with
    /// their text as the only attribute.
    pub fn parse_with_comments(text: &str) -> Self {
        Self::read(text, true)
    }

    fn read(text: &str, comments: bool) -> Self {
        let html = Node { tag: "html".into(), ..Node::default() };
        let mut doc = Self { nodes: Vec::from([Node { children: Vec::from([HTML]), ..Node::default() }, html]), over: Vec::new() };
        let mut open = Vec::from([0, HTML]);
        let mut rest = text;
        while !rest.is_empty() && doc.nodes.len() < MAX_NODES {
            let at = rest.find('<').unwrap_or(rest.len());
            // A lone `<` is text.
            let is_tag = rest[at..].bytes().nth(1).is_some_and(|b| b.is_ascii_alphabetic() || b"/!?".contains(&b));
            if !is_tag {
                let end = rest[at..].char_indices().nth(1).map_or(rest.len(), |(i, _)| at + i);
                doc.add_text(&mut open, &unescape(&rest[..end]));
                rest = &rest[end..];
                continue;
            }
            if at > 0 {
                doc.add_text(&mut open, &unescape(&rest[..at]));
            }
            rest = &rest[at..];
            if let Some(comment) = rest.strip_prefix("<!--") {
                // `<!-->` is a whole one.
                let short = comment.strip_prefix('>').or(comment.strip_prefix("->"));
                let (text, after) = short.map_or_else(|| comment.split_once("-->").unwrap_or((comment, "")), |after| ("", after));
                rest = after;
                if comments {
                    doc.add_comment(&open, text);
                }
            } else if rest.starts_with("<!") || rest.starts_with("<?") {
                let (text, after) = rest[1..].split_once('>').unwrap_or((&rest[1..], ""));
                rest = after;
                if comments && !text.get(..8).is_some_and(|t| t.eq_ignore_ascii_case("!doctype")) {
                    doc.add_comment(&open, text.strip_prefix('!').unwrap_or(text));
                }
            } else if let Some(end) = rest.strip_prefix("</") {
                let (tag, _, _, after) = read_tag(end);
                rest = after;
                doc.close(&mut open, &tag);
            } else {
                let (tag, attrs, closed, after) = read_tag(&rest[1..]);
                rest = doc.start(&mut open, tag, attrs, closed, after);
            }
        }
        doc
    }

    /// Returns what is left after the tag and, for some, their content.
    fn start<'a>(&mut self, open: &mut Vec<usize>, tag: String, attrs: Vec<(String, String)>, closed: bool, after: &'a str) -> &'a str {
        if tag == "html" || tag == "body" {
            let n = if tag == "html" { HTML } else { self.open_body(open) };
            // Only once; but it may bring more attributes.
            if self.nodes[n].attrs.len() < 100 {
                self.nodes[n].attrs.extend(attrs);
            }
            return after;
        }
        if tag == "head" && self.body().is_some() {
            return after;
        }
        if !is_for_head(&tag) {
            self.open_body(open);
        }
        while let Some(at) = open.iter().rposition(|n| ends_before(&self.nodes[*n].tag, &tag)) {
            if open[at + 1..].iter().any(|n| is_wall(&self.nodes[*n].tag, &tag)) {
                break;
            }
            open.truncate(at);
        }
        let node = self.add(open, Node { tag, attrs, ..Node::default() });
        let tag = &self.nodes[node].tag;
        if is_raw(tag) {
            let (content, rest) = raw_content(after, tag);
            let text = if matches!(tag.as_str(), "title" | "textarea") { unescape(content) } else { content.to_string() };
            if tag != "iframe" && !(tag == "script" && text.is_empty()) {
                self.add(&[node], Node { text, ..Node::default() });
            }
            return rest;
        }
        // `<path/>` in drawings; in HTML the slash means nothing, but there it is not used.
        if !is_void(tag) && !closed && open.len() < MAX_OPEN {
            open.push(node);
        }
        after
    }

    fn body(&self) -> Option<usize> {
        self.nodes[HTML].children.iter().copied().find(|n| self.nodes[*n].tag == "body")
    }

    /// Pages may leave out `<body>`: it starts with the first thing that belongs there.
    fn open_body(&mut self, open: &mut Vec<usize>) -> usize {
        if let Some(body) = open.get(2).filter(|n| self.nodes[**n].tag == "body") {
            return *body;
        }
        open.truncate(2);
        let body = self.body().unwrap_or_else(|| self.add(open, Node { tag: "body".into(), ..Node::default() }));
        open.push(body);
        body
    }

    fn close(&mut self, open: &mut Vec<usize>, tag: &str) {
        if matches!(tag, "html" | "body") {
            return; // What follows still belongs to the page.
        }
        let found = open.iter().rposition(|n| self.nodes[*n].tag == tag);
        match found {
            Some(at) if at > 0 => {
                // A stray `</p>` in a cell does not end the table around it.
                let is_table = matches!(tag, "table" | "tr" | "td" | "th" | "tbody" | "thead" | "tfoot");
                if is_table || !open[at + 1..].iter().any(|n| matches!(self.nodes[*n].tag.as_str(), "td" | "th" | "table")) {
                    open.truncate(at);
                }
            }
            _ if tag == "br" => drop(self.add(open, Node { tag: "br".into(), ..Node::default() })),
            _ => {}
        }
    }

    fn add(&mut self, open: &[usize], node: Node) -> usize {
        let parent = open[open.len().min(MAX_DEPTH) - 1];
        let place = self.nodes[parent].children.len();
        self.nodes.push(Node { parent, place, ..node });
        let n = self.nodes.len() - 1;
        self.nodes[parent].children.push(n);
        n
    }

    fn add_comment(&mut self, open: &[usize], text: &str) {
        self.add(open, Node { tag: COMMENT.into(), attrs: Vec::from([(String::from("text"), text.into())]), ..Node::default() });
    }

    fn add_text(&mut self, open: &mut Vec<usize>, text: &str) {
        if open.len() < 3 || self.nodes[open[2]].tag != "body" {
            if text.trim().is_empty() {
                return;
            }
            self.open_body(open);
        }
        let parent = open[open.len().min(MAX_DEPTH) - 1];
        // The line end after `<pre>` does not count.
        let first = self.nodes[parent].children.is_empty() && self.nodes[parent].tag == "pre";
        let text = if first { text.strip_prefix('\n').unwrap_or(text) } else { text };
        match self.nodes[parent].children.last().copied() {
            Some(last) if self.nodes[last].tag.is_empty() => self.nodes[last].text.push_str(text),
            _ => drop(self.add(open, Node { text: text.into(), ..Node::default() })),
        }
    }

    pub fn tag(&self, n: usize) -> &str {
        &self.nodes[n].tag
    }

    pub fn is_text(&self, n: usize) -> bool {
        n != 0 && self.nodes[n].tag.is_empty()
    }

    pub fn attr(&self, n: usize, name: &str) -> Option<&str> {
        self.nodes[n].attrs.iter().find(|a| a.0 == name).map(|a| a.1.as_str())
    }

    pub fn find(&self, tag: &str) -> Option<usize> {
        self.nodes.iter().position(|n| n.tag == tag)
    }

    /// All text in a node.
    pub fn text(&self, n: usize) -> String {
        let mut out = String::new();
        let mut left = Vec::from([n]);
        while let Some(n) = left.pop() {
            out.push_str(&self.nodes[n].text);
            left.extend(self.nodes[n].children.iter().rev());
        }
        out
    }

    /// Hides what is only for browsers without scripts, or shows it again.
    pub fn with_scripts(&mut self, on: bool) {
        for n in self.nodes.iter_mut().filter(|n| n.tag == "noscript") {
            n.attrs.retain(|a| a.0 != "hidden");
            if on {
                n.attrs.push(("hidden".into(), String::new()));
            }
        }
    }

    /// Whether anything in it needs scripts.
    pub fn has_scripts(&self) -> bool {
        self.nodes.iter().any(|n| n.tag == "script" || n.attrs.iter().any(|a| a.0.starts_with("on") || a.1.starts_with("javascript:")))
    }

    pub fn title(&self) -> String {
        let title = self.find("title").map_or(String::new(), |n| self.text(n));
        title.split_whitespace().collect::<Vec<_>>().join(" ")
    }

    /// An element and all around it, the innermost first.
    pub fn chain(&self, n: usize) -> Vec<usize> {
        core::iter::successors(Some(n), |n| Some(self.nodes[*n].parent)).take_while(|n| *n != 0).collect()
    }

    pub fn is_inside(&self, mut n: usize, tag: &str) -> Option<usize> {
        while n != 0 {
            n = self.nodes[n].parent;
            if self.nodes[n].tag == tag {
                return Some(n);
            }
        }
        None
    }

    /// Where the form of a button or field leads: address with the fields. `values` has what
    /// the user entered; `line`: see [`crate::encode_parts`]. `Err`: the reason why not.
    pub fn submit(&self, from: usize, values: &dyn Entered, line: &str) -> Result<Submission, &'static str> {
        // A script can send a form without a button.
        let alone = self.tag(from) == "form";
        let form = if alone { from } else { self.form_of(from).ok_or("this button needs scripts")? };
        // The Enter key in a field is like pressing the first button.
        let is_button = |n: usize| matches!((self.tag(n), self.field_kind(n).to_ascii_lowercase().as_str()), ("input", "submit" | "image") | ("button", "submit"));
        let from = match alone || is_button(from) {
            true => from,
            false => (0..self.nodes.len()).find(|n| is_button(*n) && self.form_of(*n) == Some(form)).unwrap_or(from),
        };
        // The button can say something else than the form.
        let said = |name: &str| self.attr(from, &alloc::format!("form{name}")).or_else(|| self.attr(form, name)).map(str::trim);
        let post = match said("method").unwrap_or("get").to_ascii_lowercase().as_str() {
            "post" => true,
            "dialog" => return Err("this button needs scripts"),
            _ => false,
        };
        let mut fields = Vec::new();
        for n in 0..self.nodes.len() {
            let Some(name) = self.attr(n, "name").filter(|n| !n.is_empty()) else { continue };
            if self.form_of(n) != Some(form) || self.attr(n, "disabled").is_some() {
                continue;
            }
            let own = || values.text(n).unwrap_or_else(|| self.attr(n, "value").unwrap_or("").into());
            let value = match (self.tag(n), self.field_kind(n)) {
                ("input", "checkbox" | "radio") if self.attr(n, "checked").is_none() => continue,
                ("input", "checkbox" | "radio") => self.attr(n, "value").unwrap_or("on").into(),
                ("input", "file") => {
                    let file = values.file(n);
                    let node = file.is_some().then_some(n);
                    fields.push((name.to_string(), Value::File(file.unwrap_or_default(), node)));
                    continue;
                }
                ("input", "reset" | "button") => continue,
                ("input" | "button", "submit" | "image") if n != from => continue,
                ("input" | "button", _) => own(),
                ("textarea", _) => values.text(n).unwrap_or_else(|| self.text(n)),
                ("select", _) => match self.chosen(n) {
                    Some(o) => self.attr(o, "value").map_or_else(|| self.text(o).trim().into(), String::from),
                    None => continue,
                },
                _ => continue,
            };
            let value: String = value;
            fields.push((name.to_string(), Value::Text(value.replace("\r\n", "\n").replace('\n', "\r\n"))));
        }
        // Files can only be sent in parts. Else a form just says how they are called.
        let plain = || fields.iter().map(|(n, v)| (n.clone(), match v { Value::Text(t) | Value::File(t, _) => t.clone() })).collect::<Vec<_>>();
        let action = said("action").unwrap_or("").split('#').next().unwrap_or("");
        if !post {
            let action = action.split('?').next().unwrap_or("");
            return Ok(Submission { address: alloc::format!("{action}?{}", crate::encode_form(&plain())), post: None });
        }
        let parts = said("enctype").is_some_and(|e| e.eq_ignore_ascii_case("multipart/form-data"));
        let post = match parts {
            true => crate::encode_parts(&fields, line),
            false => Post { kind: "application/x-www-form-urlencoded".into(), data: crate::encode_form(&plain()), files: Vec::new() },
        };
        Ok(Submission { address: action.into(), post: Some(post) })
    }

    /// The form that a field or button belongs to.
    pub fn form_of(&self, n: usize) -> Option<usize> {
        let Some(id) = self.attr(n, "form") else { return self.is_inside(n, "form") };
        (0..self.nodes.len()).find(|f| self.tag(*f) == "form" && self.attr(*f, "id") == Some(id))
    }

    /// The type of an input field or button, `text` if it is not a special one.
    pub fn field_kind(&self, n: usize) -> &str {
        let usual = if self.tag(n) == "button" { "submit" } else { "text" };
        self.attr(n, "type").filter(|t| !t.is_empty()).unwrap_or(usual)
    }

    /// What pressing a box, a list or the title of a "more" changes. `false`: nothing.
    pub fn press(&mut self, n: usize) -> bool {
        let is = |doc: &Self, n: usize, kind: &str| doc.tag(n) == "input" && doc.field_kind(n).eq_ignore_ascii_case(kind);
        if self.tag(n) == "summary" {
            let above = self.nodes[n].parent;
            self.toggle(above, "open");
        } else if is(self, n, "checkbox") {
            self.toggle(n, "checked");
        } else if is(self, n, "radio") {
            let (form, name) = (self.is_inside(n, "form"), self.attr(n, "name").map(String::from));
            for other in 0..self.nodes.len() {
                if is(self, other, "radio") && self.attr(other, "name") == name.as_deref() && self.is_inside(other, "form") == form {
                    self.nodes[other].attrs.retain(|a| a.0 != "checked");
                }
            }
            self.toggle(n, "checked");
        } else if self.tag(n) == "select" {
            let options = self.options(n);
            let Some(now) = self.chosen(n) else { return false };
            let at = options.iter().position(|o| *o == now).unwrap_or(0);
            for o in &options {
                self.nodes[*o].attrs.retain(|a| a.0 != "selected");
            }
            self.toggle(options[(at + 1) % options.len()], "selected");
        } else {
            return false;
        }
        true
    }

    fn toggle(&mut self, n: usize, name: &str) {
        let attrs = &mut self.nodes[n].attrs;
        match attrs.iter().position(|a| a.0 == name) {
            Some(i) => drop(attrs.remove(i)),
            None => attrs.push((name.into(), String::new())),
        }
    }

    fn options(&self, select: usize) -> Vec<usize> {
        let inside = (select + 1..self.nodes.len()).take_while(|n| self.is_inside(*n, "select") == Some(select));
        inside.filter(|n| self.tag(*n) == "option").collect()
    }

    /// The option of a list that counts.
    pub fn chosen(&self, select: usize) -> Option<usize> {
        let options = self.options(select);
        options.iter().find(|n| self.attr(**n, "selected").is_some()).or(options.first()).copied()
    }
}

/// The text up to the end tag, and what follows that.
fn raw_content<'a>(text: &'a str, tag: &str) -> (&'a str, &'a str) {
    let mut from = 0;
    while let Some(i) = text[from..].find("</") {
        let at = from + i;
        let name = text.as_bytes().get(at + 2..at + 2 + tag.len());
        if name.is_some_and(|n| n.eq_ignore_ascii_case(tag.as_bytes())) {
            let after = text[at..].find('>').map_or("", |i| &text[at + i + 1..]);
            return (&text[..at], after);
        }
        from = at + 2;
    }
    (text, "")
}

/// Reads a tag after `<`: name, attributes, whether it ends with `/>`, and the rest.
fn read_tag(text: &str) -> (String, Vec<(String, String)>, bool, &str) {
    let space = |c: char| c.is_ascii_whitespace();
    let end = text.find(|c: char| space(c) || c == '>' || c == '/').unwrap_or(text.len());
    let tag = text[..end].to_ascii_lowercase();
    let mut attrs = Vec::new();
    let mut rest = &text[end..];
    let mut closed = false;
    loop {
        rest = rest.trim_start_matches(space);
        if let Some(after) = rest.strip_prefix('>') {
            return (tag, attrs, closed, after);
        }
        if let Some(after) = rest.strip_prefix('/') {
            closed = after.starts_with('>');
            rest = after;
            continue;
        }
        if rest.is_empty() {
            return (tag, attrs, closed, "");
        }
        let first = rest.chars().next().map_or(1, char::len_utf8);
        let end = rest[first..].find(|c: char| space(c) || "=>/".contains(c)).map_or(rest.len(), |i| first + i);
        let name = rest[..end].to_ascii_lowercase();
        rest = rest[end..].trim_start_matches(space);
        let mut value = "";
        if let Some(after) = rest.strip_prefix('=') {
            let after = after.trim_start_matches(space);
            let quote = after.chars().next().filter(|c| "\"'".contains(*c));
            (value, rest) = match quote {
                Some(q) => after[1..].split_once(q).unwrap_or((&after[1..], "")),
                None => after.split_at(after.find(|c| space(c) || c == '>').unwrap_or(after.len())),
            };
        }
        if attrs.len() < 100 && !attrs.iter().any(|a: &(String, String)| a.0 == name) {
            attrs.push((name, unescape_attr(value)));
        }
    }
}

fn unescape_attr(value: &str) -> String {
    if value.contains('&') { unescape(value) } else { value.into() }
}
