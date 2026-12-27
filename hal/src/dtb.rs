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

/// Finds the first `/memory` (or `/memory@...`) node and returns its `(base, size)` `reg`.
/// Assumes standard 64-bit `#address-cells = 2`, `#size-cells = 2` (16-byte `reg` entry).
pub fn parse_memory_region(dtb: &[u8]) -> Result<MemoryRegion, DtbError> {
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
    let mut depth: usize = 0;
    let mut in_memory_node = false;

    while pos < end {
        let token = read_be_u32(dtb, pos)?;
        pos += 4;
        match token {
            FDT_BEGIN_NODE => {
                let name = read_cstr(dtb, pos)?;
                pos += align4(name.len() + 1);
                depth += 1;
                if depth == 2 && (name == b"memory" || name.starts_with(b"memory@")) {
                    in_memory_node = true;
                }
            }
            FDT_END_NODE => {
                if depth == 2 && in_memory_node {
                    in_memory_node = false;
                }
                depth = depth.saturating_sub(1);
            }
            FDT_PROP => {
                let prop_len = read_be_u32(dtb, pos)? as usize;
                let name_off = read_be_u32(dtb, pos + 4)? as usize;
                pos += 8;
                let prop_data = dtb.get(pos..pos + prop_len).ok_or(DtbError::Truncated)?;
                pos += align4(prop_len);

                if in_memory_node && prop_len >= 16 {
                    let prop_name = read_cstr(dtb, off_strings + name_off)?;
                    if prop_name == b"reg" {
                        let base = read_be_u64(prop_data, 0)?;
                        let size = read_be_u64(prop_data, 8)?;
                        return Ok(MemoryRegion { base, size });
                    }
                }
            }
            FDT_NOP => {}
            FDT_END => break,
            _ => return Err(DtbError::Truncated),
        }
    }

    Err(DtbError::MemoryNodeNotFound)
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
        let mut struct_blk = Vec::new();
        // Root node ""
        push_be_u32(&mut struct_blk, FDT_BEGIN_NODE);
        struct_blk.push(0);
        pad4(&mut struct_blk);
        // Child node "memory@40000000"
        push_be_u32(&mut struct_blk, FDT_BEGIN_NODE);
        struct_blk.extend_from_slice(b"memory@40000000\0");
        pad4(&mut struct_blk);
        // Property "reg" (offset 0 in string block)
        push_be_u32(&mut struct_blk, FDT_PROP);
        push_be_u32(&mut struct_blk, 16);
        push_be_u32(&mut struct_blk, 0);
        push_be_u64(&mut struct_blk, base);
        push_be_u64(&mut struct_blk, size);
        push_be_u32(&mut struct_blk, FDT_END_NODE);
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
        let dtb = build_test_dtb(0x4000_0000, 0x0800_0000);
        let region = parse_memory_region(&dtb).expect("valid DTB should parse");
        assert_eq!(
            region,
            MemoryRegion {
                base: 0x4000_0000,
                size: 0x0800_0000,
            }
        );
    }

    #[test]
    fn rejects_invalid_magic() {
        let bad = [0u8; 40];
        assert_eq!(parse_memory_region(&bad), Err(DtbError::InvalidMagic));
    }

    #[test]
    fn rejects_truncated_buffer() {
        let mut dtb = build_test_dtb(0x4000_0000, 0x0800_0000);
        dtb.truncate(20);
        assert_eq!(parse_memory_region(&dtb), Err(DtbError::Truncated));
    }
}
