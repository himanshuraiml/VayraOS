//! What the UEFI loader (`loader/`) tells the kernel of a PC.

pub const MAGIC: u64 = 0x534F_6172_7961_5601;
pub const MAX_REGIONS: usize = 256;
pub const MAX_OPTIONS: usize = 1024;

/// Memory that is free once the loader has ended.
pub const USABLE: u32 = 0;
/// Memory with tables or code of the firmware: may be read, and must stay as it is.
pub const FIRMWARE: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(C)]
pub struct Region {
    pub start: u64,
    pub end: u64,
    pub kind: u32,
    pub reserved: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[repr(C)]
pub struct Screen {
    /// 0 if there is none.
    pub address: u64,
    pub width: u32,
    pub height: u32,
    /// Pixels from one line to the next.
    pub stride: u32,
    /// Red is the lowest byte of a pixel instead of the third.
    pub red_first: u32,
}

#[repr(C)]
pub struct BootInfo {
    pub magic: u64,
    /// The kernel with everything that belongs to it, this structure included.
    pub kernel: (u64, u64),
    /// Where the ACPI tables begin; 0 if there are none.
    pub acpi: u64,
    /// A free page below 1 MiB, where the other CPUs can start.
    pub low_page: u64,
    pub screen: Screen,
    /// Random bytes of the firmware, if it has any.
    pub seed: [u8; 32],
    pub has_seed: u32,
    pub region_count: u32,
    /// In order, without overlaps.
    pub regions: [Region; MAX_REGIONS],
    pub options_len: u64,
    pub options: [u8; MAX_OPTIONS],
    /// Where the files for an installation are (see [`crate::system::package`]), if the
    /// computer was started from a USB stick.
    pub package: (u64, u64),
    /// Which copy of the system on the drive this is, from 1 on; 0 if it is none.
    pub copy: u32,
    /// Low and high halves of the running copy's first sector on the drive, or 0 if unknown.
    pub copy_first: [u32; 2],
    /// Zeros. A loader may be older than the kernel, so new things can only go here.
    pub more: [u32; 59],
}

impl BootInfo {
    pub fn regions(&self) -> &[Region] {
        &self.regions[..(self.region_count as usize).min(MAX_REGIONS)]
    }

    pub fn options(&self) -> &str {
        let len = (self.options_len as usize).min(MAX_OPTIONS);
        core::str::from_utf8(&self.options[..len]).unwrap_or("").trim()
    }

    /// First sector on the drive of the running system copy, or 0 if unknown.
    pub fn copy_first(&self) -> u64 {
        self.copy_first[0] as u64 | (self.copy_first[1] as u64) << 32
    }
}

/// Adds a region to those in `all[..count]`, which are in order; joins neighbours of the
/// same kind. Overlaps go to the one that was there. Returns the new count.
pub fn add_region(all: &mut [Region], count: usize, new: Region) -> usize {
    if new.start >= new.end {
        return count;
    }
    let at = all[..count].iter().position(|r| r.start >= new.start).unwrap_or(count);
    let mut new = new;
    if at > 0 {
        new.start = new.start.max(all[at - 1].end);
    }
    if at < count {
        new.end = new.end.min(all[at].start);
    }
    if new.start >= new.end {
        return count;
    }
    let joins = |a: &Region, b: &Region| a.end == b.start && a.kind == b.kind;
    if at > 0 && joins(&all[at - 1], &new) {
        all[at - 1].end = new.end;
        if at < count && joins(&all[at - 1], &all[at]) {
            all[at - 1].end = all[at].end;
            all.copy_within(at + 1..count, at);
            return count - 1;
        }
        return count;
    }
    if at < count && joins(&new, &all[at]) {
        all[at].start = new.start;
        return count;
    }
    if count == all.len() {
        return count; // That memory stays unused.
    }
    all.copy_within(at..count, at + 1);
    all[at] = new;
    count + 1
}

/// What the display prefers, from its description (EDID): width and height.
pub fn preferred_size(edid: &[u8]) -> Option<(u32, u32)> {
    let d = edid.get(54..72)?;
    if edid[..8] != [0, 255, 255, 255, 255, 255, 255, 0] || d[0] == 0 && d[1] == 0 {
        return None;
    }
    let size = |low: u8, high: u8| (high as u32 >> 4) << 8 | low as u32;
    let (w, h) = (size(d[2], d[4]), size(d[5], d[7]));
    (w > 0 && h > 0).then_some((w, h))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn region(start: u64, end: u64, kind: u32) -> Region {
        Region { start, end, kind, reserved: 0 }
    }

    #[test]
    fn regions_are_sorted_and_joined() {
        let mut all = [region(0, 0, 0); 4];
        let mut n = 0;
        for r in [(8, 9, 0), (1, 2, 0), (3, 4, 0), (2, 3, 0), (4, 6, 1), (5, 8, 1), (6, 6, 0), (7, 12, 0)] {
            n = add_region(&mut all, n, region(r.0, r.1, r.2));
        }
        assert_eq!(all[..n], [region(1, 4, 0), region(4, 8, 1), region(8, 9, 0)]);
        n = add_region(&mut all, n, region(20, 21, 0));
        assert_eq!(add_region(&mut all, n, region(30, 31, 0)), 4);
        assert_eq!(all[3], region(20, 21, 0));
    }

    #[test]
    fn size_of_the_display() {
        let mut edid = [0u8; 128];
        edid[1..7].fill(255);
        assert_eq!(preferred_size(&edid), None);
        edid[54..62].copy_from_slice(&[0x56, 0x1D, 0x56, 0, 0x50, 0x00, 0, 0x30]);
        assert_eq!(preferred_size(&edid), Some((1366, 768)));
        assert_eq!(preferred_size(&edid[..60]), None);
    }
}
