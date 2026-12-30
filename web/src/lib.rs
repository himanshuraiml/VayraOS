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

/// Largest `data:` URL accepted for a picture.
pub const MAX_DATA: usize = 2 << 20;

/// Whether an address is a `data:` URL, in any letter case.
pub fn is_data(address: &str) -> bool {
    address.get(..5).is_some_and(|s| s.eq_ignore_ascii_case("data:"))
}

/// Parses a `data:` URL into its media type and decoded bytes.
pub fn data_url(address: &str) -> Option<(String, Vec<u8>)> {
    if address.len() > MAX_DATA || !is_data(address) {
        return None;
    }
    let (head, body) = address[5..].split_once(',')?;
    let (media, is_base64) = match head.rsplit_once(';') {
        Some((before, last)) if last.trim().eq_ignore_ascii_case("base64") => (before.trim(), true),
        _ => (head.trim(), false),
    };
    let media = if media.is_empty() { "text/plain;charset=US-ASCII" } else { media };
    let decoded = percent_decode(body);
    let bytes = if is_base64 { from_base64(&decoded)? } else { decoded };
    Some((media.into(), bytes))
}

fn percent_decode(text: &str) -> Vec<u8> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if let (Some(&hi), Some(&lo)) = (bytes.get(i + 1), bytes.get(i + 2)) {
                if let (Some(hi), Some(lo)) = (hex(hi), hex(lo)) {
                    out.push(hi << 4 | lo);
                    i += 3;
                    continue;
                }
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    out
}

fn hex(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Decodes standard base64, ignoring ASCII whitespace and allowing missing `=` padding.
fn from_base64(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(bytes.len() / 4 * 3);
    let (mut all, mut bits, mut data, mut pad) = (0u32, 0u8, 0usize, 0usize);
    for &b in bytes {
        if b.is_ascii_whitespace() {
            continue;
        }
        if b == b'=' {
            pad += 1;
            if pad > 2 {
                return None;
            }
            continue;
        }
        if pad > 0 {
            return None;
        }
        let n = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        data += 1;
        all = all << 6 | n as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((all >> bits) as u8);
        }
    }
    let ok = if pad == 0 { data % 4 != 1 } else { (data + pad) % 4 == 0 };
    ok.then_some(out)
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
