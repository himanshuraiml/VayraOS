//! `no_std` INT4 quantized SLM dot-product kernel (mmap-ready, zero heap).
//!
//! Packs two signed 4-bit weights (`-8..=7`) per byte — cutting mobile AI
//! model size and flash/RAM footprint by 4× vs. FP16 and 8× vs. FP32.

/// Packs two signed 4-bit weights (`-8..=7`) into a single byte.
#[inline]
pub const fn pack_int4(lo: i8, hi: i8) -> u8 {
    ((lo as u8) & 0x0F) | (((hi as u8) & 0x0F) << 4)
}

/// Unpacks a signed 4-bit nibble (`-8..=7`).
#[inline]
pub const fn unpack_nibble(nibble: u8) -> i8 {
    let v = (nibble & 0x0F) as i8;
    if v >= 8 { v - 16 } else { v }
}

/// Computes an exact INT4 × INT8 dot product directly over packed mmap'd bytes.
pub fn dot_int4_i8(packed_weights: &[u8], activations: &[i8]) -> i32 {
    let mut acc: i32 = 0;
    for (idx, &byte) in packed_weights.iter().enumerate() {
        let base = idx * 2;
        if let Some(&a0) = activations.get(base) {
            acc += (unpack_nibble(byte) as i32) * (a0 as i32);
        }
        if let Some(&a1) = activations.get(base + 1) {
            acc += (unpack_nibble(byte >> 4) as i32) * (a1 as i32);
        }
    }
    acc
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packed_int4_dot_product_matches_reference() {
        let weights = [pack_int4(2, -3), pack_int4(7, -8)];
        let acts = [10i8, 4, 2, -1];
        // 2*10 + (-3)*4 + 7*2 + (-8)*(-1) = 20 - 12 + 14 + 8 = 30
        assert_eq!(dot_int4_i8(&weights, &acts), 30);
    }
}
