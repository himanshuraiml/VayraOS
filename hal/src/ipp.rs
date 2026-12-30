//! IPP (RFC 8010/8011), PWG Raster (PWG 5102.4), and Apple Raster (UNIRAST) codec.
//! Everything read from the network is untrusted: sizes, attribute counts, and values are strictly bounded.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::net::Ipv6Addr;

use crate::http::Url;

pub const DEFAULT_PORT: u16 = 631;
pub const DEFAULT_PATH: &str = "/ipp/print";
pub const MAX_URI: usize = 1024;
pub const MAX_RESPONSE: usize = 256 * 1024;
pub const MAX_ATTRIBUTES: usize = 1000;
pub const MAX_VALUES: usize = 1000;
pub const MAX_TEXT_CHARS: usize = 200;
const MAX_COLLECTION_DEPTH: usize = 8;
const MAX_DPI: i32 = 10_000;

pub const IPP_VERSION: (u8, u8) = (2, 0);

pub const OP_PRINT_JOB: u16 = 0x0002;
pub const OP_CANCEL_JOB: u16 = 0x0008;
pub const OP_GET_JOB_ATTRIBUTES: u16 = 0x0009;
pub const OP_GET_PRINTER_ATTRIBUTES: u16 = 0x000B;

const TAG_OPERATION: u8 = 0x01;
const TAG_JOB: u8 = 0x02;
const TAG_END: u8 = 0x03;
const TAG_PRINTER: u8 = 0x04;
const TAG_UNSUPPORTED: u8 = 0x05;

const TAG_INTEGER: u8 = 0x21;
const TAG_BOOLEAN: u8 = 0x22;
const TAG_ENUM: u8 = 0x23;
const TAG_DATE_TIME: u8 = 0x31;
const TAG_RESOLUTION: u8 = 0x32;
const TAG_RANGE_OF_INTEGER: u8 = 0x33;
const TAG_BEG_COLLECTION: u8 = 0x34;
const TAG_TEXT_WITH_LANG: u8 = 0x35;
const TAG_NAME_WITH_LANG: u8 = 0x36;
const TAG_END_COLLECTION: u8 = 0x37;
const TAG_TEXT_WITHOUT_LANG: u8 = 0x41;
const TAG_NAME_WITHOUT_LANG: u8 = 0x42;
const TAG_KEYWORD: u8 = 0x44;
const TAG_URI: u8 = 0x45;
const TAG_CHARSET: u8 = 0x47;
const TAG_NATURAL_LANG: u8 = 0x48;
const TAG_MIME_MEDIA_TYPE: u8 = 0x49;

pub const PWG_HEADER_LEN: usize = 1796;
pub const APPLE_HEADER_LEN: usize = 32;

const REQUESTED_PRINTER_ATTRS: [&str; 15] = [
    "printer-name",
    "printer-make-and-model",
    "printer-state",
    "printer-state-reasons",
    "document-format-supported",
    "pwg-raster-document-resolution-supported",
    "pwg-raster-document-type-supported",
    "pwg-raster-document-sheet-back",
    "urf-supported",
    "media-default",
    "media-ready",
    "media-supported",
    "sides-supported",
    "copies-supported",
    "color-supported",
];

const REQUESTED_JOB_ATTRS: [&str; 3] = ["job-id", "job-state", "job-state-reasons"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Address {
    /// HTTP/HTTPS URL to POST IPP requests to.
    pub url: Url,
    /// `ipp://` or `ipps://` URI sent as the `printer-uri` attribute.
    pub uri: String,
}

/// Parses what the user typed as a printer address.
/// Accepts bare hosts/IPv4, `[ipv6]`, optional port (default 631), optional path (default `/ipp/print`),
/// and `ipp://`, `ipps://`, `http://`, or `https://` schemes.
pub fn parse_address(input: &str) -> Option<Address> {
    let text = input.trim();
    if text.is_empty() || text.len() > MAX_URI || !text.bytes().all(|b| b.is_ascii_graphic()) {
        return None;
    }
    if text.contains(['#', '@', '\\']) {
        return None;
    }
    let (secure, rest) = match text.split_once("://") {
        Some((s, rest)) if s.eq_ignore_ascii_case("ipp") || s.eq_ignore_ascii_case("http") => (false, rest),
        Some((s, rest)) if s.eq_ignore_ascii_case("ipps") || s.eq_ignore_ascii_case("https") => (true, rest),
        Some(_) => return None,
        None => (false, text),
    };
    let end = rest.find('/').unwrap_or(rest.len());
    let (place, raw_path) = rest.split_at(end);
    let (ipv6, place) = match place.strip_prefix('[') {
        Some(inner) => {
            let (addr, port_part) = inner.split_once(']')?;
            (Some(addr.parse::<Ipv6Addr>().ok()?), port_part)
        }
        None => (None, place),
    };
    let (host, port) = match place.split_once(':') {
        Some((h, p)) => {
            if p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            (h, p.parse::<u16>().ok().filter(|v| *v != 0)?)
        }
        None => (place, DEFAULT_PORT),
    };
    let ok_host_byte = |b: u8| b.is_ascii_alphanumeric() || b == b'-' || b == b'.';
    let host = match ipv6 {
        Some(addr) if host.is_empty() => format!("[{addr}]"),
        None if !host.is_empty()
            && host.len() <= 253
            && host.bytes().all(ok_host_byte)
            && !host.starts_with('.')
            && !host.ends_with('.')
            && !host.contains("..") =>
        {
            host.to_ascii_lowercase()
        }
        _ => return None,
    };
    let path = if raw_path.is_empty() { DEFAULT_PATH } else { raw_path };
    if !path.starts_with('/') || path.contains('?') {
        return None;
    }
    let http_scheme = if secure { "https" } else { "http" };
    let ipp_scheme = if secure { "ipps" } else { "ipp" };
    let url = Url::parse(&format!("{http_scheme}://{host}:{port}{path}"))?;
    let uri = format!("{ipp_scheme}://{host}:{port}{path}");
    Some(Address { url, uri })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IppError {
    TooLarge,
    Truncated,
    Invalid,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PrinterInfo {
    pub printer_name: String,
    pub make_and_model: String,
    /// RFC 8011 printer-state: 3 idle, 4 processing, 5 stopped.
    pub printer_state: Option<i32>,
    pub printer_state_reasons: Vec<String>,
    pub document_formats: Vec<String>,
    pub pwg_resolutions: Vec<(u32, u32)>,
    pub pwg_types: Vec<String>,
    pub sheet_back: Option<String>,
    pub urf_supported: Vec<String>,
    pub media_default: Option<String>,
    pub media_ready: Vec<String>,
    pub media_supported: Vec<String>,
    pub sides_supported: Vec<String>,
    pub copies_range: Option<(u32, u32)>,
    pub color_supported: bool,
    pub job_id: Option<u32>,
    /// RFC 8011 job-state: 3 pending, 4 held, 5 processing, 6 stopped, 7 canceled, 8 aborted, 9 completed.
    pub job_state: Option<i32>,
    pub job_state_reasons: Vec<String>,
}

impl PrinterInfo {
    pub fn supports_pwg(&self) -> bool {
        self.document_formats.iter().any(|f| f.eq_ignore_ascii_case("image/pwg-raster"))
    }

    pub fn supports_urf(&self) -> bool {
        self.document_formats.iter().any(|f| f.eq_ignore_ascii_case("image/urf"))
    }

    pub fn supports_duplex(&self) -> bool {
        self.sides_supported.iter().any(|s| s == "two-sided-long-edge" || s == "two-sided-short-edge")
            || self.urf_supported.iter().any(|u| matches!(u.as_str(), "DM1" | "DM2" | "DM3" | "DM4"))
    }

    pub fn sheet_back_mode(&self, kind: RasterKind) -> SheetBack {
        match kind {
            RasterKind::Pwg => match self.sheet_back.as_deref() {
                Some("flipped") => SheetBack::Flipped,
                Some("rotated") => SheetBack::Rotated,
                Some("manual-tumble") => SheetBack::ManualTumble,
                _ => SheetBack::Normal,
            },
            RasterKind::Apple => {
                if self.urf_supported.iter().any(|u| u == "DM2") {
                    SheetBack::Flipped
                } else if self.urf_supported.iter().any(|u| u == "DM3") {
                    SheetBack::Rotated
                } else if self.urf_supported.iter().any(|u| u == "DM4") {
                    SheetBack::ManualTumble
                } else {
                    SheetBack::Normal
                }
            }
        }
    }

    pub fn supports_color_raster(&self, kind: RasterKind) -> bool {
        if !self.color_supported {
            return false;
        }
        match kind {
            RasterKind::Pwg => self.pwg_types.is_empty() || self.pwg_types.iter().any(|t| t.eq_ignore_ascii_case("srgb_8")),
            RasterKind::Apple => self.urf_supported.iter().any(|u| u.eq_ignore_ascii_case("SRGB24")),
        }
    }

    pub fn supports_media(&self, name: &str) -> bool {
        self.media_default.as_deref() == Some(name)
            || self.media_ready.iter().any(|m| m == name)
            || self.media_supported.iter().any(|m| m == name)
    }

    /// Parses square DPI values advertised in `urf-supported` entries such as `RS300` or `RS200-300-600`.
    pub fn urf_resolutions(&self) -> Vec<(u32, u32)> {
        let mut out = Vec::new();
        for item in &self.urf_supported {
            if let Some(rest) = item.strip_prefix("RS") {
                for part in rest.split('-') {
                    if let Ok(dpi) = part.parse::<u32>() {
                        if (72..=MAX_DPI as u32).contains(&dpi) && !out.contains(&(dpi, dpi)) {
                            out.push((dpi, dpi));
                        }
                    }
                }
            }
        }
        out
    }

    pub fn supports_color_mode(&self, mode: &str, kind: RasterKind) -> bool {
        match mode {
            "color" => self.supports_color_raster(kind),
            "monochrome" => {
                self.color_supported
                    || self.pwg_types.iter().any(|t| t.to_ascii_lowercase().starts_with("sgray"))
                    || self.urf_supported.iter().any(|u| u.starts_with('W'))
            }
            _ => false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Response {
    pub version: (u8, u8),
    /// Status code in responses (same header slot as operation id in requests).
    pub status: u16,
    pub request_id: u32,
    pub info: PrinterInfo,
}

#[derive(Debug, Clone)]
pub struct JobOptions<'a> {
    pub job_name: &'a str,
    pub document_format: &'a str,
    pub copies: Option<u32>,
    pub sides: Option<&'a str>,
    pub media: Option<&'a str>,
    pub color_mode: Option<&'a str>,
}

fn push_header(out: &mut Vec<u8>, operation: u16, request_id: u32) {
    out.push(IPP_VERSION.0);
    out.push(IPP_VERSION.1);
    out.extend_from_slice(&operation.to_be_bytes());
    out.extend_from_slice(&request_id.to_be_bytes());
}

fn push_attr(out: &mut Vec<u8>, tag: u8, name: &str, value: &[u8]) {
    let name_bytes = name.as_bytes();
    let nlen = name_bytes.len().min(u16::MAX as usize);
    let vlen = value.len().min(u16::MAX as usize);
    out.push(tag);
    out.extend_from_slice(&(nlen as u16).to_be_bytes());
    out.extend_from_slice(&name_bytes[..nlen]);
    out.extend_from_slice(&(vlen as u16).to_be_bytes());
    out.extend_from_slice(&value[..vlen]);
}

fn push_text_attr(out: &mut Vec<u8>, tag: u8, name: &str, value: &str) {
    let clean = clean_text(value.as_bytes());
    push_attr(out, tag, name, clean.as_bytes());
}

fn push_common_op_attrs(out: &mut Vec<u8>, printer_uri: &str) {
    out.push(TAG_OPERATION);
    push_attr(out, TAG_CHARSET, "attributes-charset", b"utf-8");
    push_attr(out, TAG_NATURAL_LANG, "attributes-natural-language", b"en");
    push_attr(out, TAG_URI, "printer-uri", printer_uri.as_bytes());
}

/// Encodes a Get-Printer-Attributes request for the printer properties we use.
pub fn get_printer_attributes(request_id: u32, printer_uri: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(512);
    push_header(&mut out, OP_GET_PRINTER_ATTRIBUTES, request_id);
    push_common_op_attrs(&mut out, printer_uri);
    push_attr(&mut out, TAG_NAME_WITHOUT_LANG, "requesting-user-name", b"user");
    for (i, attr) in REQUESTED_PRINTER_ATTRS.iter().enumerate() {
        let name = if i == 0 { "requested-attributes" } else { "" };
        push_attr(&mut out, TAG_KEYWORD, name, attr.as_bytes());
    }
    out.push(TAG_END);
    out
}

/// Encodes the IPP header and attributes for a Print-Job request, without the document bytes.
/// Job template attributes are emitted only if `caps` reports that the printer supports them.
pub fn print_job_head(request_id: u32, printer_uri: &str, opts: &JobOptions<'_>, caps: &PrinterInfo, kind: RasterKind) -> Vec<u8> {
    let mut out = Vec::with_capacity(512);
    push_header(&mut out, OP_PRINT_JOB, request_id);
    push_common_op_attrs(&mut out, printer_uri);
    push_attr(&mut out, TAG_NAME_WITHOUT_LANG, "requesting-user-name", b"user");
    push_text_attr(&mut out, TAG_NAME_WITHOUT_LANG, "job-name", opts.job_name);
    push_attr(&mut out, TAG_MIME_MEDIA_TYPE, "document-format", opts.document_format.as_bytes());

    let mut started_job = false;
    let mut start_job = |buf: &mut Vec<u8>| {
        if !started_job {
            buf.push(TAG_JOB);
            started_job = true;
        }
    };
    if let Some(copies) = opts.copies.filter(|&c| c >= 1 && caps.copies_range.is_some_and(|(lo, hi)| c >= lo && c <= hi)) {
        start_job(&mut out);
        push_attr(&mut out, TAG_INTEGER, "copies", &(copies as i32).to_be_bytes());
    }
    if let Some(sides) = opts.sides.filter(|&s| caps.sides_supported.iter().any(|x| x == s)) {
        start_job(&mut out);
        push_attr(&mut out, TAG_KEYWORD, "sides", sides.as_bytes());
    }
    if let Some(media) = opts.media.filter(|&m| caps.supports_media(m)) {
        start_job(&mut out);
        push_attr(&mut out, TAG_KEYWORD, "media", media.as_bytes());
    }
    if let Some(mode) = opts.color_mode.filter(|&m| caps.supports_color_mode(m, kind)) {
        start_job(&mut out);
        push_attr(&mut out, TAG_KEYWORD, "print-color-mode", mode.as_bytes());
    }
    out.push(TAG_END);
    out
}

/// Encodes a full Print-Job request including the document bytes.
pub fn print_job(request_id: u32, printer_uri: &str, opts: &JobOptions<'_>, caps: &PrinterInfo, kind: RasterKind, document: &[u8]) -> Vec<u8> {
    let mut out = print_job_head(request_id, printer_uri, opts, caps, kind);
    out.extend_from_slice(document);
    out
}

/// Encodes a Get-Job-Attributes request for polling job state.
pub fn get_job_attributes(request_id: u32, printer_uri: &str, job_id: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(256);
    push_header(&mut out, OP_GET_JOB_ATTRIBUTES, request_id);
    push_common_op_attrs(&mut out, printer_uri);
    push_attr(&mut out, TAG_INTEGER, "job-id", &(job_id as i32).to_be_bytes());
    push_attr(&mut out, TAG_NAME_WITHOUT_LANG, "requesting-user-name", b"user");
    for (i, attr) in REQUESTED_JOB_ATTRS.iter().enumerate() {
        let name = if i == 0 { "requested-attributes" } else { "" };
        push_attr(&mut out, TAG_KEYWORD, name, attr.as_bytes());
    }
    out.push(TAG_END);
    out
}

/// Encodes a Cancel-Job request.
pub fn cancel_job(request_id: u32, printer_uri: &str, job_id: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(192);
    push_header(&mut out, OP_CANCEL_JOB, request_id);
    push_common_op_attrs(&mut out, printer_uri);
    push_attr(&mut out, TAG_INTEGER, "job-id", &(job_id as i32).to_be_bytes());
    push_attr(&mut out, TAG_NAME_WITHOUT_LANG, "requesting-user-name", b"user");
    out.push(TAG_END);
    out
}

fn clean_text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes)
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_TEXT_CHARS)
        .collect()
}

fn read_u16(data: &[u8], pos: &mut usize) -> Result<u16, IppError> {
    let end = pos.checked_add(2).ok_or(IppError::Truncated)?;
    let slice = data.get(*pos..end).ok_or(IppError::Truncated)?;
    *pos = end;
    Ok(u16::from_be_bytes([slice[0], slice[1]]))
}

fn read_i32(data: &[u8]) -> Result<i32, IppError> {
    if data.len() != 4 {
        return Err(IppError::Invalid);
    }
    Ok(i32::from_be_bytes([data[0], data[1], data[2], data[3]]))
}

fn extract_text(tag: u8, val: &[u8]) -> Result<String, IppError> {
    match tag {
        TAG_TEXT_WITH_LANG | TAG_NAME_WITH_LANG => {
            let mut p = 0;
            let lang_len = read_u16(val, &mut p)? as usize;
            p = p.checked_add(lang_len).ok_or(IppError::Invalid)?;
            if p > val.len() {
                return Err(IppError::Invalid);
            }
            let text_len = read_u16(val, &mut p)? as usize;
            let end = p.checked_add(text_len).ok_or(IppError::Invalid)?;
            if end != val.len() {
                return Err(IppError::Invalid);
            }
            Ok(clean_text(&val[p..end]))
        }
        TAG_TEXT_WITHOUT_LANG
        | TAG_NAME_WITHOUT_LANG
        | TAG_KEYWORD
        | TAG_URI
        | TAG_CHARSET
        | TAG_NATURAL_LANG
        | TAG_MIME_MEDIA_TYPE => Ok(clean_text(val)),
        _ => Err(IppError::Invalid),
    }
}

/// Decodes an IPP response with strict bounds on total length, attribute count, value count, and field sizes.
pub fn decode_response(data: &[u8]) -> Result<Response, IppError> {
    if data.len() > MAX_RESPONSE {
        return Err(IppError::TooLarge);
    }
    if data.len() < 8 {
        return Err(IppError::Truncated);
    }
    let version = (data[0], data[1]);
    if version.0 == 0 || version.0 > 9 {
        return Err(IppError::Invalid);
    }
    let status = u16::from_be_bytes([data[2], data[3]]);
    let request_id = u32::from_be_bytes([data[4], data[5], data[6], data[7]]);
    let mut pos = 8usize;
    let mut group: Option<u8> = None;
    let mut current_name = String::new();
    let mut attr_count = 0usize;
    let mut value_count = 0usize;
    let mut collection_depth = 0usize;
    let mut info = PrinterInfo::default();
    let mut saw_end = false;

    while pos < data.len() {
        let tag = data[pos];
        pos += 1;
        if tag == TAG_END {
            if group.is_none() || collection_depth != 0 {
                return Err(IppError::Invalid);
            }
            saw_end = true;
            break;
        }
        if tag == 0x00 || (0x06..=0x0F).contains(&tag) {
            return Err(IppError::Invalid);
        }
        if (0x01..=0x05).contains(&tag) {
            if collection_depth != 0 {
                return Err(IppError::Invalid);
            }
            group = Some(tag);
            current_name.clear();
            continue;
        }
        let Some(cur_group) = group else {
            return Err(IppError::Invalid);
        };
        if tag == 0x7F {
            return Err(IppError::Invalid);
        }
        let name_len = read_u16(data, &mut pos)? as usize;
        let name_end = pos.checked_add(name_len).ok_or(IppError::Truncated)?;
        let name_bytes = data.get(pos..name_end).ok_or(IppError::Truncated)?;
        pos = name_end;

        let val_len = read_u16(data, &mut pos)? as usize;
        let val_end = pos.checked_add(val_len).ok_or(IppError::Truncated)?;
        let val = data.get(pos..val_end).ok_or(IppError::Truncated)?;
        pos = val_end;

        if name_len > 0 {
            let name = core::str::from_utf8(name_bytes).map_err(|_| IppError::Invalid)?;
            attr_count += 1;
            if attr_count > MAX_ATTRIBUTES {
                return Err(IppError::TooLarge);
            }
            if collection_depth == 0 {
                current_name.clear();
                current_name.push_str(name);
            }
        } else if collection_depth == 0 && current_name.is_empty() {
            return Err(IppError::Invalid);
        }

        value_count += 1;
        if value_count > MAX_VALUES {
            return Err(IppError::TooLarge);
        }

        // Strict length checks by value tag.
        match tag {
            0x10..=0x1F => {
                if !val.is_empty() {
                    return Err(IppError::Invalid);
                }
                continue;
            }
            TAG_INTEGER | TAG_ENUM if val.len() != 4 => return Err(IppError::Invalid),
            TAG_BOOLEAN if val.len() != 1 || val[0] > 1 => return Err(IppError::Invalid),
            TAG_DATE_TIME if val.len() != 11 => return Err(IppError::Invalid),
            TAG_RESOLUTION if val.len() != 9 => return Err(IppError::Invalid),
            TAG_RANGE_OF_INTEGER if val.len() != 8 => return Err(IppError::Invalid),
            TAG_BEG_COLLECTION => {
                if !val.is_empty() || collection_depth >= MAX_COLLECTION_DEPTH {
                    return Err(IppError::Invalid);
                }
                collection_depth += 1;
                continue;
            }
            TAG_END_COLLECTION => {
                if !val.is_empty() || collection_depth == 0 {
                    return Err(IppError::Invalid);
                }
                collection_depth -= 1;
                continue;
            }
            TAG_TEXT_WITH_LANG | TAG_NAME_WITH_LANG => {
                let _ = extract_text(tag, val)?;
            }
            _ => {}
        }

        if collection_depth != 0 || cur_group == TAG_UNSUPPORTED {
            continue;
        }
        if cur_group != TAG_PRINTER && cur_group != TAG_JOB && cur_group != TAG_OPERATION {
            continue;
        }

        match current_name.as_str() {
            "printer-name" => {
                if let Ok(t) = extract_text(tag, val) {
                    info.printer_name = t;
                }
            }
            "printer-make-and-model" => {
                if let Ok(t) = extract_text(tag, val) {
                    info.make_and_model = t;
                }
            }
            "printer-state" if tag == TAG_ENUM => {
                info.printer_state = Some(read_i32(val)?);
            }
            "printer-state-reasons" => {
                if let Ok(t) = extract_text(tag, val) {
                    info.printer_state_reasons.push(t);
                }
            }
            "document-format-supported" => {
                if let Ok(t) = extract_text(tag, val) {
                    info.document_formats.push(t);
                }
            }
            "pwg-raster-document-resolution-supported" if tag == TAG_RESOLUTION => {
                let rx = i32::from_be_bytes([val[0], val[1], val[2], val[3]]);
                let ry = i32::from_be_bytes([val[4], val[5], val[6], val[7]]);
                let units = val[8];
                if rx > 0 && ry > 0 {
                    let pair = match units {
                        3 if rx <= MAX_DPI && ry <= MAX_DPI => Some((rx as u32, ry as u32)),
                        4 => {
                            let dx = (rx as u64).saturating_mul(254) / 100;
                            let dy = (ry as u64).saturating_mul(254) / 100;
                            (dx > 0 && dy > 0 && dx <= MAX_DPI as u64 && dy <= MAX_DPI as u64).then_some((dx as u32, dy as u32))
                        }
                        _ => None,
                    };
                    if let Some(p) = pair {
                        if !info.pwg_resolutions.contains(&p) {
                            info.pwg_resolutions.push(p);
                        }
                    }
                }
            }
            "pwg-raster-document-type-supported" => {
                if let Ok(t) = extract_text(tag, val) {
                    info.pwg_types.push(t);
                }
            }
            "pwg-raster-document-sheet-back" => {
                if let Ok(t) = extract_text(tag, val) {
                    info.sheet_back = Some(t);
                }
            }
            "urf-supported" => {
                if let Ok(t) = extract_text(tag, val) {
                    info.urf_supported.push(t);
                }
            }
            "media-default" => {
                if let Ok(t) = extract_text(tag, val) {
                    info.media_default = Some(t);
                }
            }
            "media-ready" => {
                if let Ok(t) = extract_text(tag, val) {
                    info.media_ready.push(t);
                }
            }
            "media-supported" => {
                if let Ok(t) = extract_text(tag, val) {
                    info.media_supported.push(t);
                }
            }
            "sides-supported" => {
                if let Ok(t) = extract_text(tag, val) {
                    info.sides_supported.push(t);
                }
            }
            "copies-supported" => {
                if tag == TAG_RANGE_OF_INTEGER {
                    let lo = i32::from_be_bytes([val[0], val[1], val[2], val[3]]);
                    let hi = i32::from_be_bytes([val[4], val[5], val[6], val[7]]);
                    if lo >= 1 && hi >= lo {
                        info.copies_range = Some((lo as u32, hi as u32));
                    }
                } else if tag == TAG_INTEGER {
                    let n = read_i32(val)?;
                    if n >= 1 {
                        info.copies_range = Some((n as u32, n as u32));
                    }
                }
            }
            "color-supported" if tag == TAG_BOOLEAN => {
                info.color_supported = val[0] != 0;
            }
            "job-id" if tag == TAG_INTEGER => {
                let n = read_i32(val)?;
                if n >= 1 {
                    info.job_id = Some(n as u32);
                }
            }
            "job-state" if tag == TAG_ENUM => {
                info.job_state = Some(read_i32(val)?);
            }
            "job-state-reasons" => {
                if let Ok(t) = extract_text(tag, val) {
                    info.job_state_reasons.push(t);
                }
            }
            _ => {}
        }
    }

    if !saw_end {
        return Err(IppError::Truncated);
    }
    Ok(Response { version, status, request_id, info })
}

fn parse_positive_decimal(s: &str) -> Option<f64> {
    if s.is_empty() || s.len() > 16 {
        return None;
    }
    let mut dot = false;
    let mut digits = 0usize;
    for b in s.bytes() {
        match b {
            b'0'..=b'9' => digits += 1,
            b'.' if !dot => dot = true,
            _ => return None,
        }
    }
    if digits == 0 {
        return None;
    }
    let v = s.parse::<f64>().ok()?;
    (v.is_finite() && v > 0.0).then_some(v)
}

/// Parses a PWG self-describing media name (such as `iso_a4_210x297mm` or `na_letter_8.5x11in`)
/// into `(width, height)` in PDF points (1/72 inch).
pub fn media_size_pt(name: &str) -> Option<(f32, f32)> {
    let dim = name.rsplit('_').next()?;
    let (nums, factor) = if let Some(s) = dim.strip_suffix("mm") {
        (s, 72.0 / 25.4)
    } else if let Some(s) = dim.strip_suffix("in") {
        (s, 72.0)
    } else {
        return None;
    };
    let (w_str, h_str) = nums.split_once('x')?;
    if h_str.contains('x') {
        return None;
    }
    let w = parse_positive_decimal(w_str)? * factor;
    let h = parse_positive_decimal(h_str)? * factor;
    if !w.is_finite() || !h.is_finite() || !(10.0..=20_000.0).contains(&w) || !(10.0..=20_000.0).contains(&h) {
        return None;
    }
    Some((w as f32, h as f32))
}

/// Short display label for common PWG media names.
pub fn media_label(name: &str) -> &str {
    match name {
        "iso_a4_210x297mm" => "A4",
        "na_letter_8.5x11in" => "Letter",
        "na_legal_8.5x14in" => "Legal",
        "iso_a3_297x420mm" => "A3",
        "iso_a5_148x210mm" => "A5",
        other => other,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RasterKind {
    Pwg,
    Apple,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorMode {
    Srgb,
    Sgray,
}

impl ColorMode {
    pub const fn bytes_per_pixel(self) -> usize {
        match self {
            Self::Srgb => 3,
            Self::Sgray => 1,
        }
    }

    pub const fn bits_per_pixel(self) -> u32 {
        match self {
            Self::Srgb => 24,
            Self::Sgray => 8,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SheetBack {
    #[default]
    Normal,
    Flipped,
    Rotated,
    ManualTumble,
}

/// Returns `((cross_feed_transform, feed_transform), (flip_x, flip_y))` for a page
/// in a `two-sided-long-edge` job.
pub fn back_transform(duplex: bool, is_back: bool, mode: SheetBack) -> ((i32, i32), (bool, bool)) {
    if !duplex || !is_back {
        return ((1, 1), (false, false));
    }
    match mode {
        SheetBack::Rotated => ((-1, -1), (true, true)),
        SheetBack::Flipped => ((1, -1), (false, true)),
        SheetBack::Normal | SheetBack::ManualTumble => ((1, 1), (false, false)),
    }
}

#[derive(Debug, Clone)]
pub struct PageHead {
    pub width: u32,
    pub height: u32,
    pub x_dpi: u32,
    pub y_dpi: u32,
    /// Paper size in points (1/72 inch).
    pub page_size_pt: (u32, u32),
    pub color: ColorMode,
    /// `0` means unknown (used when jobs may be split).
    pub total_pages: u32,
    pub duplex: bool,
    pub tumble: bool,
    /// `0` lets the IPP `copies` attribute control the count without double-multiplying.
    pub copies: u32,
    pub cross_feed_transform: i32,
    pub feed_transform: i32,
    pub media_name: String,
}

/// Line-by-line encoder for PWG Raster (`RaS2`) and Apple Raster (`UNIRAST\0`).
pub struct Raster {
    kind: RasterKind,
    data: Vec<u8>,
    pages: u32,
    cur_bpp: usize,
    cur_width: usize,
    cur_height: u32,
    cur_lines: u32,
    prev_line: Vec<u8>,
    repeat: u16,
}

impl Raster {
    pub fn new(kind: RasterKind) -> Self {
        let mut data = Vec::new();
        match kind {
            RasterKind::Pwg => data.extend_from_slice(b"RaS2"),
            RasterKind::Apple => {
                data.extend_from_slice(b"UNIRAST\0");
                data.extend_from_slice(&0u32.to_be_bytes());
            }
        }
        Self {
            kind,
            data,
            pages: 0,
            cur_bpp: 0,
            cur_width: 0,
            cur_height: 0,
            cur_lines: 0,
            prev_line: Vec::new(),
            repeat: 0,
        }
    }

    pub fn len(&self) -> usize {
        self.data.len()
    }

    pub fn is_empty(&self) -> bool {
        self.pages == 0
    }

    pub fn page(&mut self, head: &PageHead) {
        self.finish_page();
        self.pages = self.pages.saturating_add(1);
        self.cur_bpp = head.color.bytes_per_pixel();
        self.cur_width = head.width as usize;
        self.cur_height = head.height;
        self.cur_lines = 0;
        self.prev_line.clear();
        self.repeat = 0;

        match self.kind {
            RasterKind::Pwg => write_pwg_header(&mut self.data, head),
            RasterKind::Apple => write_apple_header(&mut self.data, head),
        }
    }

    pub fn line(&mut self, row: &[u8]) {
        let expected = match self.cur_width.checked_mul(self.cur_bpp) {
            Some(n) if n > 0 => n,
            _ => return,
        };
        if self.cur_lines >= self.cur_height || row.len() != expected {
            return;
        }
        self.cur_lines += 1;
        if self.repeat > 0 && self.prev_line.as_slice() == row {
            self.repeat += 1;
            if self.repeat == 256 {
                self.flush_line();
            }
            return;
        }
        self.flush_line();
        self.prev_line.clear();
        self.prev_line.extend_from_slice(row);
        self.repeat = 1;
    }

    pub fn finish(mut self) -> Vec<u8> {
        self.finish_page();
        if self.kind == RasterKind::Apple && self.data.len() >= 12 {
            self.data[8..12].copy_from_slice(&self.pages.to_be_bytes());
        }
        self.data
    }

    fn finish_page(&mut self) {
        if self.cur_height > 0 && self.cur_lines < self.cur_height {
            if let Some(line_bytes) = self.cur_width.checked_mul(self.cur_bpp) {
                if line_bytes > 0 {
                    let white = vec![0xFFu8; line_bytes];
                    while self.cur_lines < self.cur_height {
                        self.line(&white);
                    }
                }
            }
        }
        self.flush_line();
        self.cur_height = 0;
        self.cur_lines = 0;
    }

    fn flush_line(&mut self) {
        if self.repeat == 0 {
            return;
        }
        self.data.push((self.repeat - 1) as u8);
        encode_packbits_pixels(&self.prev_line, self.cur_bpp, &mut self.data);
        self.repeat = 0;
    }
}

fn write_cstring(buf: &mut [u8], s: &str) {
    let bytes = s.as_bytes();
    let n = bytes.len().min(buf.len().saturating_sub(1));
    buf[..n].copy_from_slice(&bytes[..n]);
}

fn put_u32(hdr: &mut [u8], off: usize, val: u32) {
    hdr[off..off + 4].copy_from_slice(&val.to_be_bytes());
}

fn put_i32(hdr: &mut [u8], off: usize, val: i32) {
    hdr[off..off + 4].copy_from_slice(&val.to_be_bytes());
}

fn write_pwg_header(out: &mut Vec<u8>, head: &PageHead) {
    let mut hdr = [0u8; PWG_HEADER_LEN];
    write_cstring(&mut hdr[0..64], "PwgRaster");
    put_u32(&mut hdr, 272, u32::from(head.duplex));
    put_u32(&mut hdr, 276, head.x_dpi);
    put_u32(&mut hdr, 280, head.y_dpi);
    put_u32(&mut hdr, 340, head.copies);
    put_u32(&mut hdr, 352, head.page_size_pt.0);
    put_u32(&mut hdr, 356, head.page_size_pt.1);
    put_u32(&mut hdr, 368, u32::from(head.tumble));
    put_u32(&mut hdr, 372, head.width);
    put_u32(&mut hdr, 376, head.height);
    put_u32(&mut hdr, 384, 8); // BitsPerColor
    let bpp = head.color.bits_per_pixel();
    let bytes_per_line = head.width.saturating_mul(head.color.bytes_per_pixel() as u32);
    let (color_space, num_colors) = match head.color {
        ColorMode::Srgb => (19u32, 3u32),
        ColorMode::Sgray => (18u32, 1u32),
    };
    put_u32(&mut hdr, 388, bpp);
    put_u32(&mut hdr, 392, bytes_per_line);
    put_u32(&mut hdr, 396, 0); // ColorOrder: chunky
    put_u32(&mut hdr, 400, color_space);
    put_u32(&mut hdr, 420, num_colors);
    put_u32(&mut hdr, 452, head.total_pages); // cupsInteger[0]: TotalPageCount
    put_i32(&mut hdr, 456, if head.cross_feed_transform == -1 { -1 } else { 1 }); // cupsInteger[1]: CrossFeedTransform
    put_i32(&mut hdr, 460, if head.feed_transform == -1 { -1 } else { 1 }); // cupsInteger[2]: FeedTransform
    put_u32(&mut hdr, 464, 0); // cupsInteger[3]: ImageBoxLeft
    put_u32(&mut hdr, 468, 0); // cupsInteger[4]: ImageBoxTop
    put_u32(&mut hdr, 472, head.width); // cupsInteger[5]: ImageBoxRight
    put_u32(&mut hdr, 476, head.height); // cupsInteger[6]: ImageBoxBottom
    write_cstring(&mut hdr[1732..1796], &head.media_name);
    out.extend_from_slice(&hdr);
}

fn write_apple_header(out: &mut Vec<u8>, head: &PageHead) {
    let mut hdr = [0u8; APPLE_HEADER_LEN];
    hdr[0] = head.color.bits_per_pixel() as u8;
    hdr[1] = match head.color {
        ColorMode::Srgb => 1,
        ColorMode::Sgray => 0,
    };
    hdr[2] = if !head.duplex { 1 } else if head.tumble { 2 } else { 3 };
    hdr[3] = 4; // normal quality
    put_u32(&mut hdr, 12, head.width);
    put_u32(&mut hdr, 16, head.height);
    put_u32(&mut hdr, 20, head.x_dpi);
    out.extend_from_slice(&hdr);
}

/// PWG 5102.4 PackBits encoding by whole pixels.
fn encode_packbits_pixels(row: &[u8], bpp: usize, out: &mut Vec<u8>) {
    if bpp == 0 {
        return;
    }
    let width = row.len() / bpp;
    let px = |i: usize| &row[i * bpp..(i + 1) * bpp];
    let mut i = 0usize;
    while i < width {
        if i + 1 < width && px(i) == px(i + 1) {
            let mut run = 2usize;
            while run < 128 && i + run < width && px(i + run) == px(i) {
                run += 1;
            }
            out.push((run - 1) as u8);
            out.extend_from_slice(px(i));
            i += run;
        } else {
            let mut run = 1usize;
            while run < 128 && i + run < width {
                if i + run + 1 < width && px(i + run) == px(i + run + 1) {
                    break;
                }
                run += 1;
            }
            if run == 1 {
                out.push(0);
                out.extend_from_slice(px(i));
            } else {
                out.push((257 - run) as u8);
                out.extend_from_slice(&row[i * bpp..(i + run) * bpp]);
            }
            i += run;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::ToString;

    fn decode_packbits_raster(data: &[u8], kind: RasterKind) -> Vec<(PageHead, Vec<u8>)> {
        let mut pos = match kind {
            RasterKind::Pwg => {
                assert_eq!(&data[0..4], b"RaS2");
                4
            }
            RasterKind::Apple => {
                assert_eq!(&data[0..8], b"UNIRAST\0");
                let count = u32::from_be_bytes(data[8..12].try_into().unwrap());
                assert!(count >= 1);
                12
            }
        };
        let mut pages = Vec::new();
        while pos < data.len() {
            let head = match kind {
                RasterKind::Pwg => {
                    let h = &data[pos..pos + PWG_HEADER_LEN];
                    pos += PWG_HEADER_LEN;
                    let r = |o: usize| u32::from_be_bytes(h[o..o + 4].try_into().unwrap());
                    let ri = |o: usize| i32::from_be_bytes(h[o..o + 4].try_into().unwrap());
                    let color = match r(400) {
                        19 => ColorMode::Srgb,
                        18 => ColorMode::Sgray,
                        other => panic!("unexpected color space {other}"),
                    };
                    let name_bytes = &h[1732..1796];
                    let end = name_bytes.iter().position(|&b| b == 0).unwrap_or(name_bytes.len());
                    PageHead {
                        width: r(372),
                        height: r(376),
                        x_dpi: r(276),
                        y_dpi: r(280),
                        page_size_pt: (r(352), r(356)),
                        color,
                        total_pages: r(452),
                        duplex: r(272) != 0,
                        tumble: r(368) != 0,
                        copies: r(340),
                        cross_feed_transform: ri(456),
                        feed_transform: ri(460),
                        media_name: core::str::from_utf8(&name_bytes[..end]).unwrap().to_string(),
                    }
                }
                RasterKind::Apple => {
                    let h = &data[pos..pos + APPLE_HEADER_LEN];
                    pos += APPLE_HEADER_LEN;
                    let r = |o: usize| u32::from_be_bytes(h[o..o + 4].try_into().unwrap());
                    let color = match h[1] {
                        1 => ColorMode::Srgb,
                        0 => ColorMode::Sgray,
                        other => panic!("unexpected apple color space {other}"),
                    };
                    PageHead {
                        width: r(12),
                        height: r(16),
                        x_dpi: r(20),
                        y_dpi: r(20),
                        page_size_pt: (0, 0),
                        color,
                        total_pages: 0,
                        duplex: h[2] >= 2,
                        tumble: h[2] == 2,
                        copies: 0,
                        cross_feed_transform: 1,
                        feed_transform: 1,
                        media_name: String::new(),
                    }
                }
            };
            let bpp = head.color.bytes_per_pixel();
            let line_bytes = head.width as usize * bpp;
            let mut pixels = Vec::with_capacity(head.height as usize * line_bytes);
            let mut rows_done = 0u32;
            while rows_done < head.height {
                let repeat = data[pos] as u32 + 1;
                pos += 1;
                let mut row = Vec::with_capacity(line_bytes);
                while row.len() < line_bytes {
                    let c = data[pos];
                    pos += 1;
                    if c <= 127 {
                        let px = &data[pos..pos + bpp];
                        pos += bpp;
                        for _ in 0..(c as usize + 1) {
                            row.extend_from_slice(px);
                        }
                    } else if c >= 129 {
                        let count = 257 - c as usize;
                        row.extend_from_slice(&data[pos..pos + count * bpp]);
                        pos += count * bpp;
                    } else {
                        panic!("invalid PackBits control byte 128");
                    }
                }
                assert_eq!(row.len(), line_bytes);
                for _ in 0..repeat {
                    pixels.extend_from_slice(&row);
                }
                rows_done += repeat;
            }
            assert_eq!(rows_done, head.height);
            pages.push((head, pixels));
        }
        pages
    }

    #[test]
    fn parses_all_printer_address_forms_and_refuses_bad_ones() {
        let bare = parse_address("192.168.1.20").unwrap();
        assert_eq!(bare.url.to_string(), "http://192.168.1.20:631/ipp/print");
        assert_eq!(bare.uri, "ipp://192.168.1.20:631/ipp/print");
        assert!(!bare.url.secure);

        let local = parse_address("printer.local").unwrap();
        assert_eq!(local.url.to_string(), "http://printer.local:631/ipp/print");
        assert_eq!(local.uri, "ipp://printer.local:631/ipp/print");

        let explicit = parse_address("ipp://host:631/ipp/print").unwrap();
        assert_eq!(explicit.url.to_string(), "http://host:631/ipp/print");
        assert_eq!(explicit.uri, "ipp://host:631/ipp/print");

        let secure = parse_address("ipps://my-printer.local/printers/office").unwrap();
        assert!(secure.url.secure);
        assert_eq!(secure.url.to_string(), "https://my-printer.local:631/printers/office");
        assert_eq!(secure.uri, "ipps://my-printer.local:631/printers/office");

        let http = parse_address("http://10.0.2.2:8631/custom").unwrap();
        assert!(!http.url.secure);
        assert_eq!(http.url.to_string(), "http://10.0.2.2:8631/custom");
        assert_eq!(http.uri, "ipp://10.0.2.2:8631/custom");

        let v6 = parse_address("[::1]:631").unwrap();
        assert_eq!(v6.url.to_string(), "http://[::1]:631/ipp/print");
        assert_eq!(v6.uri, "ipp://[::1]:631/ipp/print");

        let v6s = parse_address("ipps://[FEC0::2]/p").unwrap();
        assert!(v6s.url.secure);
        assert_eq!(v6s.uri, "ipps://[fec0::2]:631/p");

        for bad in [
            "",
            "   ",
            "ftp://printer/ipp/print",
            "ipp://",
            "ipp://user@host/ipp/print",
            "ipp://host:0/ipp/print",
            "ipp://host:99999/ipp/print",
            "ipp://host:/ipp/print",
            "ipp://host:abc/ipp/print",
            "::1",
            "[::1",
            "[::g]:631",
            "ipp://host/a b",
            "ipp://host/p#frag",
            "ipp://host/p?q=1",
            "ipp://.leading/ipp/print",
            "ipp://a..b/ipp/print",
            "ipp://host\r\nX: 1",
        ] {
            assert_eq!(parse_address(bad), None, "{bad}");
        }
    }

    #[test]
    fn encodes_exact_bytes_of_cancel_job_request() {
        let req = cancel_job(7, "ipp://p:631/ipp/print", 42);
        let mut expected = Vec::new();
        expected.extend_from_slice(&[2, 0, 0x00, 0x08, 0, 0, 0, 7]);
        expected.push(0x01); // operation-attributes-tag
        expected.extend_from_slice(&[0x47, 0, 18]);
        expected.extend_from_slice(b"attributes-charset");
        expected.extend_from_slice(&[0, 5]);
        expected.extend_from_slice(b"utf-8");
        expected.extend_from_slice(&[0x48, 0, 27]);
        expected.extend_from_slice(b"attributes-natural-language");
        expected.extend_from_slice(&[0, 2]);
        expected.extend_from_slice(b"en");
        expected.extend_from_slice(&[0x45, 0, 11]);
        expected.extend_from_slice(b"printer-uri");
        expected.extend_from_slice(&[0, 21]);
        expected.extend_from_slice(b"ipp://p:631/ipp/print");
        expected.extend_from_slice(&[0x21, 0, 6]);
        expected.extend_from_slice(b"job-id");
        expected.extend_from_slice(&[0, 4, 0, 0, 0, 42]);
        expected.extend_from_slice(&[0x42, 0, 20]);
        expected.extend_from_slice(b"requesting-user-name");
        expected.extend_from_slice(&[0, 4]);
        expected.extend_from_slice(b"user");
        expected.push(0x03); // end-of-attributes-tag
        assert_eq!(req, expected);
    }

    #[test]
    fn encodes_print_job_with_only_supported_template_attributes() {
        let caps = PrinterInfo {
            copies_range: Some((1, 10)),
            sides_supported: vec!["one-sided".into()],
            media_ready: vec!["iso_a4_210x297mm".into()],
            color_supported: false,
            pwg_resolutions: vec![(300, 300)],
            pwg_types: vec!["sgray_8".into()],
            ..PrinterInfo::default()
        };
        let opts = JobOptions {
            job_name: "doc.pdf",
            document_format: "image/pwg-raster",
            copies: Some(3),
            sides: Some("two-sided-long-edge"), // unsupported
            media: Some("iso_a4_210x297mm"),
            color_mode: Some("color"), // unsupported
        };
        let req = print_job(1, "ipp://p:631/ipp/print", &opts, &caps, RasterKind::Pwg, b"RaS2");
        assert!(req.windows(6).any(|w| w == b"copies"));
        assert!(req.windows(5).any(|w| w == b"media"));
        assert!(!req.windows(5).any(|w| w == b"sides"));
        assert!(!req.windows(16).any(|w| w == b"print-color-mode"));
        assert!(!req.windows(18).any(|w| w == b"printer-resolution"));
        assert!(req.ends_with(b"\x03RaS2"));
    }

    #[test]
    fn decodes_printer_and_job_responses_and_sanitizes_texts() {
        let mut resp = Vec::new();
        push_header(&mut resp, 0x0000, 12);
        push_common_op_attrs(&mut resp, "ipp://p:631/ipp/print");
        resp.push(TAG_PRINTER);
        let evil_name = format!("Bad\x00\x07Name{}", "A".repeat(250));
        push_attr(&mut resp, TAG_TEXT_WITHOUT_LANG, "printer-name", evil_name.as_bytes());
        push_attr(&mut resp, TAG_TEXT_WITHOUT_LANG, "printer-make-and-model", b"Model X");
        push_attr(&mut resp, TAG_ENUM, "printer-state", &3i32.to_be_bytes());
        push_attr(&mut resp, TAG_KEYWORD, "printer-state-reasons", b"media-empty");
        push_attr(&mut resp, TAG_KEYWORD, "", b"toner-low");
        push_attr(&mut resp, TAG_MIME_MEDIA_TYPE, "document-format-supported", b"image/pwg-raster");
        push_attr(&mut resp, TAG_MIME_MEDIA_TYPE, "", b"image/urf");
        let mut res = [0u8; 9];
        res[0..4].copy_from_slice(&300i32.to_be_bytes());
        res[4..8].copy_from_slice(&300i32.to_be_bytes());
        res[8] = 3;
        push_attr(&mut resp, TAG_RESOLUTION, "pwg-raster-document-resolution-supported", &res);
        push_attr(&mut resp, TAG_KEYWORD, "pwg-raster-document-type-supported", b"srgb_8");
        push_attr(&mut resp, TAG_KEYWORD, "pwg-raster-document-sheet-back", b"rotated");
        push_attr(&mut resp, TAG_KEYWORD, "urf-supported", b"RS150-300");
        push_attr(&mut resp, TAG_KEYWORD, "", b"SRGB24");
        push_attr(&mut resp, TAG_KEYWORD, "", b"DM3");
        push_attr(&mut resp, TAG_KEYWORD, "media-default", b"iso_a4_210x297mm");
        push_attr(&mut resp, TAG_KEYWORD, "media-ready", b"na_letter_8.5x11in");
        push_attr(&mut resp, TAG_KEYWORD, "sides-supported", b"two-sided-long-edge");
        let mut range = [0u8; 8];
        range[0..4].copy_from_slice(&1i32.to_be_bytes());
        range[4..8].copy_from_slice(&99i32.to_be_bytes());
        push_attr(&mut resp, TAG_RANGE_OF_INTEGER, "copies-supported", &range);
        push_attr(&mut resp, TAG_BOOLEAN, "color-supported", &[1]);
        resp.push(TAG_JOB);
        push_attr(&mut resp, TAG_INTEGER, "job-id", &5i32.to_be_bytes());
        push_attr(&mut resp, TAG_ENUM, "job-state", &9i32.to_be_bytes());
        push_attr(&mut resp, TAG_KEYWORD, "job-state-reasons", b"job-completed-successfully");
        resp.push(TAG_END);

        let decoded = decode_response(&resp).unwrap();
        assert_eq!((decoded.version, decoded.status, decoded.request_id), ((2, 0), 0, 12));
        let info = &decoded.info;
        assert_eq!(info.printer_name.chars().count(), MAX_TEXT_CHARS);
        assert!(!info.printer_name.chars().any(char::is_control));
        assert!(info.printer_name.starts_with("BadName"));
        assert_eq!(info.make_and_model, "Model X");
        assert_eq!(info.printer_state, Some(3));
        assert_eq!(info.printer_state_reasons, vec!["media-empty", "toner-low"]);
        assert!(info.supports_pwg() && info.supports_urf() && info.supports_duplex());
        assert_eq!(info.sheet_back_mode(RasterKind::Pwg), SheetBack::Rotated);
        assert_eq!(info.sheet_back_mode(RasterKind::Apple), SheetBack::Rotated);
        assert!(info.supports_color_raster(RasterKind::Pwg));
        assert!(info.supports_color_raster(RasterKind::Apple));
        assert_eq!(back_transform(true, false, SheetBack::Rotated), ((1, 1), (false, false)));
        assert_eq!(back_transform(true, true, SheetBack::Rotated), ((-1, -1), (true, true)));
        assert_eq!(back_transform(true, true, SheetBack::Flipped), ((1, -1), (false, true)));
        assert_eq!(back_transform(true, true, SheetBack::Normal), ((1, 1), (false, false)));
        assert_eq!(back_transform(true, true, SheetBack::ManualTumble), ((1, 1), (false, false)));
        assert_eq!(back_transform(false, true, SheetBack::Rotated), ((1, 1), (false, false)));

        let gray_only_pwg = PrinterInfo { color_supported: true, pwg_types: vec!["sgray_8".into()], ..PrinterInfo::default() };
        assert!(!gray_only_pwg.supports_color_raster(RasterKind::Pwg));
        let no_srgb_urf = PrinterInfo { color_supported: true, urf_supported: vec!["W8".into()], ..PrinterInfo::default() };
        assert!(!no_srgb_urf.supports_color_raster(RasterKind::Apple));
        let open_pwg = PrinterInfo { color_supported: true, ..PrinterInfo::default() };
        assert!(open_pwg.supports_color_raster(RasterKind::Pwg));
        assert!(!open_pwg.supports_color_raster(RasterKind::Apple));

        assert_eq!(info.pwg_resolutions, vec![(300, 300)]);
        assert_eq!(info.urf_resolutions(), vec![(150, 150), (300, 300)]);
        assert_eq!(info.media_default.as_deref(), Some("iso_a4_210x297mm"));
        assert_eq!(info.media_ready, vec!["na_letter_8.5x11in"]);
        assert_eq!(info.copies_range, Some((1, 99)));
        assert!(info.color_supported);
        assert_eq!((info.job_id, info.job_state), (Some(5), Some(9)));
        assert_eq!(info.job_state_reasons, vec!["job-completed-successfully"]);
    }

    #[test]
    fn parses_pwg_media_size_names_into_points() {
        let (w, h) = media_size_pt("iso_a4_210x297mm").unwrap();
        assert!((w - 595.28).abs() < 0.2 && (h - 841.89).abs() < 0.2);
        let (w, h) = media_size_pt("na_letter_8.5x11in").unwrap();
        assert!((w - 612.0).abs() < 0.01 && (h - 792.0).abs() < 0.01);
        for bad in ["", "iso_a4", "a_0x10mm", "a_10x-5mm", "a_10x20cm", "a_1x2x3mm", "a_1e9x10mm"] {
            assert_eq!(media_size_pt(bad), None, "{bad}");
        }
    }

    #[test]
    fn never_panics_on_truncated_or_corrupted_responses() {
        let sample = get_printer_attributes(1, "ipp://p:631/ipp/print");
        for cut in 0..sample.len() {
            let _ = decode_response(&sample[..cut]);
        }
        assert_eq!(decode_response(&vec![0u8; MAX_RESPONSE + 1]), Err(IppError::TooLarge));
        let mut seed = 0x9E37_79B9_7F4A_7C15u64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for _ in 0..500 {
            let mut copy = sample.clone();
            let flips = (next() % 6) as usize + 1;
            for _ in 0..flips {
                let idx = (next() as usize) % copy.len();
                copy[idx] = (next() & 0xFF) as u8;
            }
            let _ = decode_response(&copy);
        }
    }

    #[test]
    fn pwg_page_header_has_exact_size_and_big_endian_offsets() {
        let head = PageHead {
            width: 1240,
            height: 1754,
            x_dpi: 150,
            y_dpi: 150,
            page_size_pt: (595, 842),
            color: ColorMode::Srgb,
            total_pages: 0,
            duplex: true,
            tumble: true,
            copies: 0,
            cross_feed_transform: -1,
            feed_transform: -1,
            media_name: "iso_a4_210x297mm".into(),
        };
        let mut r = Raster::new(RasterKind::Pwg);
        r.page(&head);
        let bytes = r.finish();
        assert_eq!(&bytes[0..4], b"RaS2");
        let h = &bytes[4..4 + PWG_HEADER_LEN];
        assert_eq!(h.len(), 1796);
        assert_eq!(&h[0..10], b"PwgRaster\0");
        let u = |o: usize| u32::from_be_bytes(h[o..o + 4].try_into().unwrap());
        let i = |o: usize| i32::from_be_bytes(h[o..o + 4].try_into().unwrap());
        assert_eq!(u(272), 1); // Duplex
        assert_eq!((u(276), u(280)), (150, 150)); // HWResolution
        assert_eq!(u(340), 0); // NumCopies
        assert_eq!((u(352), u(356)), (595, 842)); // PageSize
        assert_eq!(u(368), 1); // Tumble
        assert_eq!((u(372), u(376)), (1240, 1754)); // cupsWidth/Height
        assert_eq!((u(384), u(388), u(392)), (8, 24, 1240 * 3));
        assert_eq!((u(396), u(400), u(420)), (0, 19, 3));
        assert_eq!((u(452), i(456), i(460)), (0, -1, -1));
        assert_eq!((u(464), u(468), u(472), u(476)), (0, 0, 1240, 1754));
        assert_eq!(&h[1732..1732 + 16], b"iso_a4_210x297mm");
        // Fields that PWG 5102.4 requires to be zero.
        for range in [256..268, 284..304, 312..324, 332..340, 348..352, 360..368, 380..384, 404..420, 424..452, 1604..1668] {
            assert!(h[range.clone()].iter().all(|&b| b == 0), "non-zero in {range:?}");
        }
    }

    #[test]
    fn apple_raster_header_has_exact_size_and_patches_page_count() {
        let mut r = Raster::new(RasterKind::Apple);
        for _ in 0..2 {
            let head = PageHead {
                width: 4,
                height: 2,
                x_dpi: 300,
                y_dpi: 300,
                page_size_pt: (595, 842),
                color: ColorMode::Sgray,
                total_pages: 0,
                duplex: true,
                tumble: false,
                copies: 0,
                cross_feed_transform: 1,
                feed_transform: 1,
                media_name: "iso_a4_210x297mm".into(),
            };
            r.page(&head);
            r.line(&[10, 20, 30, 40]);
            r.line(&[50, 50, 50, 50]);
        }
        let bytes = r.finish();
        assert_eq!(&bytes[0..8], b"UNIRAST\0");
        assert_eq!(u32::from_be_bytes(bytes[8..12].try_into().unwrap()), 2);
        let h = &bytes[12..12 + APPLE_HEADER_LEN];
        assert_eq!((h[0], h[1], h[2]), (8, 0, 3)); // 3 = two-sided long edge
        assert_eq!(u32::from_be_bytes(h[12..16].try_into().unwrap()), 4);
        assert_eq!(u32::from_be_bytes(h[16..20].try_into().unwrap()), 2);
        assert_eq!(u32::from_be_bytes(h[20..24].try_into().unwrap()), 300);
        let decoded = decode_packbits_raster(&bytes, RasterKind::Apple);
        assert_eq!(decoded.len(), 2);
        assert!(decoded[0].0.duplex && !decoded[0].0.tumble);
        assert_eq!(decoded[0].1, vec![10, 20, 30, 40, 50, 50, 50, 50]);

        for (duplex, tumble, want_byte) in [(false, false, 1u8), (true, true, 2u8), (true, false, 3u8)] {
            let mut one = Raster::new(RasterKind::Apple);
            one.page(&PageHead {
                width: 1,
                height: 1,
                x_dpi: 150,
                y_dpi: 150,
                page_size_pt: (595, 842),
                color: ColorMode::Sgray,
                total_pages: 0,
                duplex,
                tumble,
                copies: 0,
                cross_feed_transform: 1,
                feed_transform: 1,
                media_name: "iso_a4_210x297mm".into(),
            });
            one.line(&[255]);
            let out = one.finish();
            assert_eq!(out[12 + 2], want_byte);
            let dec = decode_packbits_raster(&out, RasterKind::Apple);
            assert_eq!((dec[0].0.duplex, dec[0].0.tumble), (duplex, tumble));
        }
    }

    #[test]
    fn raster_compression_round_trips_random_repeated_and_long_runs() {
        let mut seed = 0x1234_5678_9ABC_DEF0u64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed & 0xFF) as u8
        };
        for (kind, color) in [
            (RasterKind::Pwg, ColorMode::Srgb),
            (RasterKind::Pwg, ColorMode::Sgray),
            (RasterKind::Apple, ColorMode::Srgb),
            (RasterKind::Apple, ColorMode::Sgray),
        ] {
            let bpp = color.bytes_per_pixel();
            let width = 300usize;
            let mut rows = Vec::new();
            // 270 identical rows (> 256 limit).
            let same = vec![0x42u8; width * bpp];
            for _ in 0..270 {
                rows.push(same.clone());
            }
            // All-different pixels (> 128 literal run).
            let mut diff = Vec::with_capacity(width * bpp);
            for i in 0..width {
                for c in 0..bpp {
                    diff.push(((i * 7 + c * 31) & 0xFF) as u8);
                }
            }
            rows.push(diff);
            // Random lines mixing runs and isolated trailing pixels.
            for _ in 0..8 {
                let mut row = Vec::with_capacity(width * bpp);
                while row.len() < width * bpp {
                    let run = ((next() as usize) % 5) + 1;
                    let px: Vec<u8> = (0..bpp).map(|_| next()).collect();
                    for _ in 0..run {
                        if row.len() < width * bpp {
                            row.extend_from_slice(&px);
                        }
                    }
                }
                rows.push(row);
            }
            let head = PageHead {
                width: width as u32,
                height: rows.len() as u32,
                x_dpi: 150,
                y_dpi: 150,
                page_size_pt: (595, 842),
                color,
                total_pages: 0,
                duplex: false,
                tumble: false,
                copies: 0,
                cross_feed_transform: 1,
                feed_transform: 1,
                media_name: "iso_a4_210x297mm".into(),
            };
            let mut enc = Raster::new(kind);
            enc.page(&head);
            for row in &rows {
                enc.line(row);
            }
            let encoded = enc.finish();
            let decoded = decode_packbits_raster(&encoded, kind);
            assert_eq!(decoded.len(), 1);
            let expected: Vec<u8> = rows.into_iter().flatten().collect();
            assert_eq!(decoded[0].1, expected);
        }
    }
}
