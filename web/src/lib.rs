//! Turns a web page into a list of things to draw. Knows HTML, a useful part of CSS, and no
//! scripts. Pages come from strangers: every size and depth is limited, and nothing in a
//! page is an error, only something that is ignored.
#![no_std]

extern crate alloc;

pub mod css;
pub mod html;
pub mod layout;
mod order;
mod records;
pub mod policy;
pub mod select;
pub mod socket;
pub mod style;

use alloc::string::String;
use alloc::vec::Vec;

pub use html::{Document, Entered, Post, Submission};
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

/// The value of a field in a form.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    Text(String),
    /// The name of a file and the number of the field; an empty one if none was chosen.
    File(String, Option<usize>),
}

/// The other way in which forms send data. `line` must be hard to guess: it separates the
/// parts, and a file could else pretend to be several.
pub fn encode_parts(fields: &[(String, Value)], line: &str) -> Post {
    let clean = |t: &str| t.replace('"', "%22").replace('\r', "%0D").replace('\n', "%0A");
    let mut out = String::new();
    let mut files = Vec::new();
    for (name, value) in fields {
        out += &alloc::format!("--{line}\r\nContent-Disposition: form-data; name=\"{}\"", clean(name));
        match value {
            Value::Text(text) => out += &alloc::format!("\r\n\r\n{text}\r\n"),
            Value::File(file, node) => {
                out += &alloc::format!("; filename=\"{}\"\r\nContent-Type: {}\r\n\r\n", clean(file), kind_of(file));
                files.extend(node.map(|n| (out.len(), n)));
                out += "\r\n";
            }
        }
    }
    out += &alloc::format!("--{line}--\r\n");
    Post { kind: alloc::format!("multipart/form-data; boundary={line}"), data: out, files }
}

/// The content type that the name of a file suggests.
fn kind_of(file: &str) -> &'static str {
    let ending = file.rsplit_once('.').map_or(String::new(), |(_, e)| e.to_ascii_lowercase());
    match ending.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "svg" => "image/svg+xml",
        "txt" | "md" => "text/plain",
        "csv" => "text/csv",
        "html" | "htm" => "text/html",
        "json" => "application/json",
        "pdf" => "application/pdf",
        "zip" => "application/zip",
        "mp3" => "audio/mpeg",
        "m4a" | "m4b" => "audio/mp4",
        "aac" => "audio/aac",
        "ogg" => "audio/ogg",
        "wav" => "audio/wav",
        _ => "application/octet-stream",
    }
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

pub fn base64(bytes: &[u8]) -> String {
    const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for three in bytes.chunks(3) {
        let n = three.iter().fold(0u32, |n, b| n << 8 | *b as u32) << (8 * (3 - three.len()));
        let letter = |i: usize| if i <= three.len() { LETTERS[(n >> (18 - 6 * i)) as usize & 63] as char } else { '=' };
        out.extend((0..4).map(letter));
    }
    out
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
