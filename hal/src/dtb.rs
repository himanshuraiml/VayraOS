//! Minimal `no_std` Flattened Device Tree (FDT / DTB) parser.
//!
//! Extracts physical RAM bounds (`/memory` node `reg` property) from the DTB
//! pointer passed by firmware or QEMU in register `x0`, avoiding hardcoded RAM
//! addresses across different mobile and laptop boards.

/// Big-endian magic number at the start of every valid FDT header.
pub const FDT_MAGIC: u32 = 0xD00D_FEED;

const FDT_BEGIN_NODE: u32 = 1;
const FDT_END_NODE: u32 = 2;
const FDT_PROP: u32 = 3;
const FDT_NOP: u32 = 4;
const FDT_END: u32 = 9;

/// Discovered physical memory region.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemoryRegion {
    pub base: u64,
    pub size: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DtbError {
    NullPointer,
    InvalidMagic,
    Truncated,
    MemoryNodeNotFound,
}

#[inline]
fn read_be_u32(bytes: &[u8], offset: usize) -> Result<u32, DtbError> {
    let slice = bytes.get(offset..offset + 4).ok_or(DtbError::Truncated)?;
    Ok(u32::from_be_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

#[inline]
fn read_be_u64(bytes: &[u8], offset: usize) -> Result<u64, DtbError> {
    let slice = bytes.get(offset..offset + 8).ok_or(DtbError::Truncated)?;
    Ok(u64::from_be_bytes([
        slice[0], slice[1], slice[2], slice[3], slice[4], slice[5], slice[6], slice[7],
    ]))
}

#[inline]
fn align4(val: usize) -> usize {
    (val + 3) & !3
}

fn read_cstr(bytes: &[u8], start: usize) -> Result<&[u8], DtbError> {
    let tail = bytes.get(start..).ok_or(DtbError::Truncated)?;
    let len = tail
        .iter()
        .position(|&b| b == 0)
        .ok_or(DtbError::Truncated)?;
    Ok(&tail[..len])
}

/// Parses the total byte size of a DTB from its header.
pub fn dtb_total_size(bytes: &[u8]) -> Result<usize, DtbError> {
    if read_be_u32(bytes, 0)? != FDT_MAGIC {
        return Err(DtbError::InvalidMagic);
    }
    Ok(read_be_u32(bytes, 4)? as usize)
}

/// One property seen while walking the tree.
struct Prop<'a> {
    /// Root is depth 1, its children depth 2, and so on.
    depth: usize,
    parent: &'a [u8],
    node: &'a [u8],
    name: &'a [u8],
    data: &'a [u8],
}

const MAX_DEPTH: usize = 16;

/// Calls `visit` for every property until it returns `true`.
fn walk<'a>(dtb: &'a [u8], mut visit: impl FnMut(Prop<'a>) -> bool) -> Result<(), DtbError> {
    if read_be_u32(dtb, 0)? != FDT_MAGIC {
        return Err(DtbError::InvalidMagic);
    }
    let total_size = read_be_u32(dtb, 4)? as usize;
    let off_struct = read_be_u32(dtb, 8)? as usize;
    let off_strings = read_be_u32(dtb, 12)? as usize;
    let size_struct = read_be_u32(dtb, 36)? as usize;
    if total_size > dtb.len() || off_struct.saturating_add(size_struct) > dtb.len() {
        return Err(DtbError::Truncated);
    }

    let mut pos = off_struct;
    let end = off_struct + size_struct;
    let mut names: [&[u8]; MAX_DEPTH] = [b""; MAX_DEPTH];
    let mut depth = 0;
    while pos < end {
        let token = read_be_u32(dtb, pos)?;
        pos += 4;
        match token {
            FDT_BEGIN_NODE => {
                let name = read_cstr(dtb, pos)?;
                pos += align4(name.len() + 1);
                *names.get_mut(depth).ok_or(DtbError::Truncated)? = name;
                depth += 1;
            }
            FDT_END_NODE => depth = depth.checked_sub(1).ok_or(DtbError::Truncated)?,
            FDT_PROP => {
                let len = read_be_u32(dtb, pos)? as usize;
                let name_off = read_be_u32(dtb, pos + 4)? as usize;
                pos += 8;
                let data = dtb.get(pos..pos + len).ok_or(DtbError::Truncated)?;
                pos += align4(len);
                let prop = Prop {
                    depth,
                    parent: if depth >= 2 { names[depth - 2] } else { b"" },
                    node: if depth >= 1 { names[depth - 1] } else { b"" },
                    name: read_cstr(dtb, off_strings + name_off)?,
                    data,
                };
                if visit(prop) {
                    return Ok(());
                }
            }
            FDT_NOP => {}
            FDT_END => break,
            _ => return Err(DtbError::Truncated),
        }
    }
    Ok(())
}

/// Collects the memory of all `/memory` (or `/memory@...`) nodes in `out`: in order, with
/// blocks that touch or overlap made one. Returns how many there are; those that do not fit
/// are left out. Assumes 64-bit `#address-cells = 2`, `#size-cells = 2` (16-byte entries).
pub fn parse_memory(dtb: &[u8], out: &mut [MemoryRegion]) -> Result<usize, DtbError> {
    let mut count = 0;
    walk(dtb, |p| {
        if p.depth == 2 && (p.node == b"memory" || p.node.starts_with(b"memory@")) && p.name == b"reg" {
            for entry in p.data.chunks_exact(16) {
                if let (Ok(base), Ok(size)) = (read_be_u64(entry, 0), read_be_u64(entry, 8)) {
                    count = add_memory(out, count, base, size.min(u64::MAX - base));
                }
            }
        }
        false
    })?;
    if count == 0 { Err(DtbError::MemoryNodeNotFound) } else { Ok(count) }
}

/// Adds one block to the first `count`, which are in order and apart. Returns the new count.
fn add_memory(all: &mut [MemoryRegion], mut count: usize, mut base: u64, mut size: u64) -> usize {
    if size == 0 {
        return count;
    }
    while let Some(i) = all[..count].iter().position(|r| r.base <= base + size && base <= r.base + r.size) {
        let end = (base + size).max(all[i].base + all[i].size);
        base = base.min(all[i].base);
        size = end - base;
        all.copy_within(i + 1..count, i);
        count -= 1;
    }
    if count == all.len() {
        return count;
    }
    let at = all[..count].iter().position(|r| r.base > base).unwrap_or(count);
    all.copy_within(at..count, at + 1);
    all[at] = MemoryRegion { base, size };
    count + 1
}

/// Fills `out` with each CPU's hardware id (`MPIDR` affinity) and returns how many fit.
pub fn parse_cpus(dtb: &[u8], out: &mut [u64]) -> Result<usize, DtbError> {
    let mut n = 0;
    walk(dtb, |p| {
        if p.depth == 3 && p.parent == b"cpus" && p.node.starts_with(b"cpu@") && p.name == b"reg" {
            let id = match p.data.len() {
                4 => read_be_u32(p.data, 0).map(u64::from),
                _ => read_be_u64(p.data, 0),
            };
            if let (Ok(id), Some(slot)) = (id, out.get_mut(n)) {
                *slot = id;
                n += 1;
            }
        }
        n == out.len()
    })?;
    Ok(n)
}

/// How firmware expects power calls: `Some(true)` for `smc`, `Some(false)` for `hvc`,
/// `None` if the device tree has no PSCI node.
pub fn psci_uses_smc(dtb: &[u8]) -> Result<Option<bool>, DtbError> {
    let mut found = None;
    walk(dtb, |p| {
        if p.depth == 2 && p.node.starts_with(b"psci") && p.name == b"method" {
            found = Some(p.data.starts_with(b"smc"));
        }
        found.is_some()
    })?;
    Ok(found)
}

/// The options given to the kernel at start (`-append` in QEMU).
pub fn parse_options(dtb: &[u8]) -> Result<&str, DtbError> {
    let mut found = "";
    walk(dtb, |p| {
        let is_it = p.depth == 2 && p.node == b"chosen" && p.name == b"bootargs";
        if is_it {
            let text = core::str::from_utf8(p.data).unwrap_or("");
            found = text.trim_end_matches('\0');
        }
        is_it
    })?;
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn push_be_u32(buf: &mut Vec<u8>, v: u32) {
        buf.extend_from_slice(&v.to_be_bytes());
    }

    fn push_be_u64(buf: &mut Vec<u8>, v: u64) {
        buf.extend_from_slice(&v.to_be_bytes());
    }

    fn pad4(buf: &mut Vec<u8>) {
        while buf.len() % 4 != 0 {
            buf.push(0);
        }
    }

    fn build_test_dtb(base: u64, size: u64) -> Vec<u8> {
        dtb_with_memory(&[&[(base, size)]])
    }

    /// One node for each list of blocks.
    fn dtb_with_memory(nodes: &[&[(u64, u64)]]) -> Vec<u8> {
        let mut struct_blk = Vec::new();
        // Root node ""
        push_be_u32(&mut struct_blk, FDT_BEGIN_NODE);
        struct_blk.push(0);
        pad4(&mut struct_blk);
        for blocks in nodes {
            push_be_u32(&mut struct_blk, FDT_BEGIN_NODE);
            struct_blk.extend_from_slice(b"memory@40000000\0");
            pad4(&mut struct_blk);
            // Property "reg" (offset 0 in string block)
            push_be_u32(&mut struct_blk, FDT_PROP);
            push_be_u32(&mut struct_blk, 16 * blocks.len() as u32);
            push_be_u32(&mut struct_blk, 0);
            for (base, size) in *blocks {
                push_be_u64(&mut struct_blk, *base);
                push_be_u64(&mut struct_blk, *size);
            }
            push_be_u32(&mut struct_blk, FDT_END_NODE);
        }
        push_be_u32(&mut struct_blk, FDT_END_NODE);
        push_be_u32(&mut struct_blk, FDT_END);

        let strings_blk = b"reg\0".to_vec();
        let off_struct = 40u32;
        let off_strings = off_struct + struct_blk.len() as u32;
        let total_size = off_strings + strings_blk.len() as u32;

        let mut dtb = Vec::new();
        push_be_u32(&mut dtb, FDT_MAGIC);
        push_be_u32(&mut dtb, total_size);
        push_be_u32(&mut dtb, off_struct);
        push_be_u32(&mut dtb, off_strings);
        push_be_u32(&mut dtb, 0); // off_mem_rsvmap
        push_be_u32(&mut dtb, 17); // version
        push_be_u32(&mut dtb, 16); // last_comp_version
        push_be_u32(&mut dtb, 0); // boot_cpuid_phys
        push_be_u32(&mut dtb, strings_blk.len() as u32);
        push_be_u32(&mut dtb, struct_blk.len() as u32);
        dtb.extend_from_slice(&struct_blk);
        dtb.extend_from_slice(&strings_blk);
        dtb
    }

    #[test]
    fn parses_valid_memory_node() {
        assert_eq!(memory(&build_test_dtb(0x4000_0000, 0x0800_0000)), Ok(vec![(0x4000_0000, 0x0800_0000)]));
    }

    fn memory(dtb: &[u8]) -> Result<Vec<(u64, u64)>, DtbError> {
        let mut out = [MemoryRegion { base: 0, size: 0 }; 3];
        let n = parse_memory(dtb, &mut out)?;
        Ok(out[..n].iter().map(|r| (r.base, r.size)).collect())
    }

    #[test]
    fn memory_in_several_blocks_is_put_in_order() {
        let found = |nodes: &[&[(u64, u64)]]| memory(&dtb_with_memory(nodes));
        assert_eq!(found(&[&[(0x900, 0x100), (0x100, 0x100)], &[(0x400, 0x100)]]),
            Ok(vec![(0x100, 0x100), (0x400, 0x100), (0x900, 0x100)]));
        // What touches or overlaps is one block, also if the last one closes a gap.
        assert_eq!(found(&[&[(0x100, 0x100)], &[(0x300, 0x100)], &[(0x180, 0x190)]]), Ok(vec![(0x100, 0x300)]));
        // Empty ones and those too many are left out; one at the very end does not wrap.
        assert_eq!(found(&[&[(1, 1), (0, 0), (4, 1), (7, 1), (10, 1)]]), Ok(vec![(1, 1), (4, 1), (7, 1)]));
        assert_eq!(found(&[&[(u64::MAX - 9, 100)]]), Ok(vec![(u64::MAX - 9, 9)]));
        assert_eq!(found(&[&[(5, 0)]]), Err(DtbError::MemoryNodeNotFound));
    }

    #[test]
    fn rejects_invalid_magic() {
        let bad = [0u8; 40];
        assert_eq!(memory(&bad), Err(DtbError::InvalidMagic));
    }

    #[test]
    fn rejects_truncated_buffer() {
        let mut dtb = build_test_dtb(0x4000_0000, 0x0800_0000);
        dtb.truncate(20);
        assert_eq!(memory(&dtb), Err(DtbError::Truncated));
    }

    #[test]
    fn finds_cpus_and_psci_method() {
        let mut st = Vec::new();
        let node = |st: &mut Vec<u8>, name: &[u8]| {
            push_be_u32(st, FDT_BEGIN_NODE);
            st.extend_from_slice(name);
            st.push(0);
            pad4(st);
        };
        let prop = |st: &mut Vec<u8>, name_off: u32, data: &[u8]| {
            push_be_u32(st, FDT_PROP);
            push_be_u32(st, data.len() as u32);
            push_be_u32(st, name_off);
            st.extend_from_slice(data);
            pad4(st);
        };
        node(&mut st, b"");
        node(&mut st, b"psci");
        prop(&mut st, 4, b"hvc\0");
        push_be_u32(&mut st, FDT_END_NODE);
        node(&mut st, b"cpus");
        for id in [0u32, 1, 0x100] {
            node(&mut st, format!("cpu@{id:x}").as_bytes());
            prop(&mut st, 0, &id.to_be_bytes());
            push_be_u32(&mut st, FDT_END_NODE);
        }
        push_be_u32(&mut st, FDT_END_NODE);
        push_be_u32(&mut st, FDT_END_NODE);
        push_be_u32(&mut st, FDT_END);
        let mut dtb = Vec::new();
        let strings = b"reg\0method\0";
        let off_strings = 40 + st.len() as u32;
        for v in [
            FDT_MAGIC,
            off_strings + strings.len() as u32,
            40,
            off_strings,
            0,
            17,
            16,
            0,
            strings.len() as u32,
            st.len() as u32,
        ] {
            push_be_u32(&mut dtb, v);
        }
        dtb.extend_from_slice(&st);
        dtb.extend_from_slice(strings);

        let mut ids = [0; 8];
        assert_eq!(parse_cpus(&dtb, &mut ids), Ok(3));
        assert_eq!(ids[..3], [0, 1, 0x100]);
        assert_eq!(parse_cpus(&dtb, &mut ids[..2]), Ok(2));
        assert_eq!(psci_uses_smc(&dtb), Ok(Some(false)));
        for len in 0..dtb.len() {
            let _ = parse_cpus(&dtb[..len], &mut ids);
            let _ = psci_uses_smc(&dtb[..len]);
        }
    }
}
