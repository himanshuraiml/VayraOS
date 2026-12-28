//! Random numbers from a secret (ChaCha20, "fast key erasure"): whoever learns the state
//! later cannot find out what was given out before.

fn chacha20(key: &[u32; 8], counter: u32, nonce: [u32; 3]) -> [u32; 16] {
    let mut start = [0u32; 16];
    start[..4].copy_from_slice(&[0x6170_7865, 0x3320_646E, 0x7962_2D32, 0x6B20_6574]);
    start[4..12].copy_from_slice(key);
    start[12] = counter;
    start[13..].copy_from_slice(&nonce);
    let mut s = start;
    let mut quarter = |a: usize, b: usize, c: usize, d: usize| {
        s[a] = s[a].wrapping_add(s[b]);
        s[d] = (s[d] ^ s[a]).rotate_left(16);
        s[c] = s[c].wrapping_add(s[d]);
        s[b] = (s[b] ^ s[c]).rotate_left(12);
        s[a] = s[a].wrapping_add(s[b]);
        s[d] = (s[d] ^ s[a]).rotate_left(8);
        s[c] = s[c].wrapping_add(s[d]);
        s[b] = (s[b] ^ s[c]).rotate_left(7);
    };
    for _ in 0..10 {
        for i in 0..4 {
            quarter(i, 4 + i, 8 + i, 12 + i);
        }
        for i in 0..4 {
            quarter(i, 4 + (i + 1) % 4, 8 + (i + 2) % 4, 12 + (i + 3) % 4);
        }
    }
    core::array::from_fn(|i| s[i].wrapping_add(start[i]))
}

pub struct Rng {
    key: [u32; 8],
    /// How much of what went in nobody can guess, in bits.
    known: u32,
}

/// Below this, everything it gives out could be guessed by trying.
const ENOUGH: u32 = 256;

impl Rng {
    pub const fn new() -> Self {
        Self { key: [0; 8], known: 0 }
    }

    /// Stirs `data` in, of which about `bits` bits cannot be guessed.
    pub fn add(&mut self, data: &[u8], bits: u32) {
        for part in data.chunks(32) {
            let mut block = [0; 32];
            block[..part.len()].copy_from_slice(part);
            for (k, b) in self.key.iter_mut().zip(block.chunks_exact(4)) {
                *k ^= u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
            }
            self.next_key(part.len() as u32);
        }
        self.known = self.known.saturating_add(bits);
    }

    fn next_key(&mut self, about: u32) {
        let block = chacha20(&self.key, 0, [u32::MAX, about, 0]);
        // The rest goes back in, so that this cannot be turned around.
        self.key = core::array::from_fn(|i| block[i] ^ block[i + 8]);
    }

    pub fn is_ready(&self) -> bool {
        self.known >= ENOUGH
    }

    /// Fills `out`, or returns `false` if the numbers could be guessed.
    pub fn fill(&mut self, out: &mut [u8]) -> bool {
        if !self.is_ready() {
            return false;
        }
        for (i, part) in out.chunks_mut(64).enumerate() {
            let block = chacha20(&self.key, i as u32, [0; 3]);
            for (b, k) in part.chunks_mut(4).zip(block) {
                b.copy_from_slice(&k.to_le_bytes()[..b.len()]);
            }
        }
        self.next_key(0);
        true
    }
}

impl Default for Rng {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// RFC 8439, section 2.3.2.
    #[test]
    fn is_chacha20() {
        let key = core::array::from_fn(|i| u32::from_le_bytes(core::array::from_fn(|j| (i * 4 + j) as u8)));
        let block = chacha20(&key, 1, [0x0900_0000, 0x4A00_0000, 0]);
        assert_eq!(block[..4], [0xE4E7_F110, 0x1559_3BD1, 0x1FDD_0F50, 0xC471_20A3]);
        assert_eq!(block[15], 0x4E3C_50A2);
    }

    #[test]
    fn waits_for_enough_and_never_repeats() {
        let mut r = Rng::new();
        let (mut a, mut b) = ([0; 100], [0; 100]);
        r.add(b"boot", 255);
        assert!(!r.fill(&mut a));
        r.add(b"", 1);
        assert!(r.fill(&mut a) && r.fill(&mut b));
        assert_ne!(a, b);
        assert!(a[64..] != a[..36] && a != [0; 100]);
    }
}
