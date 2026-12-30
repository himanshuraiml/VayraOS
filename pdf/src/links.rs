//! Extracts safe link annotations (http/https/mailto URIs and internal page jumps).

use alloc::borrow::ToOwned;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::String;
use alloc::vec::Vec;
use hayro::hayro_interpret::TransformExt;
use hayro::hayro_interpret::hayro_syntax::Pdf;
use hayro::hayro_interpret::hayro_syntax::object::{Array, Dict, MaybeRef, Name, Object, ObjectIdentifier, Rect as PdfRect};
use hayro::hayro_interpret::hayro_syntax::page::Page;
use hayro::kurbo::Point;

use crate::text::transform_rect;
use crate::{Link, Target};

const MAX_LINKS: usize = 5_000;
const MAX_ANNOTS_SCAN: usize = 50_000;
const MAX_URI_BYTES: usize = 2_000;
const MAX_NAME_TREE_DEPTH: usize = 32;
const MAX_NAME_TREE_NODES: usize = 4_096;

const ANNOTATION_HIDDEN: u32 = 1 << 1;
const ANNOTATION_NO_VIEW: u32 = 1 << 5;

fn valid_uri(bytes: &[u8]) -> Option<String> {
    if bytes.is_empty() || bytes.len() > MAX_URI_BYTES {
        return None;
    }
    if !bytes.iter().all(|&b| (0x20..=0x7E).contains(&b)) {
        return None;
    }
    let ok = (bytes.len() >= 7 && bytes[..7].eq_ignore_ascii_case(b"http://"))
        || (bytes.len() >= 8 && bytes[..8].eq_ignore_ascii_case(b"https://"))
        || (bytes.len() >= 7 && bytes[..7].eq_ignore_ascii_case(b"mailto:"));
    if !ok {
        return None;
    }
    core::str::from_utf8(bytes).ok().map(ToOwned::to_owned)
}

fn page_id_map(pdf: &Pdf) -> BTreeMap<ObjectIdentifier, usize> {
    let mut map = BTreeMap::new();
    for (idx, page) in pdf.pages().iter().enumerate() {
        if let Some(id) = page.raw().obj_id() {
            map.entry(id).or_insert(idx);
        }
    }
    map
}

fn lookup_name_tree<'a>(
    pdf: &'a Pdf,
    node: &Dict<'a>,
    target: &[u8],
    depth: usize,
    nodes_seen: &mut usize,
    visited: &mut BTreeSet<ObjectIdentifier>,
) -> Option<Object<'a>> {
    if depth >= MAX_NAME_TREE_DEPTH || *nodes_seen >= MAX_NAME_TREE_NODES {
        return None;
    }
    if let Some(id) = node.obj_id() {
        if !visited.insert(id) {
            return None;
        }
    }
    *nodes_seen += 1;

    if let Some(limits) = node.get::<Array<'a>>(b"Limits") {
        let mut it = limits.iter::<hayro::hayro_interpret::hayro_syntax::object::String<'a>>();
        if let (Some(lo), Some(hi)) = (it.next(), it.next()) {
            let lo = lo.as_bytes();
            let hi = hi.as_bytes();
            if lo <= hi && (target < lo || target > hi) {
                return None;
            }
        }
    }

    if let Some(names) = node.get::<Array<'a>>(b"Names") {
        let mut it = names.raw_iter();
        while let (Some(k), Some(v)) = (it.next(), it.next()) {
            let key_bytes = match k {
                MaybeRef::NotRef(Object::String(s)) => Some(s.as_bytes().to_vec()),
                MaybeRef::Ref(r) => pdf
                    .xref()
                    .get::<hayro::hayro_interpret::hayro_syntax::object::String<'a>>(r.into())
                    .map(|s| s.as_bytes().to_vec()),
                _ => None,
            };
            if key_bytes.as_deref() == Some(target) {
                return match v {
                    MaybeRef::NotRef(o) => Some(o),
                    MaybeRef::Ref(r) => pdf.xref().get::<Object<'a>>(r.into()),
                };
            }
        }
    }

    if let Some(kids) = node.get::<Array<'a>>(b"Kids") {
        for item in kids.raw_iter() {
            if *nodes_seen >= MAX_NAME_TREE_NODES {
                return None;
            }
            let kid = match item {
                MaybeRef::Ref(r) => {
                    let id: ObjectIdentifier = r.into();
                    if visited.contains(&id) {
                        continue;
                    }
                    pdf.xref().get::<Dict<'a>>(id)
                }
                MaybeRef::NotRef(Object::Dict(d)) => Some(d),
                _ => None,
            };
            if let Some(kid) = kid {
                if let Some(found) = lookup_name_tree(pdf, &kid, target, depth + 1, nodes_seen, visited) {
                    return Some(found);
                }
            }
        }
    }

    None
}

fn dest_array_from_object<'a>(obj: Object<'a>) -> Option<Array<'a>> {
    match obj {
        Object::Array(arr) => Some(arr),
        Object::Dict(d) => d.get::<Array<'a>>(b"D"),
        _ => None,
    }
}

fn lookup_named_dest<'a>(pdf: &'a Pdf, name: &[u8]) -> Option<Array<'a>> {
    let catalog = pdf.xref().get::<Dict<'a>>(pdf.xref().root_id())?;
    if let Some(dests) = catalog.get::<Dict<'a>>(b"Dests") {
        if let Some(obj) = dests.get::<Object<'a>>(name) {
            if let Some(arr) = dest_array_from_object(obj) {
                return Some(arr);
            }
        }
    }
    if let Some(names) = catalog.get::<Dict<'a>>(b"Names") {
        if let Some(dest_tree) = names.get::<Dict<'a>>(b"Dests") {
            let mut seen = 0usize;
            let mut visited = BTreeSet::new();
            if let Some(obj) = lookup_name_tree(pdf, &dest_tree, name, 0, &mut seen, &mut visited) {
                return dest_array_from_object(obj);
            }
        }
    }
    None
}

fn resolve_dest_array<'a>(pdf: &'a Pdf, dest: &Array<'a>, pages: &BTreeMap<ObjectIdentifier, usize>) -> Option<Target> {
    let mut it = dest.raw_iter();
    let first = it.next()?;
    let page_idx = match first {
        MaybeRef::Ref(r) => *pages.get(&r.into())?,
        MaybeRef::NotRef(Object::Number(n)) => {
            let i = n.as_i64();
            if i < 0 {
                return None;
            }
            let idx = usize::try_from(i).ok()?;
            if idx >= pdf.pages().len() {
                return None;
            }
            idx
        }
        _ => return None,
    };

    let fit = match it.next() {
        Some(MaybeRef::NotRef(Object::Name(n))) => Some(n),
        Some(MaybeRef::Ref(r)) => pdf.xref().get::<Name<'a>>(r.into()),
        _ => None,
    };

    let raw_top = match fit.as_deref() {
        Some(b"XYZ") => {
            let _left = it.next();
            match it.next() {
                Some(MaybeRef::NotRef(Object::Number(n))) => Some(n.as_f64()),
                Some(MaybeRef::Ref(r)) => pdf
                    .xref()
                    .get::<hayro::hayro_interpret::hayro_syntax::object::Number>(r.into())
                    .map(|n| n.as_f64()),
                _ => None,
            }
        }
        Some(b"FitH" | b"FitBH") => match it.next() {
            Some(MaybeRef::NotRef(Object::Number(n))) => Some(n.as_f64()),
            Some(MaybeRef::Ref(r)) => pdf
                .xref()
                .get::<hayro::hayro_interpret::hayro_syntax::object::Number>(r.into())
                .map(|n| n.as_f64()),
            _ => None,
        },
        _ => None,
    };

    let y = raw_top.and_then(|top| {
        if !top.is_finite() {
            return None;
        }
        let target_page = pdf.pages().get(page_idx)?;
        let crop = target_page.intersected_crop_box();
        let (_, ph) = target_page.render_dimensions();
        let pt = target_page.initial_transform(true).to_kurbo() * Point::new((crop.x0 + crop.x1) * 0.5, top);
        if !pt.y.is_finite() {
            return None;
        }
        Some((pt.y as f32).clamp(0.0, ph.max(0.0)))
    });

    Some(Target::Page { page: page_idx, y })
}

fn resolve_dest<'a>(pdf: &'a Pdf, obj: Object<'a>, pages: &BTreeMap<ObjectIdentifier, usize>) -> Option<Target> {
    match obj {
        Object::Array(arr) => resolve_dest_array(pdf, &arr, pages),
        Object::Name(name) => {
            let arr = lookup_named_dest(pdf, name.as_ref())?;
            resolve_dest_array(pdf, &arr, pages)
        }
        Object::String(s) => {
            let arr = lookup_named_dest(pdf, s.as_bytes())?;
            resolve_dest_array(pdf, &arr, pages)
        }
        _ => None,
    }
}

pub(crate) fn extract_links<'a>(pdf: &'a Pdf, page: &Page<'a>) -> Vec<Link> {
    let mut out = Vec::new();
    let Some(annots) = page.raw().get::<Array<'_>>(b"Annots") else {
        return out;
    };
    let transform = page.initial_transform(true).to_kurbo();
    let mut pages_cache: Option<BTreeMap<ObjectIdentifier, usize>> = None;

    for annot in annots.filter_iter::<Dict<'_>>().take(MAX_ANNOTS_SCAN) {
        if out.len() >= MAX_LINKS {
            break;
        }
        if annot.get::<Name<'_>>(b"Subtype").as_deref() != Some(b"Link") {
            continue;
        }
        let flags = annot.get::<u32>(b"F").unwrap_or(0);
        if flags & (ANNOTATION_HIDDEN | ANNOTATION_NO_VIEW) != 0 {
            continue;
        }
        let Some(rect) = annot.get::<PdfRect>(b"Rect") else {
            continue;
        };
        let Some(place) = transform_rect(rect, transform) else {
            continue;
        };

        let target = if let Some(action) = annot.get::<Dict<'_>>(b"A") {
            match action.get::<Name<'_>>(b"S").as_deref() {
                Some(b"URI") => action
                    .get::<hayro::hayro_interpret::hayro_syntax::object::String<'_>>(b"URI")
                    .and_then(|s| valid_uri(s.as_bytes()))
                    .map(Target::Web),
                Some(b"GoTo") => action.get::<Object<'_>>(b"D").and_then(|d| {
                    let map = pages_cache.get_or_insert_with(|| page_id_map(pdf));
                    resolve_dest(pdf, d, map)
                }),
                _ => None,
            }
        } else if let Some(dest) = annot.get::<Object<'_>>(b"Dest") {
            let map = pages_cache.get_or_insert_with(|| page_id_map(pdf));
            resolve_dest(pdf, dest, map)
        } else {
            None
        };

        if let Some(to) = target {
            out.push(Link { place, to });
        }
    }
    out
}
