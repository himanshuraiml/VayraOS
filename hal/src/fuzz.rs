//! Deterministic fuzz & soak test suite (`no_std`-compatible core logic).
//!
//! Hammers DTB parsing, zRAM decompression, Ethernet framing, Keystore auth,
//! and `.apx` verification with hundreds of mutated inputs to catch panics or
//! integer overflows early.

#[cfg(test)]
mod tests {
    use crate::apx::ApxManifest;
    use crate::dtb::parse_memory_region;
    use crate::keystore::SessionKey;
    use crate::net::EthHeader;
    use crate::zram::decompress_rle;
    use new_os_abi::Rights;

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
        let key = SessionKey::new([0x42; 16], 1);
        let valid_manifest = ApxManifest::sign(1, 1, Rights::READ, b"ok");
        let mut buf = [0u8; 64];
        let mut out = [0u8; 128];

        for _ in 0..500 {
            for b in &mut buf {
                *b = rng.next_byte();
            }
            let len = (rng.next_byte() as usize) % buf.len();
            let slice = &buf[..len];

            let _ = parse_memory_region(slice);
            let _ = decompress_rle(slice, &mut out);
            let _ = EthHeader::decode(slice);
            let _ = key.open(slice, &mut out);
            let _ = valid_manifest.verify(slice);
        }
    }
}
