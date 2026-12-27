//! Turns a web page into a list of things to draw. Knows HTML, a useful part of CSS, and no
//! scripts. Pages come from strangers: every size and depth is limited, and nothing in a
//! page is an error, only something that is ignored.
#![no_std]

extern crate alloc;

pub mod css;
pub mod html;
pub mod layout;
mod records;
pub mod style;

use alloc::string::String;
use alloc::vec::Vec;

pub use html::{Document, Submission};
pub use layout::{layout, layout_with, Item, Page};

/// How a piece of text looks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Font {
    /// In pixels.
    pub size: u16,
    pub bold: bool,
    pub italic: bool,
    pub mono: bool,
}

/// Knows how wide text is. All layout is in whole pixels.
pub trait Measure {
    fn width(&self, text: &str, font: Font) -> i32;
}

/// The value of `charset=` in a content type or `<meta>`.
fn charset(text: &str) -> Option<&str> {
    let at = text.to_ascii_lowercase().find("charset=")? + 8;
    let rest = text.get(at..)?.trim_start_matches(['"', '\'', ' ']);
    let end = rest.find(|c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '_').unwrap_or(rest.len());
    Some(&rest[..end])
}

/// Text from bytes, in the encoding that the server or the page names.
pub fn decode(bytes: &[u8], content_type: &str) -> String {
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    if let Ok(text) = core::str::from_utf8(bytes) {
        return text.into();
    }
    let head = String::from_utf8_lossy(&bytes[..bytes.len().min(2048)]);
    let name = charset(content_type).or(charset(&head)).unwrap_or("").to_ascii_lowercase();
    if name.is_empty() || name == "utf-8" || name == "utf8" {
        return String::from_utf8_lossy(bytes).into_owned();
    }
    // Windows-1252, which is also right for most of the others from the west.
    bytes.iter().map(|b| if (0x80..0xA0).contains(b) { html::WINDOWS[*b as usize - 0x80] } else { *b as char }).collect()
}

/// `a=1&b=x+y` as forms send it.
pub fn encode_form(fields: &[(String, String)]) -> String {
    let mut out = String::new();
    for (name, value) in fields {
        if !out.is_empty() {
            out.push('&');
        }
        encode_part(name, &mut out);
        out.push('=');
        encode_part(value, &mut out);
    }
    out
}

/// The other way in which forms send data; content type and data.
pub fn encode_parts(fields: &[(String, String)]) -> (String, String) {
    // The line between the parts must not occur in them.
    let mut number = 1u64;
    let mut line = String::from("----VayraOSForm");
    while fields.iter().any(|(n, v)| n.contains(&line) || v.contains(&line)) {
        line = alloc::format!("----VayraOSForm{number}");
        number += 1;
    }
    let mut out = String::new();
    for (name, value) in fields {
        let name = name.replace('"', "%22").replace('\r', "%0D").replace('\n', "%0A");
        out += &alloc::format!("--{line}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n");
    }
    out += &alloc::format!("--{line}--\r\n");
    (alloc::format!("multipart/form-data; boundary={line}"), out)
}

fn encode_part(text: &str, out: &mut String) {
    for b in text.bytes() {
        match b {
            b' ' => out.push('+'),
            b if b.is_ascii_alphanumeric() || b"-_.*".contains(&b) => out.push(b as char),
            b => out.push_str(&percent(b)),
        }
    }
}

fn percent(b: u8) -> String {
    alloc::format!("%{b:02X}")
}

/// An address from a page with everything encoded that must not be in a request.
pub fn encode_address(text: &str) -> String {
    let mut out = String::new();
    for b in text.trim().bytes().filter(|b| !b"\t\r\n".contains(b)) {
        match b {
            b if b.is_ascii_graphic() && !b"\"<>`".contains(&b) => out.push(b as char),
            b => out.push_str(&percent(b)),
        }
    }
    out
}

/// Images and style sheets that a page asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wanted {
    pub node: usize,
    pub address: String,
}

pub fn style_sheets(doc: &Document) -> Vec<Wanted> {
    let is_sheet = |n: usize| {
        let rel = doc.attr(n, "rel").unwrap_or("").to_ascii_lowercase();
        let mut rel = rel.split_ascii_whitespace();
        let media = doc.attr(n, "media").unwrap_or("all");
        rel.clone().any(|r| r == "stylesheet") && !rel.any(|r| r == "alternate") && css::media(media, 1000)
    };
    let links = (0..doc.nodes.len()).filter(|n| doc.tag(*n) == "link" && is_sheet(*n));
    links.filter_map(|node| Some(Wanted { node, address: doc.attr(node, "href")?.into() })).collect()
}

#[cfg(test)]
mod tests;
