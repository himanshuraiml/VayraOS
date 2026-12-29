//! Deterministic fuzz & soak test suite (`no_std`-compatible core logic).
//!
//! Hammers DTB parsing, zRAM decompression, Ethernet framing
//! and HTTP answers with hundreds of mutated inputs to catch panics or
//! integer overflows early.

#[cfg(test)]
mod tests {
    use crate::dtb::{parse_memory, MemoryRegion};
    use crate::net::EthHeader;
    use crate::zram::decompress_rle;

    struct XorShift64(u64);

    impl XorShift64 {
        fn next_byte(&mut self) -> u8 {
            let mut x = self.0;
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            self.0 = x;
            (x & 0xFF) as u8
        }
    }

    #[test]
    fn parsers_never_panic_on_500_mutated_inputs() {
        let mut rng = XorShift64(0x56_61_79_72_61_4F_53_21);
        let mut buf = [0u8; 64];
        let mut out = [0u8; 128];

        for _ in 0..500 {
            for b in &mut buf {
                *b = rng.next_byte();
            }
            let len = (rng.next_byte() as usize) % buf.len();
            let slice = &buf[..len];

            let _ = parse_memory(slice, &mut [MemoryRegion { base: 0, size: 0 }; 4]);
            let _ = decompress_rle(slice, &mut out);
            let _ = EthHeader::decode(slice);
            let _ = crate::http::parse_head(slice);
        }
    }
}
