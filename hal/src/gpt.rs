//! How a drive of a PC is divided (GPT). Reads and makes the list of partitions; everything
//! on a drive may be wrong, so nothing is believed that does not add up.

use alloc::vec;
use alloc::vec::Vec;

use crate::crc::crc32;

pub const SECTOR: usize = 512;
const ENTRY: usize = 128;
const ENTRIES: usize = 128;
/// Sectors for the list.
pub const LIST: u64 = (ENTRIES * ENTRY / SECTOR) as u64;
/// Sectors at the start that belong to the list, and one less at the end.
pub const HEAD: u64 = 2 + LIST;

pub type Id = [u8; 16];

const fn id(a: u32, b: u16, c: u16, d: [u8; 8]) -> Id {
    let (a, b, c) = (a.to_le_bytes(), b.to_le_bytes(), c.to_le_bytes());
    [a[0], a[1], a[2], a[3], b[0], b[1], c[0], c[1], d[0], d[1], d[2], d[3], d[4], d[5], d[6], d[7]]
}

/// What the firmware starts from ("EFI system partition").
pub const BOOT: Id = id(0xC12A_7328, 0xF81F, 0x11D2, [0xBA, 0x4B, 0x00, 0xA0, 0xC9, 0x3E, 0xC9, 0x3B]);
/// What other systems use for their files: Windows (two), Linux and macOS.
const OTHERS: [(Id, &str); 4] = [
    (id(0xEBD0_A0A2, 0xB9E5, 0x4433, [0x87, 0xC0, 0x68, 0xB6, 0xB7, 0x26, 0x99, 0xC7]), "Windows"),
    (id(0xE3C9_E316, 0x0B5C, 0x4DB8, [0x81, 0x7D, 0xF9, 0x2D, 0xF0, 0x02, 0x15, 0xAE]), "Windows"),
    (id(0x0FC6_3DAF, 0x8483, 0x4772, [0x8E, 0x79, 0x3D, 0x69, 0xD8, 0x47, 0x7D, 0xE4]), "Linux"),
    (id(0x7C34_57EF, 0x0000, 0x11AA, [0xAA, 0x11, 0x00, 0x30, 0x65, 0x43, 0xEC, 0xAC]), "macOS"),
];
/// The encrypted files of VayraOS. No other system uses this number.
pub const FILES: Id = id(0x5641_5952, 0x414F, 0x4653, [0x8A, 0x01, 0x6C, 0x1D, 0x5B, 0x0E, 0x93, 0x27]);

/// A copy of VayraOS itself (see `crate::system`).
pub const SYSTEM: Id = id(0x5641_5952, 0x414F, 0x5359, [0x9C, 0x41, 0x2E, 0x77, 0x0D, 0x18, 0xB6, 0x52]);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Partition {
    pub kind: Id,
    pub unique: Id,
    pub first: u64,
    /// Belongs to it.
    pub last: u64,
    pub name: &'static str,
}

/// Whose files the partitions hold, for people. `None` if nobody knows.
pub fn owner(parts: &[Partition]) -> Option<&'static str> {
    if parts.iter().any(|p| p.kind == FILES) {
        return Some("VayraOS");
    }
    parts.iter().find_map(|p| OTHERS.iter().find(|o| o.0 == p.kind)).map(|o| o.1)
}

fn number(data: &[u8], at: usize, len: usize) -> u64 {
    data[at..at + len].iter().rev().fold(0, |n, b| n << 8 | *b as u64)
}

/// The partitions on a drive with `sectors` sectors. `read` fills a buffer from a sector on.
/// `None` if there is no list, or a damaged one.
pub fn read(sectors: u64, mut read: impl FnMut(u64, &mut [u8]) -> bool) -> Option<Vec<Partition>> {
    let mut from = |place: u64| {
        let mut head = vec![0; SECTOR];
        if !read(place, &mut head) || head[..8] != *b"EFI PART" {
            return None;
        }
        let len = number(&head, 12, 4) as usize;
        let sum = number(&head, 16, 4);
        if !(92..=SECTOR).contains(&len) || number(&head, 24, 8) != place {
            return None;
        }
        head[16..20].fill(0);
        let (at, count, size) = (number(&head, 72, 8), number(&head, 80, 4) as usize, number(&head, 84, 4) as usize);
        let fits = (1..=1024).contains(&count) && size == ENTRY && at < sectors;
        if crc32(&head[..len]) as u64 != sum || !fits {
            return None;
        }
        let mut list = vec![0; (count * ENTRY).next_multiple_of(SECTOR)];
        for (i, part) in list.chunks_mut(SECTOR).enumerate() {
            if !read(at + i as u64, part) {
                return None;
            }
        }
        list.truncate(count * ENTRY);
        (crc32(&list) as u64 == number(&head, 88, 4)).then_some(list)
    };
    // The drive has the list twice.
    let list = from(1).or_else(|| from(sectors.checked_sub(1)?))?;
    let all = list.chunks_exact(ENTRY).filter(|e| e[..16] != [0; 16]).map(|e| Partition {
        kind: e[..16].try_into().expect("16 bytes"),
        unique: e[16..32].try_into().expect("16 bytes"),
        first: number(e, 32, 8),
        last: number(e, 40, 8),
        name: "",
    });
    Some(all.filter(|p| p.first >= 2 && p.first <= p.last && p.last < sectors).collect())
}

/// The sectors that divide a drive: those for its start, and those for its end, which begin
/// at the returned sector.
pub fn write(sectors: u64, drive: Id, parts: &[Partition]) -> (Vec<u8>, u64, Vec<u8>) {
    let mut list = vec![0u8; ENTRIES * ENTRY];
    for (e, p) in list.chunks_exact_mut(ENTRY).zip(parts) {
        e[..16].copy_from_slice(&p.kind);
        e[16..32].copy_from_slice(&p.unique);
        e[32..40].copy_from_slice(&p.first.to_le_bytes());
        e[40..48].copy_from_slice(&p.last.to_le_bytes());
        for (at, unit) in e[56..].chunks_exact_mut(2).zip(p.name.encode_utf16()) {
            at.copy_from_slice(&unit.to_le_bytes());
        }
    }
    let end = sectors - 1 - LIST;
    let head = |here: u64, other: u64, list_at: u64| {
        let mut h = vec![0u8; SECTOR];
        h[..8].copy_from_slice(b"EFI PART");
        h[8..16].copy_from_slice(&[0, 0, 1, 0, 92, 0, 0, 0]);
        for (at, value) in [(24, here), (32, other), (40, HEAD), (48, end - 1), (72, list_at)] {
            h[at..at + 8].copy_from_slice(&value.to_le_bytes());
        }
        h[56..72].copy_from_slice(&drive);
        h[80..84].copy_from_slice(&(ENTRIES as u32).to_le_bytes());
        h[84..88].copy_from_slice(&(ENTRY as u32).to_le_bytes());
        h[88..92].copy_from_slice(&crc32(&list).to_le_bytes());
        let sum = crc32(&h[..92]);
        h[16..20].copy_from_slice(&sum.to_le_bytes());
        h
    };
    // Tells older systems that the drive is not empty.
    let mut old = vec![0u8; SECTOR];
    old[446..462].copy_from_slice(&[0, 0, 2, 0, 0xEE, 0xFF, 0xFF, 0xFF, 1, 0, 0, 0, 0, 0, 0, 0]);
    old[458..462].copy_from_slice(&u32::try_from(sectors - 1).unwrap_or(u32::MAX).to_le_bytes());
    old[510..].copy_from_slice(&[0x55, 0xAA]);
    let start = [&old[..], &head(1, sectors - 1, 2), &list].concat();
    let last = [&list[..], &head(sectors - 1, 1, end)].concat();
    (start, end, last)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECTORS: u64 = 10_000;

    fn drive() -> (Vec<u8>, Vec<Partition>) {
        let part = |kind, first, last| Partition { kind, unique: [first as u8; 16], first, last, name: "" };
        let parts = vec![part(BOOT, 2048, 4095), part(FILES, 4096, 9000)];
        let (start, at, end) = write(SECTORS, [7; 16], &parts);
        let mut all = vec![0; SECTORS as usize * SECTOR];
        assert_eq!(start.len(), HEAD as usize * SECTOR);
        all[..start.len()].copy_from_slice(&start);
        all[at as usize * SECTOR..].copy_from_slice(&end);
        (all, parts)
    }

    fn look(all: &[u8]) -> Option<Vec<Partition>> {
        read(SECTORS, |at, out| {
            all.get(at as usize * SECTOR..).and_then(|a| a.get(..out.len())).map(|a| out.copy_from_slice(a)).is_some()
        })
    }

    #[test]
    fn what_is_written_can_be_read() {
        let (mut all, parts) = drive();
        assert_eq!(look(&all).as_ref(), Some(&parts));
        // The start is lost: the copy at the end counts.
        all[..4096].fill(0);
        assert_eq!(look(&all).as_ref(), Some(&parts));
        let end = all.len() - 512;
        all[end..].fill(0);
        assert_eq!(look(&all), None);
    }

    #[test]
    fn damage_is_noticed() {
        let (good, parts) = drive();
        for i in (512..512 + 92).chain(1024..1280) {
            let mut bad = good.clone();
            bad[i] ^= 0x41;
            // Found out, and read from the copy.
            assert_eq!(look(&bad).as_ref(), Some(&parts), "{i}");
        }
    }
}
