//! `no_std` Keystore & authenticated Soft Bus session envelope prototype.
//!
//! Provides versioned per-peer symmetric keys with instant zeroization on revoke
//! and a lightweight stream-cipher + FNV-1a authentication tag for Sprint 6
//! cross-VM verification. (Phase 4 replaces the primitive with audited
//! ChaCha20-Poly1305 / hardware secure enclave backing.)

pub const KEY_LEN: usize = 16;
pub const TAG_LEN: usize = 8;

#[derive(Clone, Copy)]
pub struct SessionKey {
    bytes: [u8; KEY_LEN],
    pub epoch: u32,
}

impl SessionKey {
    pub const fn new(bytes: [u8; KEY_LEN], epoch: u32) -> Self {
        Self { bytes, epoch }
    }

    /// Zeroizes secret key material in memory on revocation.
    pub fn zeroize(&mut self) {
        for b in self.bytes.iter_mut() {
            unsafe { core::ptr::write_volatile(b, 0) };
        }
        self.epoch = 0;
    }

    fn keystream_byte(&self, idx: usize) -> u8 {
        let base = self.bytes[idx % KEY_LEN];
        let epoch_mix = ((self.epoch >> ((idx % 4) * 8)) & 0xFF) as u8;
        base ^ epoch_mix ^ (idx.wrapping_mul(37) as u8)
    }

    fn compute_tag(&self, data: &[u8]) -> [u8; TAG_LEN] {
        // Keyed 64-bit FNV-1a authentication tag (prototype).
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        for &k in &self.bytes {
            hash ^= k as u64;
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
        hash ^= self.epoch as u64;
        hash = hash.wrapping_mul(0x0100_0000_01b3);
        for &b in data {
            hash ^= b as u64;
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
        hash.to_le_bytes()
    }

    /// Encrypts `payload` into `out` and appends an 8-byte authentication tag.
    pub fn seal(&self, payload: &[u8], out: &mut [u8]) -> Option<usize> {
        let total = payload.len() + TAG_LEN;
        if out.len() < total || self.epoch == 0 {
            return None;
        }
        for (i, &b) in payload.iter().enumerate() {
            out[i] = b ^ self.keystream_byte(i);
        }
        let tag = self.compute_tag(&out[..payload.len()]);
        out[payload.len()..total].copy_from_slice(&tag);
        Some(total)
    }

    /// Verifies the authentication tag and decrypts `sealed` into `out`.
    pub fn open(&self, sealed: &[u8], out: &mut [u8]) -> Option<usize> {
        if sealed.len() < TAG_LEN || self.epoch == 0 {
            return None;
        }
        let ct_len = sealed.len() - TAG_LEN;
        if out.len() < ct_len {
            return None;
        }
        let expected = self.compute_tag(&sealed[..ct_len]);
        if expected != sealed[ct_len..] {
            return None;
        }
        for (i, &b) in sealed[..ct_len].iter().enumerate() {
            out[i] = b ^ self.keystream_byte(i);
        }
        Some(ct_len)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seals_opens_rejects_tamper_and_zeroizes() {
        let mut key = SessionKey::new([0x5A; KEY_LEN], 1);
        let msg = b"app=100;route=3;scroll=240";
        let mut sealed = [0u8; 64];
        let slen = key.seal(msg, &mut sealed).expect("seal ok");
        assert_eq!(slen, msg.len() + TAG_LEN);
        assert_ne!(&sealed[..msg.len()], msg);

        let mut opened = [0u8; 64];
        let olen = key.open(&sealed[..slen], &mut opened).expect("open ok");
        assert_eq!(&opened[..olen], msg);

        // Tampering with ciphertext fails authentication.
        sealed[0] ^= 0xFF;
        assert!(key.open(&sealed[..slen], &mut opened).is_none());

        // Zeroizing invalidates the key immediately.
        key.zeroize();
        assert!(key.seal(msg, &mut sealed).is_none());
    }
}
