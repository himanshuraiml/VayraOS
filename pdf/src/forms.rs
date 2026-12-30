//! Reads AcroForm fields per page and writes incremental PDF updates for filled values.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write as _;
use hayro::hayro_interpret::TransformExt;
use hayro::hayro_interpret::hayro_syntax::Pdf;
use hayro::hayro_interpret::hayro_syntax::object::{
    Array, Dict, MaybeRef, Name, Object, ObjectIdentifier, Rect as PdfRect, String as PdfString,
};
use hayro::hayro_interpret::hayro_syntax::page::Page;

use crate::text::transform_rect;
use crate::{Entry, Field, Kind, NoFill};

const MAX_FIELDS: usize = 5_000;
const MAX_OPTIONS_PER_PAGE: usize = 20_000;
const MAX_ANNOTS_SCAN: usize = 50_000;
const MAX_TREE_DEPTH: usize = 32;
const MAX_FIELD_NODES: usize = 10_000;
const MAX_SER_DEPTH: usize = 64;
const MAX_XREF_CHAIN: usize = 256;
const MAX_WRAP_LINES: usize = 1_000;
const MAX_COMB_CELLS: usize = 512;

const ANNOTATION_HIDDEN: u32 = 1 << 1;
const ANNOTATION_NO_VIEW: u32 = 1 << 5;

const FF_READ_ONLY: u32 = 1 << 0;
const FF_MULTILINE: u32 = 1 << 12;
const FF_PASSWORD: u32 = 1 << 13;
const FF_RADIO: u32 = 1 << 15;
const FF_PUSHBUTTON: u32 = 1 << 16;
const FF_EDIT: u32 = 1 << 18;
const FF_COMB: u32 = 1 << 24;
const FF_RADIOS_IN_UNISON: u32 = 1 << 25;

const SIG_FLAG_APPEND_ONLY: u32 = 1 << 1;

// PDFDocEncoding for bytes 0x80..=0xA0 (ISO 32000-1 Annex D, Table D.2).
const PDFDOC_80_A0: [char; 33] = [
    '\u{2022}', '\u{2020}', '\u{2021}', '\u{2026}', '\u{2014}', '\u{2013}', '\u{0192}', '\u{2044}',
    '\u{2039}', '\u{203A}', '\u{2212}', '\u{2030}', '\u{201E}', '\u{201C}', '\u{201D}', '\u{2018}',
    '\u{2019}', '\u{201A}', '\u{2122}', '\u{FB01}', '\u{FB02}', '\u{0141}', '\u{0152}', '\u{0160}',
    '\u{0178}', '\u{017D}', '\u{0131}', '\u{0142}', '\u{0153}', '\u{0161}', '\u{017E}', '\u{FFFD}',
    '\u{20AC}',
];

// WinAnsiEncoding for bytes 0x80..=0x9F.
const WINANSI_80_9F: [char; 32] = [
    '\u{20AC}', '\u{FFFD}', '\u{201A}', '\u{0192}', '\u{201E}', '\u{2026}', '\u{2020}', '\u{2021}',
    '\u{02C6}', '\u{2030}', '\u{0160}', '\u{2039}', '\u{0152}', '\u{FFFD}', '\u{017D}', '\u{FFFD}',
    '\u{FFFD}', '\u{2018}', '\u{2019}', '\u{201C}', '\u{201D}', '\u{2022}', '\u{2013}', '\u{2014}',
    '\u{02DC}', '\u{2122}', '\u{0161}', '\u{203A}', '\u{0153}', '\u{FFFD}', '\u{017E}', '\u{0178}',
];

// Standard Helvetica glyph widths (1000 units per em) for ASCII 0x20..=0x7E.
#[rustfmt::skip]
const HELVETICA_ASCII: [u16; 95] = [
    278, 278, 355, 556, 556, 889, 667, 191, 333, 333, 389, 584, 278, 333, 278, 278,
    556, 556, 556, 556, 556, 556, 556, 556, 556, 556, 278, 278, 584, 584, 584, 556,
    1015, 667, 667, 722, 722, 667, 611, 778, 722, 278, 500, 667, 556, 833, 722, 778,
    667, 778, 722, 667, 611, 722, 667, 944, 667, 667, 611, 278, 278, 278, 469, 556,
    333, 556, 556, 500, 556, 556, 278, 556, 556, 222, 222, 500, 222, 833, 556, 556,
    556, 556, 333, 500, 278, 556, 500, 722, 500, 500, 500, 334, 260, 334, 584,
];

fn decode_pdf_string(bytes: &[u8]) -> String {
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        let iter = rest.chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]]));
        return char::decode_utf16(iter).map(|r| r.unwrap_or('\u{FFFD}')).collect();
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        let iter = rest.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]]));
        return char::decode_utf16(iter).map(|r| r.unwrap_or('\u{FFFD}')).collect();
    }
    if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8_lossy(rest).into_owned();
    }
    let mut out = String::with_capacity(bytes.len());
    for &b in bytes {
        let ch = match b {
            0x18 => '\u{02D8}',
            0x19 => '\u{02C7}',
            0x1A => '\u{02C6}',
            0x1B => '\u{02D9}',
            0x1C => '\u{02DD}',
            0x1D => '\u{02DB}',
            0x1E => '\u{02DA}',
            0x1F => '\u{02DC}',
            0x80..=0xA0 => PDFDOC_80_A0[(b - 0x80) as usize],
            _ => b as char,
        };
        out.push(ch);
    }
    out
}

fn char_to_pdfdoc(c: char) -> Option<u8> {
    let u = c as u32;
    if u < 0x80 {
        return Some(u as u8);
    }
    if (0xA1..=0xFF).contains(&u) {
        return Some(u as u8);
    }
    for (i, &mapped) in PDFDOC_80_A0.iter().enumerate() {
        if mapped == c && i != 0x1F {
            return Some(0x80 + i as u8);
        }
    }
    match c {
        '\u{02D8}' => Some(0x18),
        '\u{02C7}' => Some(0x19),
        '\u{02C6}' => Some(0x1A),
        '\u{02D9}' => Some(0x1B),
        '\u{02DD}' => Some(0x1C),
        '\u{02DB}' => Some(0x1D),
        '\u{02DA}' => Some(0x1E),
        '\u{02DC}' => Some(0x1F),
        _ => None,
    }
}

fn encode_pdf_text_bytes(text: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len());
    let mut ok = true;
    for ch in text.chars() {
        if let Some(b) = char_to_pdfdoc(ch) {
            out.push(b);
        } else {
            ok = false;
            break;
        }
    }
    if ok {
        return out;
    }
    out.clear();
    out.extend_from_slice(&[0xFE, 0xFF]);
    let mut buf = [0u16; 2];
    for ch in text.chars() {
        for u in ch.encode_utf16(&mut buf) {
            out.extend_from_slice(&u.to_be_bytes());
        }
    }
    out
}

fn char_to_winansi(c: char) -> Option<u8> {
    let u = c as u32;
    if u < 0x80 {
        return Some(u as u8);
    }
    if (0xA0..=0xFF).contains(&u) {
        return Some(u as u8);
    }
    for (i, &mapped) in WINANSI_80_9F.iter().enumerate() {
        if mapped == c && mapped != '\u{FFFD}' {
            return Some(0x80 + i as u8);
        }
    }
    None
}

fn helvetica_width(code: u8) -> f32 {
    if (0x20..=0x7E).contains(&code) {
        HELVETICA_ASCII[(code - 0x20) as usize] as f32
    } else if code == 0xA0 {
        278.0
    } else if (0xC0..=0xC6).contains(&code) {
        if code == 0xC6 { 1000.0 } else { 667.0 }
    } else if (0xE0..=0xE6).contains(&code) {
        if code == 0xE6 { 889.0 } else { 556.0 }
    } else {
        556.0
    }
}

struct Inherited<'a> {
    ft: Option<Name<'a>>,
    ff: u32,
    v: Option<Object<'a>>,
    da: Option<Vec<u8>>,
    opt: Option<Array<'a>>,
    max_len: Option<usize>,
    q: u32,
    name: String,
    field_dict: Option<Dict<'a>>,
    field_id: Option<ObjectIdentifier>,
}

impl<'a> Inherited<'a> {
    fn from_chain(pdf: &'a Pdf, leaf: &Dict<'a>, leaf_id: Option<ObjectIdentifier>) -> Self {
        let mut chain: Vec<(Dict<'a>, Option<ObjectIdentifier>)> = Vec::new();
        let mut visited = BTreeSet::new();
        if let Some(id) = leaf_id {
            visited.insert(id);
        }
        chain.push((leaf.clone(), leaf_id));

        let mut cur = leaf.clone();
        while chain.len() < MAX_TREE_DEPTH {
            let parent_ref = cur.get_ref(b"Parent");
            let parent = match parent_ref {
                Some(r) => {
                    let pid: ObjectIdentifier = r.into();
                    if !visited.insert(pid) {
                        break;
                    }
                    pdf.xref().get::<Dict<'a>>(pid).map(|d| (d, Some(pid)))
                }
                None => cur.get::<Dict<'a>>(b"Parent").map(|d| (d, None)),
            };
            let Some((pd, pid)) = parent else {
                break;
            };
            cur = pd.clone();
            chain.push((pd, pid));
        }

        let mut ft = None;
        let mut ff = 0u32;
        let mut v = None;
        let mut da = None;
        let mut opt = None;
        let mut max_len = None;
        let mut q = 0u32;
        let mut field_dict = None;
        let mut field_id = None;
        let mut name_parts: Vec<String> = Vec::new();

        for (d, id) in chain.iter().rev() {
            if let Some(t) = d.get::<PdfString<'a>>(b"T") {
                let s = decode_pdf_string(t.as_bytes());
                if !s.is_empty() {
                    name_parts.push(s);
                }
                // Nearest ancestor (or the widget itself) carrying /T owns the field value,
                // because radio kids may repeat /FT.
                field_dict = Some(d.clone());
                field_id = *id;
            }
            if let Some(val) = d.get::<Name<'a>>(b"FT") {
                ft = Some(val);
            }
            if let Some(val) = d.get::<u32>(b"Ff") {
                ff = val;
            }
            if let Some(val) = d.get::<Object<'a>>(b"V") {
                v = Some(val);
            }
            if let Some(val) = d.get::<PdfString<'a>>(b"DA") {
                da = Some(val.as_bytes().to_vec());
            }
            if let Some(val) = d.get::<Array<'a>>(b"Opt") {
                opt = Some(val);
            }
            if let Some(val) = d.get::<u32>(b"MaxLen") {
                max_len = Some(val as usize);
            }
            if let Some(val) = d.get::<u32>(b"Q") {
                q = val;
            }
        }
        // If no ancestor carried /FT, fall back to the leaf itself as the field dict.
        if field_dict.is_none() {
            field_dict = Some(leaf.clone());
            field_id = leaf_id;
        }
        Self { ft, ff, v, da, opt, max_len, q, name: name_parts.join("."), field_dict, field_id }
    }
}

fn parse_options(opt: Option<&Array<'_>>, limit: usize) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let Some(arr) = opt else {
        return out;
    };
    for item in arr.iter::<Object<'_>>().take(limit) {
        match item {
            Object::String(s) => {
                let text = decode_pdf_string(s.as_bytes());
                out.push((text.clone(), text));
            }
            Object::Array(pair) => {
                let mut it = pair.iter::<PdfString<'_>>();
                if let Some(exp) = it.next() {
                    let exp_s = decode_pdf_string(exp.as_bytes());
                    let disp_s = it.next().map(|d| decode_pdf_string(d.as_bytes())).unwrap_or_else(|| exp_s.clone());
                    out.push((exp_s, disp_s));
                }
            }
            _ => {}
        }
    }
    out
}

fn widget_on_state(widget: &Dict<'_>) -> Vec<u8> {
    if let Some(ap) = widget.get::<Dict<'_>>(b"AP") {
        if let Some(Object::Dict(states)) = ap.get::<Object<'_>>(b"N") {
            for key in states.keys() {
                if key.as_ref() != b"Off" {
                    return key.as_ref().to_vec();
                }
            }
        }
    }
    b"Yes".to_vec()
}

fn widget_is_on(widget: &Dict<'_>, field_v: Option<&Object<'_>>) -> bool {
    if let Some(as_name) = widget.get::<Name<'_>>(b"AS") {
        return as_name.as_ref() != b"Off";
    }
    if let Some(Object::Name(v_name)) = field_v {
        if v_name.as_ref() == b"Off" {
            return false;
        }
        if let Some(ap) = widget.get::<Dict<'_>>(b"AP") {
            if let Some(Object::Dict(states)) = ap.get::<Object<'_>>(b"N") {
                return states.contains_key(v_name.as_ref());
            }
        }
        return true;
    }
    false
}

fn field_from_widget<'a>(
    pdf: &'a Pdf,
    widget: &Dict<'a>,
    id: ObjectIdentifier,
    transform: hayro::kurbo::Affine,
    options_left: &mut usize,
) -> Option<Field> {
    let flags = widget.get::<u32>(b"F").unwrap_or(0);
    if flags & (ANNOTATION_HIDDEN | ANNOTATION_NO_VIEW) != 0 {
        return None;
    }
    let rect = widget.get::<PdfRect>(b"Rect")?;
    let place = transform_rect(rect, transform)?;
    let inh = Inherited::from_chain(pdf, widget, Some(id));
    let ft = inh.ft.as_deref()?;
    let read_only = (inh.ff & FF_READ_ONLY) != 0;

    let kind = match ft {
        b"Tx" => {
            let value = match &inh.v {
                Some(Object::String(s)) => decode_pdf_string(s.as_bytes()),
                _ => String::new(),
            };
            Kind::Text {
                value,
                lines: (inh.ff & FF_MULTILINE) != 0,
                secret: (inh.ff & FF_PASSWORD) != 0,
                most: inh.max_len,
            }
        }
        b"Btn" => {
            if (inh.ff & FF_PUSHBUTTON) != 0 {
                return None;
            }
            let on = widget_is_on(widget, inh.v.as_ref());
            if (inh.ff & FF_RADIO) != 0 { Kind::Radio { on } } else { Kind::Check { on } }
        }
        b"Ch" => {
            let opts = parse_options(inh.opt.as_ref(), *options_left);
            *options_left = options_left.saturating_sub(opts.len());
            let value = match &inh.v {
                Some(Object::String(s)) => decode_pdf_string(s.as_bytes()),
                Some(Object::Array(a)) => a.iter::<PdfString<'_>>().next().map(|s| decode_pdf_string(s.as_bytes())).unwrap_or_default(),
                _ => String::new(),
            };
            let chosen = opts
                .iter()
                .position(|(exp, _)| exp == &value)
                .or_else(|| opts.iter().position(|(_, disp)| disp == &value))
                .or_else(|| {
                    inh.field_dict
                        .as_ref()
                        .and_then(|d| d.get::<Array<'_>>(b"I"))
                        .and_then(|a| a.iter::<u32>().next())
                        .map(|i| i as usize)
                        .filter(|&i| i < opts.len())
                });
            let options = opts.into_iter().map(|(_, disp)| disp).collect();
            Kind::Choice { options, chosen, value, free: (inh.ff & FF_EDIT) != 0 }
        }
        _ => return None,
    };

    Some(Field { id: id.obj_number, place, kind, name: inh.name, read_only })
}

fn collect_acroform_widgets<'a>(pdf: &'a Pdf, acro: &Dict<'a>) -> BTreeSet<ObjectIdentifier> {
    let mut widgets = BTreeSet::new();
    let Some(fields) = acro.get::<Array<'_>>(b"Fields") else {
        return widgets;
    };
    let mut visited = BTreeSet::new();
    let mut nodes_seen = 0usize;
    let mut stack: Vec<(Dict<'_>, Option<ObjectIdentifier>, usize)> = Vec::new();

    for item in fields.raw_iter().take(MAX_FIELD_NODES) {
        if let MaybeRef::Ref(r) = item {
            let id: ObjectIdentifier = r.into();
            if visited.insert(id) {
                if let Some(d) = pdf.xref().get::<Dict<'_>>(id) {
                    stack.push((d, Some(id), 0));
                }
            }
        } else if let MaybeRef::NotRef(Object::Dict(d)) = item {
            stack.push((d, None, 0));
        }
    }

    while let Some((dict, id, depth)) = stack.pop() {
        if nodes_seen >= MAX_FIELD_NODES {
            break;
        }
        nodes_seen += 1;
        if let Some(kids) = dict.get::<Array<'_>>(b"Kids") {
            if depth + 1 < MAX_TREE_DEPTH {
                for item in kids.raw_iter().take(MAX_FIELD_NODES) {
                    if let MaybeRef::Ref(r) = item {
                        let kid_id: ObjectIdentifier = r.into();
                        if visited.insert(kid_id) {
                            if let Some(kd) = pdf.xref().get::<Dict<'_>>(kid_id) {
                                stack.push((kd, Some(kid_id), depth + 1));
                            }
                        }
                    } else if let MaybeRef::NotRef(Object::Dict(kd)) = item {
                        stack.push((kd, None, depth + 1));
                    }
                }
            }
        } else if let Some(wid) = id {
            widgets.insert(wid);
        }
    }
    widgets
}

pub(crate) fn extract_fields<'a>(pdf: &'a Pdf, page: &Page<'a>) -> Vec<Field> {
    let mut out = Vec::new();
    let Some(catalog) = pdf.xref().get::<Dict<'_>>(pdf.xref().root_id()) else {
        return out;
    };
    let Some(acro) = catalog.get::<Dict<'_>>(b"AcroForm") else {
        return out;
    };
    // XFA-only forms without /Fields expose no AcroForm fields.
    if acro.contains_key(b"XFA") && !acro.contains_key(b"Fields") {
        return out;
    }
    let known = collect_acroform_widgets(pdf, &acro);
    let Some(annots) = page.raw().get::<Array<'_>>(b"Annots") else {
        return out;
    };
    let transform = page.initial_transform(true).to_kurbo();
    let mut seen_ids = BTreeSet::new();
    let mut options_left = MAX_OPTIONS_PER_PAGE;

    for item in annots.raw_iter().take(MAX_ANNOTS_SCAN) {
        if out.len() >= MAX_FIELDS {
            break;
        }
        let MaybeRef::Ref(r) = item else {
            continue;
        };
        let id: ObjectIdentifier = r.into();
        if !seen_ids.insert(id) {
            continue;
        }
        let Some(widget) = pdf.xref().get::<Dict<'_>>(id) else {
            continue;
        };
        let is_widget = widget.get::<Name<'_>>(b"Subtype").as_deref() == Some(b"Widget") || known.contains(&id);
        if !is_widget {
            continue;
        }
        if let Some(field) = field_from_widget(pdf, &widget, id, transform, &mut options_left) {
            out.push(field);
        }
    }
    out
}

/// Whether the file is signed; `None` if that cannot be told, because not every field could be looked at.
fn is_signed<'a>(pdf: &'a Pdf, acro: &Dict<'a>) -> Option<bool> {
    // Signatures must say in plain bytes which part of the file they are for.
    let marked = pdf.data().as_ref().windows(10).any(|w| w == b"/ByteRange");
    if marked || acro.get::<u32>(b"SigFlags").unwrap_or(0) & SIG_FLAG_APPEND_ONLY != 0 {
        return Some(true);
    }
    let mut visited = BTreeSet::new();
    let mut nodes_seen = 0usize;
    // Every entry holds the fields below one: their array, whether that one is for signatures, and its depth.
    let mut stack = Vec::new();
    stack.extend(children(acro, b"Fields")?.map(|a| (a, false, 0)));
    while let Some((array, parent_is_sig, depth)) = stack.pop() {
        for item in all_items(&array)? {
            let dict = match item {
                MaybeRef::Ref(r) => {
                    let id: ObjectIdentifier = r.into();
                    if !visited.insert(id) {
                        continue;
                    }
                    match pdf.xref().get::<Object<'_>>(id)? {
                        Object::Dict(d) => d,
                        Object::Null(_) => continue,
                        _ => return None,
                    }
                }
                MaybeRef::NotRef(Object::Dict(d)) => d,
                MaybeRef::NotRef(Object::Null(_)) => continue,
                _ => return None,
            };
            nodes_seen += 1;
            if nodes_seen > MAX_FIELD_NODES || depth >= MAX_TREE_DEPTH {
                return None;
            }
            let is_sig = match dict.get::<Name<'_>>(b"FT").as_deref() {
                Some(b"Sig") => true,
                Some(_) => false,
                None if dict.contains_key(b"FT") => return None,
                None => parent_is_sig,
            };
            if is_sig && dict.contains_key(b"V") && !matches!(dict.get::<Object<'_>>(b"V"), Some(Object::Null(_))) {
                return Some(true);
            }
            stack.extend(children(&dict, b"Kids")?.map(|a| (a, is_sig, depth + 1)));
        }
    }
    Some(false)
}

/// The array under `key`: `Some(None)` if there is none, `None` if it cannot be read.
fn children<'a>(dict: &Dict<'a>, key: &[u8]) -> Option<Option<Array<'a>>> {
    match dict.get::<Object<'_>>(key) {
        Some(Object::Array(a)) => Some(Some(a)),
        Some(Object::Null(_)) => Some(None),
        Some(_) => None,
        None => (!dict.contains_key(key)).then_some(None),
    }
}

/// All items, or `None` if there are too many or reading them would stop before the end.
fn all_items<'a>(array: &Array<'a>) -> Option<Vec<MaybeRef<Object<'a>>>> {
    let (data, mut pos, mut count) = (array.data(), 0, 0usize);
    skip_ws_and_comments(data, &mut pos);
    while pos < data.len() {
        skip_raw_value(data, &mut pos, 0)?;
        skip_ws_and_comments(data, &mut pos);
        count += 1;
        if count > MAX_FIELD_NODES {
            return None;
        }
    }
    let items: Vec<_> = array.raw_iter().collect();
    (items.len() == count).then_some(items)
}

struct XRefInfo {
    last_pos: usize,
    is_stream: bool,
    size: u32,
    max_obj: u32,
    has_encrypt: bool,
    root: Vec<u8>,
    info: Option<Vec<u8>>,
    id: Option<Vec<u8>>,
}

fn is_ws(b: u8) -> bool {
    matches!(b, 0 | 9 | 10 | 12 | 13 | 32)
}

fn skip_ws_and_comments(data: &[u8], pos: &mut usize) {
    while *pos < data.len() {
        let b = data[*pos];
        if is_ws(b) {
            *pos += 1;
        } else if b == b'%' {
            while *pos < data.len() && data[*pos] != b'\n' && data[*pos] != b'\r' {
                *pos += 1;
            }
        } else {
            break;
        }
    }
}

fn parse_uint(data: &[u8], pos: &mut usize) -> Option<u64> {
    let start = *pos;
    let mut val = 0u64;
    while *pos < data.len() && data[*pos].is_ascii_digit() {
        val = val.checked_mul(10)?.checked_add((data[*pos] - b'0') as u64)?;
        *pos += 1;
    }
    (*pos > start).then_some(val)
}

fn find_last_startxref(data: &[u8]) -> Option<usize> {
    let needle = b"startxref";
    let start_pos = data.windows(needle.len()).rposition(|w| w == needle)?;
    let mut pos = start_pos + needle.len();
    skip_ws_and_comments(data, &mut pos);
    let offset = parse_uint(data, &mut pos)?;
    let off = usize::try_from(offset).ok()?;
    (off < data.len()).then_some(off)
}

fn parse_raw_trailer_dict(data: &[u8], dict_start: usize) -> Option<BTreeMap<Vec<u8>, Vec<u8>>> {
    if !data.get(dict_start..)?.starts_with(b"<<") {
        return None;
    }
    let mut pos = dict_start + 2;
    let mut map = BTreeMap::new();
    let mut entries = 0usize;
    while pos < data.len() && entries < 128 {
        skip_ws_and_comments(data, &mut pos);
        if data.get(pos..)?.starts_with(b">>") {
            return Some(map);
        }
        if data[pos] != b'/' {
            return None;
        }
        pos += 1;
        let kstart = pos;
        while pos < data.len() && !is_ws(data[pos]) && !matches!(data[pos], b'/' | b'<' | b'>' | b'[' | b']' | b'(' | b')' | b'%') {
            pos += 1;
        }
        let key = data[kstart..pos].to_vec();
        skip_ws_and_comments(data, &mut pos);
        let vstart = pos;
        skip_raw_value(data, &mut pos, 0)?;
        let val = data[vstart..pos].trim_ascii().to_vec();
        map.insert(key, val);
        entries += 1;
    }
    None
}

fn skip_raw_value(data: &[u8], pos: &mut usize, depth: usize) -> Option<()> {
    if depth >= MAX_SER_DEPTH || *pos >= data.len() {
        return None;
    }
    let b = data[*pos];
    match b {
        b'<' => {
            if data.get(*pos..).is_some_and(|s| s.starts_with(b"<<")) {
                *pos += 2;
                loop {
                    skip_ws_and_comments(data, pos);
                    if data.get(*pos..)?.starts_with(b">>") {
                        *pos += 2;
                        return Some(());
                    }
                    skip_raw_value(data, pos, depth + 1)?;
                }
            } else {
                *pos += 1;
                while *pos < data.len() && data[*pos] != b'>' {
                    *pos += 1;
                }
                if *pos >= data.len() {
                    return None;
                }
                *pos += 1;
                Some(())
            }
        }
        b'(' => {
            *pos += 1;
            let mut paren = 1usize;
            while *pos < data.len() && paren > 0 {
                match data[*pos] {
                    b'\\' => *pos = (*pos + 2).min(data.len()),
                    b'(' => {
                        paren += 1;
                        *pos += 1;
                    }
                    b')' => {
                        paren -= 1;
                        *pos += 1;
                    }
                    _ => *pos += 1,
                }
            }
            (paren == 0).then_some(())
        }
        b'[' => {
            *pos += 1;
            loop {
                skip_ws_and_comments(data, pos);
                if *pos >= data.len() {
                    return None;
                }
                if data[*pos] == b']' {
                    *pos += 1;
                    return Some(());
                }
                skip_raw_value(data, pos, depth + 1)?;
            }
        }
        b'/' => {
            *pos += 1;
            while *pos < data.len() && !is_ws(data[*pos]) && !matches!(data[*pos], b'/' | b'<' | b'>' | b'[' | b']' | b'(' | b')' | b'%') {
                *pos += 1;
            }
            Some(())
        }
        b'0'..=b'9' => {
            // May be an indirect reference: `N G R`.
            let saved = *pos;
            if parse_uint(data, pos).is_some() {
                let mut probe = *pos;
                skip_ws_and_comments(data, &mut probe);
                if parse_uint(data, &mut probe).is_some() {
                    skip_ws_and_comments(data, &mut probe);
                    if data.get(probe) == Some(&b'R')
                        && data.get(probe + 1).is_none_or(|&c| is_ws(c) || matches!(c, b'/' | b'<' | b'>' | b'[' | b']' | b'(' | b')'))
                    {
                        *pos = probe + 1;
                        return Some(());
                    }
                }
                *pos = saved;
            }
            while *pos < data.len() && !is_ws(data[*pos]) && !matches!(data[*pos], b'/' | b'<' | b'>' | b'[' | b']' | b'(' | b')' | b'%') {
                *pos += 1;
            }
            Some(())
        }
        _ => {
            let from = *pos;
            while *pos < data.len() && !is_ws(data[*pos]) && !matches!(data[*pos], b'/' | b'<' | b'>' | b'[' | b']' | b'(' | b')' | b'%') {
                *pos += 1;
            }
            // A bracket that closes nothing: going on would stand here for ever.
            (*pos > from).then_some(())
        }
    }
}

fn parse_xref_section(data: &[u8], start_pos: usize) -> Option<(bool, BTreeMap<Vec<u8>, Vec<u8>>, u32)> {
    let mut pos = start_pos;
    skip_ws_and_comments(data, &mut pos);
    if data.get(pos..)?.starts_with(b"xref") {
        pos += 4;
        skip_ws_and_comments(data, &mut pos);
        let mut max_obj = 0u32;
        loop {
            skip_ws_and_comments(data, &mut pos);
            if data.get(pos..)?.starts_with(b"trailer") {
                pos += 7;
                skip_ws_and_comments(data, &mut pos);
                let dict = parse_raw_trailer_dict(data, pos)?;
                return Some((false, dict, max_obj));
            }
            let start = u32::try_from(parse_uint(data, &mut pos)?).ok()?;
            skip_ws_and_comments(data, &mut pos);
            let count = u32::try_from(parse_uint(data, &mut pos)?).ok()?;
            let end = start.checked_add(count)?;
            if end > 0 {
                max_obj = max_obj.max(end - 1);
            }
            // Allow 19-byte LF-only entries by scanning lines instead of hardcoding 20.
            skip_ws_and_comments(data, &mut pos);
            let byte_len = (count as usize).checked_mul(18)?;
            if pos.checked_add(byte_len)? > data.len() {
                return None;
            }
            let mut entries_done = 0u32;
            while entries_done < count {
                skip_ws_and_comments(data, &mut pos);
                let line_start = pos;
                while pos < data.len() && data[pos] != b'\n' && data[pos] != b'\r' {
                    pos += 1;
                }
                if pos == line_start || pos - line_start < 18 {
                    return None;
                }
                entries_done += 1;
            }
        }
    } else {
        let obj_num = u32::try_from(parse_uint(data, &mut pos)?).ok()?;
        skip_ws_and_comments(data, &mut pos);
        let _gen = parse_uint(data, &mut pos)?;
        skip_ws_and_comments(data, &mut pos);
        if !data.get(pos..)?.starts_with(b"obj") {
            return None;
        }
        pos += 3;
        skip_ws_and_comments(data, &mut pos);
        let dict = parse_raw_trailer_dict(data, pos)?;
        if dict.get(b"Type".as_slice()).map(|v| v.as_slice()) != Some(b"/XRef") {
            return None;
        }
        let mut max_obj = obj_num;
        if let Some(size_bytes) = dict.get(b"Size".as_slice()) {
            let mut sp = 0usize;
            if let Some(sz) = parse_uint(size_bytes, &mut sp) {
                if let Ok(s) = u32::try_from(sz) {
                    max_obj = max_obj.max(s.saturating_sub(1));
                }
            }
        }
        if let Some(idx_bytes) = dict.get(b"Index".as_slice()) {
            let mut ip = 0usize;
            if idx_bytes.first() == Some(&b'[') {
                ip += 1;
                loop {
                    skip_ws_and_comments(idx_bytes, &mut ip);
                    let Some(st) = parse_uint(idx_bytes, &mut ip).and_then(|v| u32::try_from(v).ok()) else {
                        break;
                    };
                    skip_ws_and_comments(idx_bytes, &mut ip);
                    let Some(cnt) = parse_uint(idx_bytes, &mut ip).and_then(|v| u32::try_from(v).ok()) else {
                        break;
                    };
                    if let Some(end) = st.checked_add(cnt) {
                        max_obj = max_obj.max(end.saturating_sub(1));
                    }
                }
            }
        }
        Some((true, dict, max_obj))
    }
}

fn inspect_xref(data: &[u8]) -> Option<XRefInfo> {
    let last_pos = find_last_startxref(data)?;
    let (is_stream, last_dict, mut max_obj) = parse_xref_section(data, last_pos)?;
    let size_bytes = last_dict.get(b"Size".as_slice())?;
    let mut sp = 0usize;
    let size = u32::try_from(parse_uint(size_bytes, &mut sp)?).ok()?;
    let root = last_dict.get(b"Root".as_slice())?.clone();
    let info = last_dict.get(b"Info".as_slice()).cloned();
    let id = last_dict.get(b"ID".as_slice()).cloned();
    let mut has_encrypt = last_dict.contains_key(b"Encrypt".as_slice());

    let mut visited = BTreeSet::new();
    visited.insert(last_pos);
    let mut prev_opt = last_dict.get(b"Prev".as_slice()).and_then(|b| {
        let mut p = 0usize;
        parse_uint(b, &mut p).and_then(|v| usize::try_from(v).ok())
    });

    while let Some(prev) = prev_opt {
        if visited.len() >= MAX_XREF_CHAIN || !visited.insert(prev) {
            break;
        }
        let Some((_, pd, pmax)) = parse_xref_section(data, prev) else {
            break;
        };
        max_obj = max_obj.max(pmax);
        if pd.contains_key(b"Encrypt".as_slice()) {
            has_encrypt = true;
        }
        prev_opt = pd.get(b"Prev".as_slice()).and_then(|b| {
            let mut p = 0usize;
            parse_uint(b, &mut p).and_then(|v| usize::try_from(v).ok())
        });
    }

    Some(XRefInfo { last_pos, is_stream, size, max_obj, has_encrypt, root, info, id })
}

fn push_pdf_f64(out: &mut Vec<u8>, v: f64) {
    if !v.is_finite() || v == 0.0 {
        out.push(b'0');
        return;
    }
    let neg = v < 0.0;
    let a = if neg { -v } else { v };
    if a >= 1e15 {
        if neg {
            out.push(b'-');
        }
        out.extend_from_slice(b"1000000000000000");
        return;
    }
    let scaled = (a * 1_000_000.0 + 0.5) as u64;
    let int_part = scaled / 1_000_000;
    let frac_part = scaled % 1_000_000;
    if neg && (int_part != 0 || frac_part != 0) {
        out.push(b'-');
    }
    let mut s = String::new();
    let _ = write!(s, "{int_part}");
    if frac_part != 0 {
        let mut f = String::new();
        let _ = write!(f, "{frac_part:06}");
        let trimmed = f.trim_end_matches('0');
        s.push('.');
        s.push_str(trimmed);
    }
    out.extend_from_slice(s.as_bytes());
}

fn write_name(out: &mut Vec<u8>, bytes: &[u8]) {
    out.push(b'/');
    for &b in bytes {
        if (0x21..=0x7E).contains(&b) && !matches!(b, b'#' | b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%') {
            out.push(b);
        } else {
            let mut buf = [0u8; 3];
            buf[0] = b'#';
            buf[1] = hex_digit(b >> 4);
            buf[2] = hex_digit(b & 0x0F);
            out.extend_from_slice(&buf);
        }
    }
}

fn hex_digit(n: u8) -> u8 {
    if n < 10 { b'0' + n } else { b'A' + (n - 10) }
}

fn write_hex_string(out: &mut Vec<u8>, bytes: &[u8]) {
    out.push(b'<');
    for &b in bytes {
        out.push(hex_digit(b >> 4));
        out.push(hex_digit(b & 0x0F));
    }
    out.push(b'>');
}

fn write_obj(out: &mut Vec<u8>, obj: &Object<'_>, depth: usize) {
    if depth >= MAX_SER_DEPTH {
        out.extend_from_slice(b"null");
        return;
    }
    match obj {
        Object::Null(_) => out.extend_from_slice(b"null"),
        Object::Boolean(b) => out.extend_from_slice(if *b { b"true" } else { b"false" }),
        Object::Number(n) => {
            let f = n.as_f64();
            let i = n.as_i64();
            if f.is_finite() && f == i as f64 && f >= -1e15 && f <= 1e15 {
                let mut s = String::new();
                let _ = write!(s, "{i}");
                out.extend_from_slice(s.as_bytes());
            } else {
                push_pdf_f64(out, f);
            }
        }
        Object::String(s) => write_hex_string(out, s.as_bytes()),
        Object::Name(n) => write_name(out, n.as_ref()),
        Object::Array(a) => {
            out.push(b'[');
            let mut first = true;
            for item in a.raw_iter() {
                if !first {
                    out.push(b' ');
                }
                first = false;
                write_maybe_ref(out, &item, depth + 1);
            }
            out.push(b']');
        }
        Object::Dict(d) => write_dict(out, d, &BTreeMap::new(), depth + 1),
        Object::Stream(_) => out.extend_from_slice(b"null"),
    }
}

fn write_maybe_ref(out: &mut Vec<u8>, item: &MaybeRef<Object<'_>>, depth: usize) {
    match item {
        MaybeRef::Ref(r) => {
            let mut s = String::new();
            let _ = write!(s, "{} {} R", r.obj_number, r.gen_number);
            out.extend_from_slice(s.as_bytes());
        }
        MaybeRef::NotRef(o) => write_obj(out, o, depth),
    }
}

fn write_dict(out: &mut Vec<u8>, dict: &Dict<'_>, overrides: &BTreeMap<Vec<u8>, Option<Vec<u8>>>, depth: usize) {
    if depth >= MAX_SER_DEPTH {
        out.extend_from_slice(b"<< >>");
        return;
    }
    out.extend_from_slice(b"<< ");
    for (key, val) in dict.entries() {
        if overrides.contains_key(key.as_ref()) {
            continue;
        }
        write_name(out, key.as_ref());
        out.push(b' ');
        write_maybe_ref(out, &val, depth + 1);
        out.push(b' ');
    }
    for (key, val_opt) in overrides {
        if let Some(val) = val_opt {
            write_name(out, key);
            out.push(b' ');
            out.extend_from_slice(val);
            out.push(b' ');
        }
    }
    out.extend_from_slice(b">>");
}

fn serialize_ref(id: ObjectIdentifier) -> Vec<u8> {
    let mut s = String::new();
    let _ = write!(s, "{} {} R", id.obj_number, id.gen_number);
    s.into_bytes()
}

fn serialize_name(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len() + 1);
    write_name(&mut out, bytes);
    out
}

fn serialize_hex(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len() * 2 + 2);
    write_hex_string(&mut out, bytes);
    out
}

fn serialize_stream(dict_bytes: &[u8], body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(dict_bytes.len() + body.len() + 48);
    // Insert /Length right before the closing `>>`.
    if let Some(pos) = dict_bytes.len().checked_sub(2) {
        if &dict_bytes[pos..] == b">>" {
            out.extend_from_slice(&dict_bytes[..pos]);
            let mut s = String::new();
            let _ = write!(s, "/Length {} >>\nstream\n", body.len());
            out.extend_from_slice(s.as_bytes());
            out.extend_from_slice(body);
            out.extend_from_slice(b"\nendstream");
            return out;
        }
    }
    out
}

struct ParsedDa {
    font_name: Vec<u8>,
    font_size: f32,
    color_cmd: Vec<u8>,
}

fn parse_da(da: &[u8]) -> ParsedDa {
    let text = core::str::from_utf8(da).unwrap_or("");
    let tokens: Vec<&str> = text.split_ascii_whitespace().collect();
    let mut font_name = b"Helv".to_vec();
    let mut font_size = 0.0f32;
    let mut color_cmd = b"0 g".to_vec();

    if let Some(tf_idx) = tokens.iter().position(|&t| t == "Tf") {
        if tf_idx >= 2 {
            if let Some(name) = tokens[tf_idx - 2].strip_prefix('/') {
                font_name = name.as_bytes().to_vec();
            }
            if let Ok(sz) = tokens[tf_idx - 1].parse::<f32>() {
                if sz.is_finite() && sz >= 0.0 {
                    font_size = sz;
                }
            }
        }
    }

    let parse_color_num = |s: &str| -> Option<f64> {
        let v = s.parse::<f64>().ok()?;
        v.is_finite().then_some(v.clamp(0.0, 1.0))
    };
    for (i, &tok) in tokens.iter().enumerate() {
        match tok {
            "g" if i >= 1 => {
                if let Some(g) = parse_color_num(tokens[i - 1]) {
                    let mut buf = Vec::new();
                    push_pdf_f64(&mut buf, g);
                    buf.extend_from_slice(b" g");
                    color_cmd = buf;
                }
            }
            "rg" if i >= 3 => {
                if let (Some(r), Some(g), Some(b)) =
                    (parse_color_num(tokens[i - 3]), parse_color_num(tokens[i - 2]), parse_color_num(tokens[i - 1]))
                {
                    let mut buf = Vec::new();
                    push_pdf_f64(&mut buf, r);
                    buf.push(b' ');
                    push_pdf_f64(&mut buf, g);
                    buf.push(b' ');
                    push_pdf_f64(&mut buf, b);
                    buf.extend_from_slice(b" rg");
                    color_cmd = buf;
                }
            }
            "k" if i >= 4 => {
                if let (Some(c), Some(m), Some(y), Some(k)) = (
                    parse_color_num(tokens[i - 4]),
                    parse_color_num(tokens[i - 3]),
                    parse_color_num(tokens[i - 2]),
                    parse_color_num(tokens[i - 1]),
                ) {
                    let mut buf = Vec::new();
                    push_pdf_f64(&mut buf, c);
                    buf.push(b' ');
                    push_pdf_f64(&mut buf, m);
                    buf.push(b' ');
                    push_pdf_f64(&mut buf, y);
                    buf.push(b' ');
                    push_pdf_f64(&mut buf, k);
                    buf.extend_from_slice(b" k");
                    color_cmd = buf;
                }
            }
            _ => {}
        }
    }
    ParsedDa { font_name, font_size, color_cmd }
}

fn push_color_op(out: &mut Vec<u8>, arr: &Array<'_>, stroke: bool) {
    let vals: Vec<f64> = arr.iter::<f64>().take(4).collect();
    match vals.len() {
        1 => {
            push_pdf_f64(out, vals[0].clamp(0.0, 1.0));
            out.extend_from_slice(if stroke { b" G\n" } else { b" g\n" });
        }
        3 => {
            for v in vals {
                push_pdf_f64(out, v.clamp(0.0, 1.0));
                out.push(b' ');
            }
            out.extend_from_slice(if stroke { b"RG\n" } else { b"rg\n" });
        }
        4 => {
            for v in vals {
                push_pdf_f64(out, v.clamp(0.0, 1.0));
                out.push(b' ');
            }
            out.extend_from_slice(if stroke { b"K\n" } else { b"k\n" });
        }
        _ => {}
    }
}

fn box_geometry(widget: &Dict<'_>) -> (f64, f64, f64, f64, i32) {
    let rect = widget.get::<PdfRect>(b"Rect").unwrap_or(PdfRect::new(0.0, 0.0, 100.0, 20.0));
    let w = (rect.x1 - rect.x0).max(0.0);
    let h = (rect.y1 - rect.y0).max(0.0);
    let rot = widget.get::<Dict<'_>>(b"MK").and_then(|mk| mk.get::<i32>(b"R")).unwrap_or(0).rem_euclid(360);
    let rot = match rot {
        90 | 180 | 270 => rot,
        _ => 0,
    };
    let (bw, bh) = if rot == 90 || rot == 270 { (h, w) } else { (w, h) };
    (w, h, bw, bh, rot)
}

fn rotation_matrix(rot: i32, w: f64, h: f64) -> [f64; 6] {
    match rot {
        90 => [0.0, 1.0, -1.0, 0.0, w, 0.0],
        180 => [-1.0, 0.0, 0.0, -1.0, w, h],
        270 => [0.0, -1.0, 1.0, 0.0, 0.0, h],
        _ => [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
    }
}

fn draw_mk_box(out: &mut Vec<u8>, widget: &Dict<'_>, bw: f64, bh: f64) -> f64 {
    let mut border_w = 0.0f64;
    let Some(mk) = widget.get::<Dict<'_>>(b"MK") else {
        return 0.0;
    };
    if let Some(bg) = mk.get::<Array<'_>>(b"BG") {
        if bg.iter::<f64>().next().is_some() {
            out.extend_from_slice(b"q\n");
            push_color_op(out, &bg, false);
            out.extend_from_slice(b"0 0 ");
            push_pdf_f64(out, bw);
            out.push(b' ');
            push_pdf_f64(out, bh);
            out.extend_from_slice(b" re f\nQ\n");
        }
    }
    if let Some(bc) = mk.get::<Array<'_>>(b"BC") {
        if bc.iter::<f64>().next().is_some() {
            border_w = widget.get::<Dict<'_>>(b"BS").and_then(|bs| bs.get::<f64>(b"W")).unwrap_or(1.0).max(0.0);
            if border_w > 0.0 && bw > border_w && bh > border_w {
                out.extend_from_slice(b"q\n");
                push_color_op(out, &bc, true);
                push_pdf_f64(out, border_w);
                out.extend_from_slice(b" w\n");
                push_pdf_f64(out, border_w * 0.5);
                out.push(b' ');
                push_pdf_f64(out, border_w * 0.5);
                out.push(b' ');
                push_pdf_f64(out, bw - border_w);
                out.push(b' ');
                push_pdf_f64(out, bh - border_w);
                out.extend_from_slice(b" re S\nQ\n");
            }
        }
    }
    border_w
}

struct FontChoice {
    res_name: Vec<u8>,
    dict_ref_or_inline: Vec<u8>,
    widths: Option<(u32, Vec<f32>)>,
    is_courier: bool,
}

fn pick_font<'a>(
    acro: Option<&Dict<'a>>,
    da_font: &[u8],
    ascii_only: bool,
    alloc_obj: &mut impl FnMut(Vec<u8>) -> ObjectIdentifier,
    cached_helv: &mut Option<ObjectIdentifier>,
) -> FontChoice {
    if let Some(acro) = acro {
        if let Some(dr) = acro.get::<Dict<'a>>(b"DR") {
            if let Some(fonts) = dr.get::<Dict<'a>>(b"Font") {
                if let Some(fdict) = fonts.get::<Dict<'a>>(da_font) {
                    let sub = fdict.get::<Name<'a>>(b"Subtype");
                    let simple = matches!(sub.as_deref(), Some(b"Type1" | b"TrueType" | b"MMType1"));
                    let enc_ok = match fdict.get::<Object<'a>>(b"Encoding") {
                        None => ascii_only,
                        Some(Object::Name(n)) => n.as_ref() == b"WinAnsiEncoding" || (ascii_only && n.as_ref() == b"StandardEncoding"),
                        Some(Object::Dict(ed)) => {
                            !ed.contains_key(b"Differences")
                                && match ed.get::<Name<'_>>(b"BaseEncoding").as_deref() {
                                    Some(b"WinAnsiEncoding") => true,
                                    Some(b"StandardEncoding") | None => ascii_only,
                                    _ => false,
                                }
                        }
                        _ => false,
                    };
                    if simple && enc_ok {
                        let base = fdict.get::<Name<'a>>(b"BaseFont");
                        let is_courier = base.as_ref().is_some_and(|n| n.as_ref().starts_with(b"Courier"));
                        let widths = match (fdict.get::<u32>(b"FirstChar"), fdict.get::<Array<'a>>(b"Widths")) {
                            (Some(fc), Some(wa)) => Some((fc, wa.iter::<f32>().take(256).collect())),
                            _ => None,
                        };
                        let ref_or_inline = if let Some(fid) = fonts.get_ref(da_font) {
                            serialize_ref(fid.into())
                        } else {
                            let mut buf = Vec::new();
                            write_dict(&mut buf, &fdict, &BTreeMap::new(), 0);
                            buf
                        };
                        return FontChoice { res_name: da_font.to_vec(), dict_ref_or_inline: ref_or_inline, widths, is_courier };
                    }
                }
            }
        }
    }

    let helv_id = *cached_helv.get_or_insert_with(|| {
        alloc_obj(b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_vec())
    });
    FontChoice {
        res_name: b"Helv".to_vec(),
        dict_ref_or_inline: serialize_ref(helv_id),
        widths: None,
        is_courier: false,
    }
}

fn glyph_width(font: &FontChoice, byte: u8) -> f32 {
    if let Some((fc, ref ws)) = font.widths {
        if (byte as u32) >= fc {
            if let Some(&w) = ws.get((byte as u32 - fc) as usize) {
                if w.is_finite() && w >= 0.0 {
                    return w;
                }
            }
        }
    }
    if font.is_courier { 600.0 } else { helvetica_width(byte) }
}

fn text_width_pts(font: &FontChoice, bytes: &[u8], font_size: f32) -> f64 {
    let mut sum = 0.0f64;
    for &b in bytes {
        sum += glyph_width(font, b) as f64;
    }
    sum * font_size as f64 / 1000.0
}

fn wrap_lines(font: &FontChoice, bytes: &[u8], font_size: f32, max_w: f64) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    let mut start = 0usize;
    while start <= bytes.len() && out.len() < MAX_WRAP_LINES {
        let mut end = start;
        while end < bytes.len() && bytes[end] != b'\n' && bytes[end] != b'\r' {
            end += 1;
        }
        let para = &bytes[start..end];
        if para.is_empty() {
            out.push(Vec::new());
        } else {
            let mut line: Vec<u8> = Vec::new();
            let mut cur_w = 0.0f64;
            let mut i = 0usize;
            while i < para.len() && out.len() < MAX_WRAP_LINES {
                let mut w_end = i;
                while w_end < para.len() && para[w_end] != b' ' {
                    w_end += 1;
                }
                let word = &para[i..w_end];
                let word_w = text_width_pts(font, word, font_size);
                if line.is_empty() {
                    if word_w <= max_w || word.len() <= 1 {
                        line.extend_from_slice(word);
                        cur_w = word_w;
                    } else {
                        for &ch in word {
                            let cw = glyph_width(font, ch) as f64 * font_size as f64 / 1000.0;
                            if !line.is_empty() && cur_w + cw > max_w {
                                out.push(core::mem::take(&mut line));
                                cur_w = 0.0;
                                if out.len() >= MAX_WRAP_LINES {
                                    break;
                                }
                            }
                            line.push(ch);
                            cur_w += cw;
                        }
                    }
                } else {
                    let sp_w = glyph_width(font, b' ') as f64 * font_size as f64 / 1000.0;
                    if cur_w + sp_w + word_w <= max_w {
                        line.push(b' ');
                        line.extend_from_slice(word);
                        cur_w += sp_w + word_w;
                    } else {
                        out.push(core::mem::take(&mut line));
                        cur_w = 0.0;
                        if word_w <= max_w || word.len() <= 1 {
                            line.extend_from_slice(word);
                            cur_w = word_w;
                        } else {
                            for &ch in word {
                                let cw = glyph_width(font, ch) as f64 * font_size as f64 / 1000.0;
                                if !line.is_empty() && cur_w + cw > max_w {
                                    out.push(core::mem::take(&mut line));
                                    cur_w = 0.0;
                                    if out.len() >= MAX_WRAP_LINES {
                                        break;
                                    }
                                }
                                line.push(ch);
                                cur_w += cw;
                            }
                        }
                    }
                }
                i = w_end;
                while i < para.len() && para[i] == b' ' {
                    i += 1;
                }
            }
            if (!line.is_empty() || out.is_empty()) && out.len() < MAX_WRAP_LINES {
                out.push(line);
            }
        }
        if end < bytes.len() && bytes[end] == b'\r' && bytes.get(end + 1) == Some(&b'\n') {
            start = end + 2;
        } else if end < bytes.len() {
            start = end + 1;
        } else {
            break;
        }
    }
    if out.is_empty() {
        out.push(Vec::new());
    }
    out
}

fn build_text_appearance(
    acro: Option<&Dict<'_>>,
    widget: &Dict<'_>,
    inh: &Inherited<'_>,
    display_text: &str,
    alloc_obj: &mut impl FnMut(Vec<u8>) -> ObjectIdentifier,
    cached_helv: &mut Option<ObjectIdentifier>,
) -> ObjectIdentifier {
    let (w, h, bw, bh, rot) = box_geometry(widget);
    let da_bytes = widget
        .get::<PdfString<'_>>(b"DA")
        .map(|s| s.as_bytes().to_vec())
        .or_else(|| inh.da.clone())
        .or_else(|| acro.and_then(|a| a.get::<PdfString<'_>>(b"DA")).map(|s| s.as_bytes().to_vec()))
        .unwrap_or_else(|| b"/Helv 0 Tf 0 g".to_vec());
    let da = parse_da(&da_bytes);
    let multiline = (inh.ff & FF_MULTILINE) != 0;
    let shown: String = if (inh.ff & FF_PASSWORD) != 0 {
        display_text.chars().map(|_| '*').collect()
    } else if !multiline {
        display_text.chars().map(|c| if c == '\n' || c == '\r' { ' ' } else { c }).collect()
    } else {
        display_text.chars().collect()
    };
    let encoded: Vec<u8> = shown.chars().map(|c| char_to_winansi(c).unwrap_or(b'?')).collect();
    let ascii_only = encoded.iter().all(|&b| b < 0x80);
    let font = pick_font(acro, &da.font_name, ascii_only, alloc_obj, cached_helv);

    let mut content = Vec::new();
    let border_w = draw_mk_box(&mut content, widget, bw, bh);
    let pad = (border_w + 2.0).min(bw * 0.25).max(0.5);
    let avail_w = (bw - 2.0 * pad).max(1.0);
    let avail_h = (bh - 2.0 * pad).max(1.0);
    let is_comb = !multiline && (inh.ff & FF_COMB) != 0 && inh.max_len.is_some_and(|m| m > 0 && m <= MAX_COMB_CELLS);

    let mut font_size: f32 = if da.font_size > 0.0 {
        da.font_size.clamp(1.0, 1000.0)
    } else if multiline {
        if avail_h < 4.0 { (avail_h * 0.8).max(1.0) as f32 } else { (avail_h * 0.7).clamp(4.0, 12.0) as f32 }
    } else {
        let mut s = if avail_h < 4.0 { (avail_h * 0.8).max(1.0) as f32 } else { (avail_h * 0.8).max(4.0) as f32 };
        if !is_comb && !encoded.is_empty() {
            let tw = text_width_pts(&font, &encoded, s);
            if tw > avail_w && tw > 0.0 {
                s = (s as f64 * (avail_w / tw)) as f32;
                s = s.clamp(1.0, 1000.0);
            }
        }
        s
    };
    if !font_size.is_finite() || font_size <= 0.0 {
        font_size = 10.0;
    }

    content.extend_from_slice(b"/Tx BMC\nq\n");
    push_pdf_f64(&mut content, border_w);
    content.push(b' ');
    push_pdf_f64(&mut content, border_w);
    content.push(b' ');
    push_pdf_f64(&mut content, (bw - 2.0 * border_w).max(0.0));
    content.push(b' ');
    push_pdf_f64(&mut content, (bh - 2.0 * border_w).max(0.0));
    content.extend_from_slice(b" re W n\nBT\n");
    write_name(&mut content, &font.res_name);
    content.push(b' ');
    push_pdf_f64(&mut content, font_size as f64);
    content.extend_from_slice(b" Tf\n");
    content.extend_from_slice(&da.color_cmd);
    content.push(b'\n');

    if is_comb {
        let cells = inh.max_len.unwrap();
        let cell_w = bw / cells as f64;
        let baseline_y = (bh - font_size as f64 * 0.72) * 0.5;
        let mut prev_x = 0.0f64;
        let mut prev_y = 0.0f64;
        for (idx, &b) in encoded.iter().take(cells).enumerate() {
            let cw = glyph_width(&font, b) as f64 * font_size as f64 / 1000.0;
            let x = idx as f64 * cell_w + (cell_w - cw) * 0.5;
            let dx = x - prev_x;
            let dy = baseline_y - prev_y;
            push_pdf_f64(&mut content, dx);
            content.push(b' ');
            push_pdf_f64(&mut content, dy);
            content.extend_from_slice(b" Td ");
            write_hex_string(&mut content, &[b]);
            content.extend_from_slice(b" Tj\n");
            prev_x = x;
            prev_y = baseline_y;
        }
    } else if multiline {
        let leading = font_size as f64 * 1.2;
        let lines = wrap_lines(&font, &encoded, font_size, avail_w);
        let top_y = (bh - pad - font_size as f64 * 0.85).max(0.0);
        let mut prev_x = 0.0f64;
        let mut prev_y = 0.0f64;
        for (idx, line) in lines.iter().enumerate() {
            let lw = text_width_pts(&font, line, font_size);
            let x = match inh.q {
                1 => (bw - lw) * 0.5,
                2 => bw - pad - lw,
                _ => pad,
            };
            let y = top_y - idx as f64 * leading;
            push_pdf_f64(&mut content, x - prev_x);
            content.push(b' ');
            push_pdf_f64(&mut content, y - prev_y);
            content.extend_from_slice(b" Td ");
            write_hex_string(&mut content, line);
            content.extend_from_slice(b" Tj\n");
            prev_x = x;
            prev_y = y;
        }
    } else {
        let lw = text_width_pts(&font, &encoded, font_size);
        let x = match inh.q {
            1 => (bw - lw) * 0.5,
            2 => bw - pad - lw,
            _ => pad,
        };
        let y = (bh - font_size as f64 * 0.72) * 0.5;
        push_pdf_f64(&mut content, x);
        content.push(b' ');
        push_pdf_f64(&mut content, y);
        content.extend_from_slice(b" Td ");
        write_hex_string(&mut content, &encoded);
        content.extend_from_slice(b" Tj\n");
    }

    content.extend_from_slice(b"ET\nQ\nEMC\n");

    let mat = rotation_matrix(rot, w, h);
    let mut dict = Vec::new();
    dict.extend_from_slice(b"<< /Type /XObject /Subtype /Form /FormType 1 /BBox [0 0 ");
    push_pdf_f64(&mut dict, bw);
    dict.push(b' ');
    push_pdf_f64(&mut dict, bh);
    dict.extend_from_slice(b"] /Matrix [");
    for (i, m) in mat.iter().enumerate() {
        if i > 0 {
            dict.push(b' ');
        }
        push_pdf_f64(&mut dict, *m);
    }
    dict.extend_from_slice(b"] /Resources << /Font << ");
    write_name(&mut dict, &font.res_name);
    dict.push(b' ');
    dict.extend_from_slice(&font.dict_ref_or_inline);
    dict.extend_from_slice(b" >> >> >>");

    let stream = serialize_stream(&dict, &content);
    alloc_obj(stream)
}

fn build_mark_appearance(widget: &Dict<'_>, checked: bool, alloc_obj: &mut impl FnMut(Vec<u8>) -> ObjectIdentifier) -> ObjectIdentifier {
    let (w, h, bw, bh, rot) = box_geometry(widget);
    let mut content = Vec::new();
    let border_w = draw_mk_box(&mut content, widget, bw, bh);
    if checked {
        let m = (border_w + bw.min(bh) * 0.2).min(bw.min(bh) * 0.45);
        content.extend_from_slice(b"q\n0 G\n");
        let stroke_w = (bw.min(bh) * 0.12).clamp(0.5, 3.0);
        push_pdf_f64(&mut content, stroke_w);
        content.extend_from_slice(b" w\n");
        push_pdf_f64(&mut content, m);
        content.push(b' ');
        push_pdf_f64(&mut content, m);
        content.extend_from_slice(b" m ");
        push_pdf_f64(&mut content, (bw - m).max(m));
        content.push(b' ');
        push_pdf_f64(&mut content, (bh - m).max(m));
        content.extend_from_slice(b" l ");
        push_pdf_f64(&mut content, m);
        content.push(b' ');
        push_pdf_f64(&mut content, (bh - m).max(m));
        content.extend_from_slice(b" m ");
        push_pdf_f64(&mut content, (bw - m).max(m));
        content.push(b' ');
        push_pdf_f64(&mut content, m);
        content.extend_from_slice(b" l S\nQ\n");
    }
    let mat = rotation_matrix(rot, w, h);
    let mut dict = Vec::new();
    dict.extend_from_slice(b"<< /Type /XObject /Subtype /Form /FormType 1 /BBox [0 0 ");
    push_pdf_f64(&mut dict, bw);
    dict.push(b' ');
    push_pdf_f64(&mut dict, bh);
    dict.extend_from_slice(b"] /Matrix [");
    for (i, m) in mat.iter().enumerate() {
        if i > 0 {
            dict.push(b' ');
        }
        push_pdf_f64(&mut dict, *m);
    }
    dict.extend_from_slice(b"] >>");
    alloc_obj(serialize_stream(&dict, &content))
}

fn find_widget_id<'a>(pdf: &'a Pdf, widget_num: u32) -> Option<(ObjectIdentifier, Dict<'a>)> {
    for page in pdf.pages().iter() {
        if let Some(annots) = page.raw().get::<Array<'_>>(b"Annots") {
            for item in annots.raw_iter().take(MAX_ANNOTS_SCAN) {
                if let MaybeRef::Ref(r) = item {
                    if r.obj_number == widget_num {
                        let oid: ObjectIdentifier = r.into();
                        if let Some(d) = pdf.xref().get::<Dict<'_>>(oid) {
                            return Some((oid, d));
                        }
                    }
                }
            }
        }
    }
    let id = ObjectIdentifier::new(widget_num, 0);
    pdf.xref().get::<Dict<'_>>(id).map(|d| (id, d))
}

fn collect_field_widgets<'a>(pdf: &'a Pdf, field_dict: &Dict<'a>, fallback_id: ObjectIdentifier, fallback_dict: &Dict<'a>) -> Vec<(ObjectIdentifier, Dict<'a>)> {
    let mut out = Vec::new();
    if let Some(kids) = field_dict.get::<Array<'a>>(b"Kids") {
        let mut visited = BTreeSet::new();
        let mut stack: Vec<(Dict<'a>, Option<ObjectIdentifier>, usize)> = Vec::new();
        for item in kids.raw_iter().take(MAX_FIELD_NODES) {
            if let MaybeRef::Ref(r) = item {
                let oid: ObjectIdentifier = r.into();
                if visited.insert(oid) {
                    if let Some(d) = pdf.xref().get::<Dict<'a>>(oid) {
                        stack.push((d, Some(oid), 0));
                    }
                }
            }
        }
        while let Some((d, oid, depth)) = stack.pop() {
            if let Some(sub_kids) = d.get::<Array<'a>>(b"Kids") {
                if depth + 1 < MAX_TREE_DEPTH {
                    for item in sub_kids.raw_iter().take(MAX_FIELD_NODES) {
                        if let MaybeRef::Ref(r) = item {
                            let kid_id: ObjectIdentifier = r.into();
                            if visited.insert(kid_id) {
                                if let Some(kd) = pdf.xref().get::<Dict<'a>>(kid_id) {
                                    stack.push((kd, Some(kid_id), depth + 1));
                                }
                            }
                        }
                    }
                }
            } else if let Some(wid) = oid {
                out.push((wid, d));
            }
        }
    }
    if out.is_empty() {
        out.push((fallback_id, fallback_dict.clone()));
    }
    out
}

fn write_xref_stream(
    out: &mut Vec<u8>,
    xref_stm_obj: u32,
    xref_stm_off: usize,
    entries: &mut Vec<(u32, i32, usize)>,
    info: &XRefInfo,
    new_size: u32,
) {
    entries.push((xref_stm_obj, 0, xref_stm_off));
    entries.sort_by_key(|e| e.0);
    entries.dedup_by_key(|e| e.0);

    let max_off = entries.iter().map(|e| e.2).max().unwrap_or(0);
    let w2: usize = if max_off <= u32::MAX as usize { 4 } else { 8 };

    let mut body = Vec::with_capacity(entries.len() * (1 + w2 + 2));
    let mut index: Vec<(u32, u32)> = Vec::new();
    for &(obj_num, gen_num, off) in entries.iter() {
        if let Some(last) = index.last_mut() {
            if last.0 + last.1 == obj_num {
                last.1 += 1;
            } else {
                index.push((obj_num, 1));
            }
        } else {
            index.push((obj_num, 1));
        }
        body.push(1);
        if w2 == 4 {
            body.extend_from_slice(&(off as u32).to_be_bytes());
        } else {
            body.extend_from_slice(&(off as u64).to_be_bytes());
        }
        body.extend_from_slice(&(gen_num.max(0) as u16).to_be_bytes());
    }

    let mut hdr = Vec::new();
    let mut s = String::new();
    let _ = write!(s, "{xref_stm_obj} 0 obj\n<< /Type /XRef /Size {new_size} /Prev {} /W [1 {w2} 2] /Index [", info.last_pos);
    for (i, (st, c)) in index.iter().enumerate() {
        if i > 0 {
            s.push(' ');
        }
        let _ = write!(s, "{st} {c}");
    }
    s.push_str("] /Root ");
    hdr.extend_from_slice(s.as_bytes());
    hdr.extend_from_slice(&info.root);
    if let Some(inf) = &info.info {
        hdr.extend_from_slice(b" /Info ");
        hdr.extend_from_slice(inf);
    }
    if let Some(id) = &info.id {
        hdr.extend_from_slice(b" /ID ");
        hdr.extend_from_slice(id);
    }
    s.clear();
    let _ = write!(s, " /Length {} >>\nstream\n", body.len());
    hdr.extend_from_slice(s.as_bytes());
    out.extend_from_slice(&hdr);
    out.extend_from_slice(&body);
    let mut tail = String::new();
    let _ = write!(tail, "\nendstream\nendobj\nstartxref\n{xref_stm_off}\n%%EOF\n");
    out.extend_from_slice(tail.as_bytes());
}

fn write_xref_table(
    out: &mut Vec<u8>,
    xref_off: usize,
    entries: &mut Vec<(u32, i32, usize)>,
    info: &XRefInfo,
    new_size: u32,
) {
    entries.sort_by_key(|e| e.0);
    entries.dedup_by_key(|e| e.0);
    out.extend_from_slice(b"xref\n");
    let mut i = 0usize;
    while i < entries.len() {
        let start = entries[i].0;
        let mut end = i + 1;
        while end < entries.len() && entries[end].0 == start + (end - i) as u32 {
            end += 1;
        }
        let mut s = String::new();
        let _ = write!(s, "{start} {}\n", end - i);
        for &(_, gen_num, off) in &entries[i..end] {
            let _ = write!(s, "{off:010} {:05} n \n", gen_num.max(0));
        }
        out.extend_from_slice(s.as_bytes());
        i = end;
    }
    let mut tr = Vec::new();
    let mut s = String::new();
    let _ = write!(s, "trailer\n<< /Size {new_size} /Prev {} /Root ", info.last_pos);
    tr.extend_from_slice(s.as_bytes());
    tr.extend_from_slice(&info.root);
    if let Some(inf) = &info.info {
        tr.extend_from_slice(b" /Info ");
        tr.extend_from_slice(inf);
    }
    if let Some(id) = &info.id {
        tr.extend_from_slice(b" /ID ");
        tr.extend_from_slice(id);
    }
    s.clear();
    let _ = write!(s, " >>\nstartxref\n{xref_off}\n%%EOF\n");
    tr.extend_from_slice(s.as_bytes());
    out.extend_from_slice(&tr);
}

pub(crate) fn form_lock(pdf: &Pdf) -> Option<NoFill> {
    let data = pdf.data().as_ref();
    let Some(xref_info) = inspect_xref(data) else {
        return Some(NoFill::Damaged);
    };
    if xref_info.has_encrypt {
        return Some(NoFill::Locked);
    }
    let Some(catalog) = pdf.xref().get::<Dict<'_>>(pdf.xref().root_id()) else {
        return Some(NoFill::Damaged);
    };
    match catalog.get::<Dict<'_>>(b"AcroForm") {
        Some(acro) => match is_signed(pdf, &acro) {
            Some(false) => None,
            Some(true) => Some(NoFill::Signed),
            None => Some(NoFill::Damaged),
        },
        // A form that is there but cannot be read.
        None if catalog.contains_key(b"AcroForm") && !matches!(catalog.get::<Object<'_>>(b"AcroForm"), Some(Object::Null(_))) => Some(NoFill::Damaged),
        None => None,
    }
}

pub(crate) fn fill_form(pdf: &Pdf, entries: &[(u32, Entry)]) -> Result<Vec<u8>, NoFill> {
    let data = pdf.data().as_ref();
    let Some(xref_info) = inspect_xref(data) else {
        return Err(NoFill::Damaged);
    };
    if xref_info.has_encrypt {
        return Err(NoFill::Locked);
    }
    let catalog_id = pdf.xref().root_id();
    let catalog = pdf.xref().get::<Dict<'_>>(catalog_id).ok_or(NoFill::Damaged)?;
    let acro_ref = catalog.get_ref(b"AcroForm").map(ObjectIdentifier::from);
    let acro = catalog.get::<Dict<'_>>(b"AcroForm");
    if let Some(ref a) = acro {
        match is_signed(pdf, a) {
            Some(false) => {}
            Some(true) => return Err(NoFill::Signed),
            None => return Err(NoFill::Damaged),
        }
    }
    if entries.is_empty() {
        return Ok(Vec::new());
    }
    let acro_dict = acro.as_ref().ok_or(NoFill::Damaged)?;

    let mut next_obj = xref_info.size.max(xref_info.max_obj.saturating_add(1)).max(1);
    let mut new_objs: Vec<(u32, Vec<u8>)> = Vec::new();
    let mut alloc_obj = |body: Vec<u8>| -> ObjectIdentifier {
        let num = next_obj;
        next_obj = next_obj.saturating_add(1);
        new_objs.push((num, body));
        ObjectIdentifier::new(num, 0)
    };
    let mut cached_helv: Option<ObjectIdentifier> = None;

    // Pending overrides for existing indirect dictionaries so multiple edits to the same object merge.
    let mut overrides: BTreeMap<ObjectIdentifier, BTreeMap<Vec<u8>, Option<Vec<u8>>>> = BTreeMap::new();
    let mut dict_cache: BTreeMap<ObjectIdentifier, Dict<'_>> = BTreeMap::new();

    for (widget_num, entry) in entries {
        let (wid, widget) = find_widget_id(pdf, *widget_num).ok_or(NoFill::Damaged)?;
        let inh = Inherited::from_chain(pdf, &widget, Some(wid));
        let ft = inh.ft.as_deref().ok_or(NoFill::Damaged)?;
        if (inh.ff & FF_READ_ONLY) != 0 {
            return Err(NoFill::ReadOnly);
        }
        let field_id = inh.field_id.unwrap_or(wid);
        let field_dict = inh.field_dict.clone().unwrap_or_else(|| widget.clone());
        dict_cache.entry(wid).or_insert_with(|| widget.clone());
        dict_cache.entry(field_id).or_insert_with(|| field_dict.clone());
        let all_widgets = collect_field_widgets(pdf, &field_dict, wid, &widget);

        match (ft, entry) {
            (b"Tx", Entry::Text(text)) => {
                let text = match inh.max_len {
                    Some(m) => {
                        let cut: String = text.chars().take(m).collect();
                        cut
                    }
                    None => text.clone(),
                };
                let v_bytes = serialize_hex(&encode_pdf_text_bytes(&text));
                overrides.entry(field_id).or_default().insert(b"V".to_vec(), Some(v_bytes));

                for (w_oid, w_dict) in &all_widgets {
                    let ap_id = build_text_appearance(Some(acro_dict), w_dict, &inh, &text, &mut alloc_obj, &mut cached_helv);
                    let ap_val = alloc::format!("<< /N {} >>", core::str::from_utf8(&serialize_ref(ap_id)).unwrap_or("0 0 R")).into_bytes();
                    dict_cache.entry(*w_oid).or_insert_with(|| w_dict.clone());
                    overrides.entry(*w_oid).or_default().insert(b"AP".to_vec(), Some(ap_val));
                }
            }
            (b"Btn", Entry::On(on)) => {
                if (inh.ff & FF_PUSHBUTTON) != 0 {
                    return Err(NoFill::Damaged);
                }
                let is_radio = (inh.ff & FF_RADIO) != 0;
                let unison = !is_radio || (inh.ff & FF_RADIOS_IN_UNISON) != 0;
                let target_on_state = widget_on_state(&widget);
                let field_v = if *on { target_on_state.as_slice() } else { b"Off".as_slice() };
                overrides.entry(field_id).or_default().insert(b"V".to_vec(), Some(serialize_name(field_v)));
                for (w_oid, w_dict) in &all_widgets {
                    let w_on = widget_on_state(w_dict);
                    let w_active = *on && if unison { w_on == target_on_state } else { *w_oid == wid };
                    let state = if w_active { w_on.as_slice() } else { b"Off".as_slice() };
                    dict_cache.entry(*w_oid).or_insert_with(|| w_dict.clone());
                    let w_ov = overrides.entry(*w_oid).or_default();
                    w_ov.insert(b"AS".to_vec(), Some(serialize_name(state)));
                    let needs_ap = !w_dict
                        .get::<Dict<'_>>(b"AP")
                        .and_then(|ap| ap.get::<Dict<'_>>(b"N"))
                        .is_some_and(|n| n.contains_key(&w_on) && n.contains_key(b"Off"));
                    if needs_ap {
                        let on_id = build_mark_appearance(w_dict, true, &mut alloc_obj);
                        let off_id = build_mark_appearance(w_dict, false, &mut alloc_obj);
                        let mut ap = Vec::new();
                        ap.extend_from_slice(b"<< /N << ");
                        write_name(&mut ap, &w_on);
                        ap.push(b' ');
                        ap.extend_from_slice(&serialize_ref(on_id));
                        ap.extend_from_slice(b" /Off ");
                        ap.extend_from_slice(&serialize_ref(off_id));
                        ap.extend_from_slice(b" >> >>");
                        w_ov.insert(b"AP".to_vec(), Some(ap));
                    }
                }
            }
            (b"Ch", Entry::Choose(idx)) => {
                let opts = parse_options(inh.opt.as_ref(), MAX_OPTIONS_PER_PAGE);
                let (exp, disp) = opts.get(*idx).ok_or(NoFill::Damaged)?;
                let fov = overrides.entry(field_id).or_default();
                fov.insert(b"V".to_vec(), Some(serialize_hex(&encode_pdf_text_bytes(exp))));
                fov.insert(b"I".to_vec(), Some(alloc::format!("[{idx}]").into_bytes()));
                for (w_oid, w_dict) in &all_widgets {
                    let ap_id = build_text_appearance(Some(acro_dict), w_dict, &inh, disp, &mut alloc_obj, &mut cached_helv);
                    let ap_val = alloc::format!("<< /N {} >>", core::str::from_utf8(&serialize_ref(ap_id)).unwrap_or("0 0 R")).into_bytes();
                    dict_cache.entry(*w_oid).or_insert_with(|| w_dict.clone());
                    overrides.entry(*w_oid).or_default().insert(b"AP".to_vec(), Some(ap_val));
                }
            }
            (b"Ch", Entry::Text(text)) if (inh.ff & FF_EDIT) != 0 => {
                let fov = overrides.entry(field_id).or_default();
                fov.insert(b"V".to_vec(), Some(serialize_hex(&encode_pdf_text_bytes(text))));
                fov.insert(b"I".to_vec(), None);
                for (w_oid, w_dict) in &all_widgets {
                    let ap_id = build_text_appearance(Some(acro_dict), w_dict, &inh, text, &mut alloc_obj, &mut cached_helv);
                    let ap_val = alloc::format!("<< /N {} >>", core::str::from_utf8(&serialize_ref(ap_id)).unwrap_or("0 0 R")).into_bytes();
                    dict_cache.entry(*w_oid).or_insert_with(|| w_dict.clone());
                    overrides.entry(*w_oid).or_default().insert(b"AP".to_vec(), Some(ap_val));
                }
            }
            _ => return Err(NoFill::Damaged),
        }
    }

    // Remove /XFA and /NeedAppearances from /AcroForm.
    if let Some(aid) = acro_ref {
        dict_cache.entry(aid).or_insert_with(|| acro_dict.clone());
        let aov = overrides.entry(aid).or_default();
        aov.insert(b"XFA".to_vec(), None);
        aov.insert(b"NeedAppearances".to_vec(), None);
    } else {
        let mut aov = BTreeMap::new();
        aov.insert(b"XFA".to_vec(), None);
        aov.insert(b"NeedAppearances".to_vec(), None);
        let mut inline_acro = Vec::new();
        write_dict(&mut inline_acro, acro_dict, &aov, 0);
        dict_cache.entry(catalog_id).or_insert_with(|| catalog.clone());
        overrides.entry(catalog_id).or_default().insert(b"AcroForm".to_vec(), Some(inline_acro));
    }

    let base_len = data.len();
    let mut out = Vec::new();
    out.push(b'\n');
    let mut xref_entries: Vec<(u32, i32, usize)> = Vec::new();

    for (oid, ov) in &overrides {
        let Some(dict) = dict_cache.get(oid) else {
            continue;
        };
        let off = base_len + out.len();
        xref_entries.push((oid.obj_number, oid.gen_number, off));
        let mut hdr = String::new();
        let _ = write!(hdr, "{} {} obj\n", oid.obj_number, oid.gen_number);
        out.extend_from_slice(hdr.as_bytes());
        write_dict(&mut out, dict, ov, 0);
        out.extend_from_slice(b"\nendobj\n");
    }

    for (num, body) in &new_objs {
        let off = base_len + out.len();
        xref_entries.push((*num, 0, off));
        let mut hdr = String::new();
        let _ = write!(hdr, "{num} 0 obj\n");
        out.extend_from_slice(hdr.as_bytes());
        out.extend_from_slice(body);
        out.extend_from_slice(b"\nendobj\n");
    }

    let xref_off = base_len + out.len();
    if xref_info.is_stream {
        let xref_stm_obj = next_obj;
        let new_size = next_obj.saturating_add(1);
        write_xref_stream(&mut out, xref_stm_obj, xref_off, &mut xref_entries, &xref_info, new_size);
    } else {
        write_xref_table(&mut out, xref_off, &mut xref_entries, &xref_info, next_obj);
    }
    Ok(out)
}
