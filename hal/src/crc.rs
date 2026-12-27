//! CRC-32 (IEEE) for detecting torn or corrupted disk writes. Not a security check.

const TABLE: [u32; 256] = {
    let mut table = [0; 256];
    let mut i = 0;
    while i < 256 {
        let mut crc = i as u32;
        let mut bit = 0;
        while bit < 8 {
            crc = (crc >> 1) ^ (0xEDB8_8320 & 0u32.wrapping_sub(crc & 1));
            bit += 1;
        }
        table[i] = crc;
        i += 1;
    }
    table
};

pub fn crc32(data: &[u8]) -> u32 {
    !data.iter().fold(u32::MAX, |crc, b| {
        (crc >> 8) ^ TABLE[((crc ^ *b as u32) & 0xFF) as usize]
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn matches_standard_check_value() {
        assert_eq!(super::crc32(b"123456789"), 0xCBF4_3926);
    }
}
