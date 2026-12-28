//! Makes a FAT32 file system with some files in it: the only kind that every UEFI firmware
//! can start from. Only makes new ones; names must fit the old rule of 8 and 3 letters.

use alloc::vec;
use alloc::vec::Vec;

const SECTOR: usize = 512;
const RESERVED: u64 = 32;
const ROOT: u32 = 2;
const END: u32 = 0x0FFF_FFFF;
/// With fewer clusters it would count as FAT16.
const MIN_CLUSTERS: u64 = 65_525;
const ENTRY: usize = 32;
const FOLDER: u8 = 0x10;
const ARCHIVE: u8 = 0x20;

pub struct File<'a> {
    /// Such as `EFI/BOOT/BOOTX64.EFI`.
    pub path: &'a str,
    pub data: &'a [u8],
}

struct Node<'a> {
    parent: usize,
    name: [u8; 11],
    data: Option<&'a [u8]>,
    first: u32,
    clusters: u32,
}

fn short_name(name: &str) -> Option<[u8; 11]> {
    let (base, end) = name.split_once('.').unwrap_or((name, ""));
    let fine = |s: &str, max| s.len() <= max && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
    if base.is_empty() || !fine(base, 8) || !fine(end, 3) {
        return None;
    }
    let mut out = [b' '; 11];
    out[..base.len()].copy_from_slice(base.as_bytes());
    out[8..8 + end.len()].copy_from_slice(end.as_bytes());
    out.make_ascii_uppercase();
    Some(out)
}

/// Why it could not be made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Problem {
    Name,
    TooSmall,
    /// `write` said `false`.
    Write,
}

/// Makes one on `sectors` sectors, which on the drive follow `before` others. `write` puts
/// whole sectors at a place; what it is not called for may hold anything.
pub fn format(
    sectors: u64,
    before: u64,
    serial: u32,
    files: &[File],
    mut write: impl FnMut(u64, &[u8]) -> bool,
) -> Result<(), Problem> {
    let mut nodes = vec![Node { parent: 0, name: [0; 11], data: None, first: ROOT, clusters: 0 }];
    for f in files {
        let mut at = 0;
        let mut parts = f.path.split('/').peekable();
        while let Some(part) = parts.next() {
            let name = short_name(part).ok_or(Problem::Name)?;
            let data = if parts.peek().is_none() { Some(f.data) } else { None };
            let there = nodes.iter().skip(1).position(|n| n.parent == at && n.name == name).map(|i| i + 1);
            at = match there {
                Some(i) if data.is_none() && nodes[i].data.is_none() => i,
                Some(_) => return Err(Problem::Name),
                None => {
                    nodes.push(Node { parent: at, name, data, first: 0, clusters: 0 });
                    nodes.len() - 1
                }
            };
        }
    }

    // As large as possible, but with enough of them.
    let space = u32::try_from(sectors).map_err(|_| Problem::TooSmall)? as u64;
    let layout = |per_cluster: u64| {
        let table = ((space / per_cluster + 2) * 4).div_ceil(SECTOR as u64);
        let data_at = RESERVED + 2 * table;
        (per_cluster, table, data_at, space.saturating_sub(data_at) / per_cluster)
    };
    let (per_cluster, table, data_at, clusters) =
        [64, 32, 16, 8, 4, 2, 1].map(layout).into_iter().find(|l| l.3 >= MIN_CLUSTERS).ok_or(Problem::TooSmall)?;
    let size = per_cluster as usize * SECTOR;

    let mut next = ROOT;
    for i in 0..nodes.len() {
        let bytes = match nodes[i].data {
            Some(data) => data.len(),
            // One entry for the name of the drive, or two for `.` and `..`.
            None => (nodes.iter().skip(1).filter(|n| n.parent == i).count() + 2) * ENTRY,
        };
        nodes[i].clusters = bytes.div_ceil(size) as u32;
        nodes[i].first = if bytes == 0 { 0 } else { next };
        next += nodes[i].clusters;
    }
    if next as u64 > clusters + 2 {
        return Err(Problem::TooSmall);
    }
    let mut put = |at: u64, data: &[u8]| if write(at, data) { Ok(()) } else { Err(Problem::Write) };

    // Which cluster follows which: each file is in one piece.
    let mut start = vec![0x0FFF_FFF8, END];
    for n in &nodes {
        for i in 0..n.clusters {
            start.push(if i + 1 == n.clusters { END } else { n.first + i + 1 });
        }
    }
    let mut chain: Vec<u8> = start.iter().flat_map(|n| n.to_le_bytes()).collect();
    chain.resize(chain.len().next_multiple_of(SECTOR), 0);
    let empty = vec![0u8; 64 * SECTOR];
    for copy in 0..2 {
        let from = RESERVED + copy * table;
        put(from, &chain)?;
        let mut at = from + (chain.len() / SECTOR) as u64;
        while at < from + table {
            let n = (from + table - at).min(64);
            put(at, &empty[..n as usize * SECTOR])?;
            at += n;
        }
    }

    let place = |cluster: u32| data_at + (cluster - ROOT) as u64 * per_cluster;
    for (i, n) in nodes.iter().enumerate() {
        let made;
        let data = match n.data {
            Some(data) => data,
            None => {
                made = folder(&nodes, i);
                &made
            }
        };
        let whole = data.len() / SECTOR * SECTOR;
        if n.clusters == 0 {
            continue;
        }
        if whole > 0 {
            put(place(n.first), &data[..whole])?;
        }
        let mut rest = data[whole..].to_vec();
        rest.resize(n.clusters as usize * size - whole, 0);
        if !rest.is_empty() {
            put(place(n.first) + (whole / SECTOR) as u64, &rest)?;
        }
    }

    // Last, so that a half-made one is not taken for a whole one.
    let mut info = vec![0u8; SECTOR];
    info[..4].copy_from_slice(b"RRaA");
    info[484..488].copy_from_slice(b"rrAa");
    info[488..492].copy_from_slice(&((clusters + 2) as u32 - next).to_le_bytes());
    info[492..496].copy_from_slice(&next.to_le_bytes());
    info[510..].copy_from_slice(&[0x55, 0xAA]);
    let mut b = vec![0u8; SECTOR];
    b[..11].copy_from_slice(b"\xEB\x58\x90VayraOS ");
    b[11..13].copy_from_slice(&(SECTOR as u16).to_le_bytes());
    b[13] = per_cluster as u8;
    b[14] = RESERVED as u8;
    b[16] = 2;
    b[21] = 0xF8;
    b[24] = 63;
    b[26] = 255;
    b[28..32].copy_from_slice(&(before as u32).to_le_bytes());
    b[32..36].copy_from_slice(&(space as u32).to_le_bytes());
    b[36..40].copy_from_slice(&(table as u32).to_le_bytes());
    b[44] = ROOT as u8;
    b[48] = 1;
    b[50] = 6;
    b[64] = 0x80;
    b[66] = 0x29;
    b[67..71].copy_from_slice(&serial.to_le_bytes());
    b[71..90].copy_from_slice(b"VAYRASTART FAT32   ");
    b[510..].copy_from_slice(&[0x55, 0xAA]);
    let rest = vec![0u8; SECTOR];
    for at in [2, 3, 4, 5, 8] {
        put(at, &rest)?;
    }
    put(6, &b)?;
    put(7, &info)?;
    put(1, &info)?;
    put(0, &b)
}

fn folder(nodes: &[Node], i: usize) -> Vec<u8> {
    let mut out = Vec::new();
    let mut add = |name: &[u8; 11], kind: u8, first: u32, len: usize| {
        let mut e = [0u8; ENTRY];
        e[..11].copy_from_slice(name);
        e[11] = kind;
        // 1 January 2026.
        for at in [16, 18, 24] {
            e[at..at + 2].copy_from_slice(&((46u16 << 9) | 1 << 5 | 1).to_le_bytes());
        }
        e[20..22].copy_from_slice(&((first >> 16) as u16).to_le_bytes());
        e[26..28].copy_from_slice(&(first as u16).to_le_bytes());
        e[28..].copy_from_slice(&(len as u32).to_le_bytes());
        out.extend(e);
    };
    if i == 0 {
        add(b"VAYRASTART ", 0x08, 0, 0);
    } else {
        add(b".          ", FOLDER, nodes[i].first, 0);
        // The root is written as 0 here.
        let up = nodes[i].parent;
        add(b"..         ", FOLDER, if up == 0 { 0 } else { nodes[up].first }, 0);
    }
    for n in nodes.iter().skip(1).filter(|n| n.parent == i) {
        match n.data {
            Some(data) => add(&n.name, ARCHIVE, n.first, data.len()),
            None => add(&n.name, FOLDER, n.first, 0),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECTORS: u64 = 100_000;

    /// What a firmware does to read a file.
    fn read(disk: &[u8], path: &str) -> Option<Vec<u8>> {
        let n = |at: usize, len: usize| disk[at..at + len].iter().rev().fold(0usize, |n, b| n << 8 | *b as usize);
        let (per, table) = (n(13, 1), n(36, 4));
        let data = RESERVED as usize + 2 * table;
        let load = |mut c: usize| {
            let mut all = Vec::new();
            while (2..0x0FFF_FFF8).contains(&c) {
                let at = (data + (c - 2) * per) * SECTOR;
                all.extend(&disk[at..at + per * SECTOR]);
                assert_eq!(n(RESERVED as usize * SECTOR + c * 4, 4), n((RESERVED as usize + table) * SECTOR + c * 4, 4));
                c = n(RESERVED as usize * SECTOR + c * 4, 4);
            }
            all
        };
        let mut now = load(n(44, 4));
        for part in path.split('/') {
            let name = short_name(part)?;
            let e = now.chunks_exact(ENTRY).find(|e| e[..11] == name)?;
            let first = (e[20] as usize) << 16 | (e[21] as usize) << 24 | e[26] as usize | (e[27] as usize) << 8;
            let len = u32::from_le_bytes(e[28..].try_into().unwrap()) as usize;
            let is_folder = e[11] == FOLDER;
            now = load(first);
            if !is_folder {
                now.truncate(len);
            }
        }
        Some(now)
    }

    #[test]
    fn files_are_where_a_firmware_looks() {
        let big: Vec<u8> = (0..1_000_001u32).map(|i| (i * 7) as u8).collect();
        let files = [
            File { path: "EFI/BOOT/BOOTX64.EFI", data: b"start" },
            File { path: "EFI/BOOT/empty", data: b"" },
            File { path: "VayraOS/kernel", data: &big },
            File { path: "EFI/one", data: &big[..1024] },
        ];
        let mut disk = vec![0xEEu8; SECTORS as usize * SECTOR];
        let done = format(SECTORS, 2048, 1, &files, |at, data| {
            let at = at as usize * SECTOR;
            assert_eq!(data.len() % SECTOR, 0);
            disk[at..at + data.len()].copy_from_slice(data);
            true
        });
        assert_eq!(done, Ok(()));
        for f in &files {
            assert!(read(&disk, f.path).as_deref() == Some(f.data), "{}", f.path);
        }
        assert_eq!(read(&disk, "EFI/two"), None);
    }

    #[test]
    fn what_does_not_fit_is_refused() {
        let make = |sectors, path, len| format(sectors, 0, 1, &[File { path, data: &vec![0; len] }], |_, _| true);
        assert_eq!(make(60_000, "a", 1), Err(Problem::TooSmall));
        assert_eq!(make(SECTORS, "a", SECTORS as usize * SECTOR), Err(Problem::TooSmall));
        assert_eq!(make(SECTORS, "much-too-long", 1), Err(Problem::Name));
        assert_eq!(make(u64::MAX, "a", 1), Err(Problem::TooSmall));
        assert_eq!(make(SECTORS, "a", 1), Ok(()));
    }
}
