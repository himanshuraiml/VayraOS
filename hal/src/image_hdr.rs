//! Standard 64-byte ARM64 Linux `Image` header helper (`no_std`).
//!
//! Enables bootloaders and QEMU to pass a real Device Tree Blob (`DTB`) pointer
//! in register `x0` on real ARM64 mobile and laptop hardware.

pub const ARM64_IMAGE_MAGIC: u32 = 0x644D_5241; // "ARM\x64" little-endian
pub const IMAGE_HEADER_LEN: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Arm64ImageHeader {
    pub text_offset: u64,
    pub image_size: u64,
    pub flags: u64,
}

impl Arm64ImageHeader {
    /// Encodes a valid 64-byte ARM64 `Image` header with a branch at offset 0.
    pub fn encode(self, out: &mut [u8; IMAGE_HEADER_LEN]) {
        *out = [0u8; IMAGE_HEADER_LEN];
        // b +0x40 (skip 64-byte header) = 0x1400_0010
        out[0..4].copy_from_slice(&0x1400_0010u32.to_le_bytes());
        out[8..16].copy_from_slice(&self.text_offset.to_le_bytes());
        out[16..24].copy_from_slice(&self.image_size.to_le_bytes());
        out[24..32].copy_from_slice(&self.flags.to_le_bytes());
        out[56..60].copy_from_slice(&ARM64_IMAGE_MAGIC.to_le_bytes());
    }

    pub fn has_valid_magic(header: &[u8]) -> bool {
        if header.len() < IMAGE_HEADER_LEN {
            return false;
        }
        u32::from_le_bytes([header[56], header[57], header[58], header[59]]) == ARM64_IMAGE_MAGIC
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_valid_arm64_image_header() {
        let mut buf = [0u8; IMAGE_HEADER_LEN];
        Arm64ImageHeader {
            text_offset: 0x80000,
            image_size: 0x200000,
            flags: 0b0000, // Little-endian, 4 KiB pages
        }
        .encode(&mut buf);
        assert!(Arm64ImageHeader::has_valid_magic(&buf));
        assert!(!Arm64ImageHeader::has_valid_magic(&[0u8; 64]));
    }
}
