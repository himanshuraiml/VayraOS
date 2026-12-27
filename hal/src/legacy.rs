//! Reads the note and theme that VayraOS saved on its old "desktop state" disk before it
//! had a filesystem. Such disks are never written any more.

use crate::crc::crc32;

pub const SECTOR: usize = 512;
const CRC_AT: usize = 508;

pub fn is_state(sector: &[u8]) -> bool {
    sector.starts_with(b"VYR1") || sector.starts_with(b"VYR2")
}

/// The save number, if the sector holds an undamaged state.
fn number(s: &[u8; SECTOR]) -> Option<u64> {
    let intact = s.starts_with(b"VYR2") && s[CRC_AT..] == crc32(&s[..CRC_AT]).to_le_bytes();
    (intact || s.starts_with(b"VYR1")).then(|| u64::from_le_bytes(s[4..12].try_into().unwrap()))
}

/// The newer of the two copies.
pub fn newest<'a>(a: &'a [u8; SECTOR], b: &'a [u8; SECTOR]) -> Option<&'a [u8; SECTOR]> {
    [a, b].into_iter().filter(|s| number(s).is_some()).max_by_key(|s| number(s))
}

/// `(theme index, note)`
pub fn decode(s: &[u8; SECTOR]) -> (u8, &[u8]) {
    let len = u16::from_le_bytes([s[14], s[15]]).min(160) as usize;
    (s[12], &s[16..16 + len])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_the_newest_undamaged_copy() {
        let make = |n: u64, note: &[u8]| {
            let mut s = [0; SECTOR];
            s[..4].copy_from_slice(b"VYR2");
            s[4..12].copy_from_slice(&n.to_le_bytes());
            s[12] = 2;
            s[14] = note.len() as u8;
            s[16..16 + note.len()].copy_from_slice(note);
            let crc = crc32(&s[..CRC_AT]);
            s[CRC_AT..].copy_from_slice(&crc.to_le_bytes());
            s
        };
        let (a, mut b) = (make(4, b"old"), make(5, b"new"));
        assert_eq!(decode(newest(&a, &b).unwrap()), (2, &b"new"[..]));
        b[20] ^= 1;
        assert_eq!(decode(newest(&a, &b).unwrap()).1, b"old");
        assert!(newest(&[0; SECTOR], &b).is_none() && is_state(&b));
    }
}
