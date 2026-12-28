//! How VayraOS divides a drive of a PC, and how it keeps two copies of itself there. The
//! loader starts the newer copy that works, so a bad update cannot lock anyone out.

use alloc::vec::Vec;

use crate::crc::crc32;
use crate::gpt::{self, Id, Partition};

/// Sectors in one MiB.
pub const MIB: u64 = 2048;
/// A copy of the system begins with a page about it.
pub const HEAD: usize = 4096;
const MAGIC: [u8; 8] = *b"VAYRASYS";
/// Attempts with a new copy until the old one is used again.
pub const TRIES: u32 = 3;

const START_MIB: u64 = 64;
const SYSTEM_MIB: u64 = 256;
/// Smaller drives are not worth it.
pub const LEAST_MIB: u64 = 1024;

/// What the page before a copy says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Copy {
    /// Of the drive, as in the options of the loader: another drive may have copies, too.
    pub drive: Id,
    /// The higher, the newer.
    pub number: u64,
    pub len: u64,
    pub sum: u32,
    /// How often it may still be tried; does not matter once it has worked.
    pub tries: u32,
    pub works: bool,
}

impl Copy {
    pub fn new(drive: Id, number: u64, system: &[u8]) -> Self {
        Self { drive, number, len: system.len() as u64, sum: crc32(system), tries: TRIES, works: false }
    }

    pub fn encode(&self) -> [u8; HEAD] {
        let mut page = [0; HEAD];
        page[..8].copy_from_slice(&MAGIC);
        page[8..24].copy_from_slice(&self.drive);
        page[24..32].copy_from_slice(&self.number.to_le_bytes());
        page[32..40].copy_from_slice(&self.len.to_le_bytes());
        page[40..44].copy_from_slice(&self.sum.to_le_bytes());
        page[44..48].copy_from_slice(&self.tries.to_le_bytes());
        page[48..52].copy_from_slice(&(self.works as u32).to_le_bytes());
        let sum = crc32(&page[..HEAD - 4]);
        page[HEAD - 4..].copy_from_slice(&sum.to_le_bytes());
        page
    }

    pub fn decode(page: &[u8]) -> Option<Self> {
        let page: &[u8; HEAD] = page.get(..HEAD)?.try_into().ok()?;
        let long = |at: usize| u64::from_le_bytes(page[at..at + 8].try_into().expect("8 bytes"));
        let short = |at: usize| u32::from_le_bytes(page[at..at + 4].try_into().expect("4 bytes"));
        if page[..8] != MAGIC || short(HEAD - 4) != crc32(&page[..HEAD - 4]) {
            return None;
        }
        Some(Self {
            drive: page[8..24].try_into().expect("16 bytes"),
            number: long(24),
            len: long(32),
            sum: short(40),
            tries: short(44),
            works: short(48) == 1,
        })
    }

    pub fn is(&self, system: &[u8]) -> bool {
        self.len == system.len() as u64 && self.sum == crc32(system)
    }
}

/// The order in which to try copies: the newest first, but those that never worked and have
/// no more tries last.
pub fn order(copies: &[Copy]) -> Vec<usize> {
    let mut all: Vec<usize> = (0..copies.len()).collect();
    all.sort_by_key(|i| {
        let c = &copies[*i];
        core::cmp::Reverse((c.works || c.tries > 0, c.number, c.works))
    });
    all
}

/// The parts of a drive with `sectors` sectors: start, both copies, files. `None` if it is
/// too small. `random`: a different number for each part.
pub fn divide(sectors: u64, random: [Id; 4]) -> Option<[Partition; 4]> {
    if sectors < LEAST_MIB * MIB {
        return None;
    }
    let files = START_MIB + 2 * SYSTEM_MIB + 1;
    // The list of partitions is at the end, too.
    let end = (sectors - gpt::HEAD) / MIB;
    let parts = [
        (gpt::BOOT, 1, START_MIB, "VayraOS start"),
        (gpt::SYSTEM, 1 + START_MIB, SYSTEM_MIB, "VayraOS A"),
        (gpt::SYSTEM, 1 + START_MIB + SYSTEM_MIB, SYSTEM_MIB, "VayraOS B"),
        (gpt::FILES, files, end - files, "VayraOS files"),
    ];
    let mut random = random.into_iter();
    Some(parts.map(|(kind, first, len, name)| Partition {
        kind,
        unique: random.next().unwrap_or_default(),
        first: first * MIB,
        last: (first + len) * MIB - 1,
        name,
    }))
}

/// For the options of the loader.
pub fn drive_option(id: &Id) -> alloc::string::String {
    let hex = |b: &u8| [b >> 4, b & 15].map(|d| char::from_digit(d as u32, 16).unwrap_or('0'));
    id.iter().flat_map(hex).collect()
}

pub const PACKAGE_MAGIC: [u8; 8] = *b"VAYRAPKG";

/// What the loader hands over for an installation: this page, itself, and the system.
/// Returns where each of the two begins and ends.
pub fn package(data: &[u8]) -> Option<[core::ops::Range<usize>; 2]> {
    let long = |at: usize| Some(u64::from_le_bytes(data.get(at..at + 8)?.try_into().ok()?) as usize);
    if data.get(..8)? != PACKAGE_MAGIC {
        return None;
    }
    let loader = HEAD..HEAD.checked_add(long(8)?)?;
    let system = loader.end.checked_next_multiple_of(HEAD)?;
    let system = system..system.checked_add(long(16)?)?;
    (system.end <= data.len() && !loader.is_empty() && !system.is_empty()).then_some([loader, system])
}

pub fn package_head(loader: usize, system: usize) -> [u8; 24] {
    let mut head = [0; 24];
    head[..8].copy_from_slice(&PACKAGE_MAGIC);
    head[8..16].copy_from_slice(&(loader as u64).to_le_bytes());
    head[16..].copy_from_slice(&(system as u64).to_le_bytes());
    head
}

#[cfg(test)]
mod tests {
    use super::*;

    fn copy(number: u64, tries: u32, works: bool) -> Copy {
        Copy { drive: [1; 16], number, len: 3, sum: crc32(b"abc"), tries, works }
    }

    #[test]
    fn copies_are_described() {
        let c = copy(7, 2, true);
        let page = c.encode();
        assert_eq!(Copy::decode(&page), Some(c));
        assert!(c.is(b"abc") && !c.is(b"abd") && !c.is(b"ab"));
        for i in [0, 9, 30, 48, 2000, HEAD - 1] {
            let mut bad = page;
            bad[i] ^= 1;
            assert_eq!(Copy::decode(&bad), None);
        }
        assert_eq!(Copy::decode(&page[..100]), None);
    }

    #[test]
    fn the_newest_that_may_work_is_first() {
        assert_eq!(order(&[copy(1, 0, true), copy(2, 3, false)]), [1, 0]);
        // The new one has failed too often.
        assert_eq!(order(&[copy(1, 0, true), copy(2, 0, false)]), [0, 1]);
        assert_eq!(order(&[copy(1, 3, false), copy(1, 3, true)]), [1, 0]);
        assert_eq!(order(&[]), []);
    }

    #[test]
    fn a_drive_is_divided() {
        assert!(divide(LEAST_MIB * MIB - 1, [[0; 16]; 4]).is_none());
        for sectors in [LEAST_MIB * MIB, 976_773_168, u32::MAX as u64 * 9 + 5] {
            let parts = divide(sectors, [[1; 16], [2; 16], [3; 16], [4; 16]]).unwrap();
            assert!(parts[0].first >= gpt::HEAD && parts[3].last < sectors - gpt::LIST - 1);
            assert!(parts.windows(2).all(|p| p[0].last + 1 == p[1].first && p[1].first % MIB == 0));
            assert!(sectors - parts[3].last < 2 * MIB + gpt::HEAD);
            assert_ne!(parts[1].unique, parts[2].unique);
        }
    }

    #[test]
    fn packages() {
        let mut p = package_head(5, 9).to_vec();
        p.resize(2 * HEAD + 9, 0);
        assert_eq!(package(&p), Some([HEAD..HEAD + 5, 2 * HEAD..2 * HEAD + 9]));
        p.pop();
        assert_eq!(package(&p), None);
        let huge = [&package_head(usize::MAX, usize::MAX)[..], &[0; 9000]].concat();
        assert_eq!(package(&huge), None);
    }
}
