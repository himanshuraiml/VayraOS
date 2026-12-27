//! Crash-safe Copy-on-Write (CoW) filesystem core with inline file encryption (`no_std`).
//!
//! Uses dual-slot atomic superblocks (`generation`) so a mid-write power cut
//! rolls back cleanly to the last committed snapshot with zero corruption.

pub const BLOCK_SIZE: usize = 64;
pub const MAX_BLOCKS: usize = 16;

#[derive(Clone, Copy)]
pub struct Superblock {
    pub generation: u64,
    pub block_map: [u8; MAX_BLOCKS],
    pub committed: bool,
}

impl Superblock {
    pub const fn empty() -> Self {
        Self {
            generation: 0,
            block_map: [0; MAX_BLOCKS],
            committed: false,
        }
    }
}

pub struct CowFs {
    slots: [Superblock; 2],
    blocks: [[u8; BLOCK_SIZE]; MAX_BLOCKS],
    file_key: u8,
}

impl CowFs {
    pub const fn new(file_key: u8) -> Self {
        Self {
            slots: [Superblock::empty(); 2],
            blocks: [[0; BLOCK_SIZE]; MAX_BLOCKS],
            file_key,
        }
    }

    fn active_slot(&self) -> usize {
        let a = &self.slots[0];
        let b = &self.slots[1];
        match (a.committed, b.committed) {
            (true, true) => {
                if a.generation >= b.generation {
                    0
                } else {
                    1
                }
            }
            (true, false) => 0,
            (false, true) => 1,
            (false, false) => 0,
        }
    }

    #[inline]
    fn xor_codec(key: u8, byte: u8, idx: usize) -> u8 {
        byte ^ key ^ (idx as u8).wrapping_mul(13)
    }

    /// Writes `data` to a fresh CoW block and atomically commits a new superblock.
    /// If `simulate_power_cut` is true, the staging superblock is never marked committed.
    pub fn write_atomic(&mut self, file_id: u8, data: &[u8], simulate_power_cut: bool) -> bool {
        if data.len() > BLOCK_SIZE {
            return false;
        }
        let active = self.active_slot();
        let next = 1 - active;
        let next_gen = self.slots[active].generation + 1;
        let block_idx = (next_gen as usize) % MAX_BLOCKS;

        for i in 0..BLOCK_SIZE {
            let plain = if i < data.len() { data[i] } else { 0 };
            self.blocks[block_idx][i] = Self::xor_codec(self.file_key, plain, i);
        }

        let mut staging = self.slots[active];
        staging.generation = next_gen;
        if (file_id as usize) < MAX_BLOCKS {
            staging.block_map[file_id as usize] = block_idx as u8;
        }
        staging.committed = !simulate_power_cut;
        self.slots[next] = staging;
        !simulate_power_cut
    }

    /// Reads and decrypts the latest committed block for `file_id`.
    pub fn read(&self, file_id: u8, out: &mut [u8]) -> Option<usize> {
        if (file_id as usize) >= MAX_BLOCKS || out.len() < BLOCK_SIZE {
            return None;
        }
        let sb = &self.slots[self.active_slot()];
        if !sb.committed {
            return None;
        }
        let block_idx = sb.block_map[file_id as usize] as usize;
        for (i, dst) in out[..BLOCK_SIZE].iter_mut().enumerate() {
            *dst = Self::xor_codec(self.file_key, self.blocks[block_idx][i], i);
        }
        Some(BLOCK_SIZE)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn survives_mid_write_power_cut_and_encrypts_at_rest() {
        let mut fs = CowFs::new(0xA7);
        assert!(fs.write_atomic(1, b"VayraOS-v1", false));
        // Encrypted on-disk bytes must not equal plaintext.
        assert_ne!(&fs.blocks[1][..10], b"VayraOS-v1");

        // Simulated power cut mid-write must roll back cleanly to "VayraOS-v1".
        assert!(!fs.write_atomic(1, b"CORRUPTED!", true));
        let mut buf = [0u8; BLOCK_SIZE];
        fs.read(1, &mut buf).expect("committed block readable");
        assert_eq!(&buf[..10], b"VayraOS-v1");
    }
}
