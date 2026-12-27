//! Native `.apx` (Adaptive Package) manifest header & integrity check (`no_std`).
//!
//! Every VayraOS phone/laptop native app ships as a single signed `.apx` bundle
//! declaring its `app_id`, version, requested capability mask, and checksum.

use new_os_abi::Rights;

pub const APX_MAGIC: [u8; 4] = *b"APX1";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ApxManifest {
    pub magic: [u8; 4],
    pub app_id: u32,
    pub version: u32,
    pub requested_rights: Rights,
    pub payload_len: u32,
    /// FNV-1a integrity digest over manifest fields + payload bytes.
    pub digest: u64,
}

impl ApxManifest {
    pub fn compute_digest(app_id: u32, version: u32, rights: Rights, payload: &[u8]) -> u64 {
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        for b in APX_MAGIC
            .iter()
            .copied()
            .chain(app_id.to_le_bytes())
            .chain(version.to_le_bytes())
            .chain(rights.0.to_le_bytes())
            .chain(payload.iter().copied())
        {
            hash ^= b as u64;
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
        hash
    }

    pub fn sign(app_id: u32, version: u32, requested_rights: Rights, payload: &[u8]) -> Self {
        Self {
            magic: APX_MAGIC,
            app_id,
            version,
            requested_rights,
            payload_len: payload.len() as u32,
            digest: Self::compute_digest(app_id, version, requested_rights, payload),
        }
    }

    pub fn verify(&self, payload: &[u8]) -> bool {
        self.magic == APX_MAGIC
            && self.payload_len as usize == payload.len()
            && self.digest
                == Self::compute_digest(self.app_id, self.version, self.requested_rights, payload)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_valid_apx_and_rejects_tampered_payload() {
        let payload = b"native-aarch64-adaptive-ui-bundle";
        let manifest = ApxManifest::sign(100, 1, Rights::READ.union(Rights::INVOKE_AI), payload);
        assert!(manifest.verify(payload));

        let mut tampered = *payload;
        tampered[0] ^= 0x01;
        assert!(!manifest.verify(&tampered));
    }
}
