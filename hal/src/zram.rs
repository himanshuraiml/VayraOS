//! `no_std` zRAM page compression & tiered memory-pressure eviction policy.
//!
//! Keeps mobile phones (2–4 GB RAM) under the <350 MB OS idle target by:
//! 1. Classifying RAM usage into `Normal` / `Elevated` / `Critical`.
//! 2. Evicting clean page cache and idle AI weights **before** touching apps.
//! 3. Compressing frozen background app pages with a fast zero-heap RLE codec.

use new_os_abi::MemoryPressure;

/// Ordered eviction target chosen under memory pressure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EvictionTarget {
    None,
    CleanPageCache,
    IdleAiWeights,
    CompressFrozenAppsToZram,
    KillLowestBackgroundTask,
}

/// Classifies memory pressure from `used_bytes / total_bytes`.
pub const fn classify_pressure(used_bytes: u64, total_bytes: u64) -> MemoryPressure {
    if total_bytes == 0 {
        return MemoryPressure::Critical;
    }
    let pct = (used_bytes.saturating_mul(100)) / total_bytes;
    if pct >= 90 {
        MemoryPressure::Critical
    } else if pct >= 70 {
        MemoryPressure::Elevated
    } else {
        MemoryPressure::Normal
    }
}

/// Selects the next safest eviction action to restore free RAM headroom.
pub const fn next_eviction_target(
    pressure: MemoryPressure,
    has_clean_cache: bool,
    has_idle_ai_weights: bool,
    has_frozen_apps: bool,
) -> EvictionTarget {
    match pressure {
        MemoryPressure::Normal => EvictionTarget::None,
        MemoryPressure::Elevated => {
            if has_idle_ai_weights {
                EvictionTarget::IdleAiWeights
            } else if has_clean_cache {
                EvictionTarget::CleanPageCache
            } else if has_frozen_apps {
                EvictionTarget::CompressFrozenAppsToZram
            } else {
                EvictionTarget::None
            }
        }
        MemoryPressure::Critical => {
            if has_idle_ai_weights {
                EvictionTarget::IdleAiWeights
            } else if has_frozen_apps {
                EvictionTarget::CompressFrozenAppsToZram
            } else if has_clean_cache {
                EvictionTarget::CleanPageCache
            } else {
                EvictionTarget::KillLowestBackgroundTask
            }
        }
    }
}

/// Fast zero-allocation `(count, byte)` RLE compressor for zRAM pages.
/// Returns `Some(written_len)` when compressed output fits inside `out`.
pub fn compress_rle(input: &[u8], out: &mut [u8]) -> Option<usize> {
    let mut i = 0usize;
    let mut o = 0usize;
    while i < input.len() {
        let byte = input[i];
        let mut count: u8 = 1;
        while i + (count as usize) < input.len()
            && input[i + (count as usize)] == byte
            && count < u8::MAX
        {
            count += 1;
        }
        if o + 2 > out.len() {
            return None;
        }
        out[o] = count;
        out[o + 1] = byte;
        o += 2;
        i += count as usize;
    }
    Some(o)
}

/// Exact inverse of `compress_rle`.
pub fn decompress_rle(input: &[u8], out: &mut [u8]) -> Option<usize> {
    if (input.len() % 2) != 0 {
        return None;
    }
    let mut i = 0usize;
    let mut o = 0usize;
    while i < input.len() {
        let count = input[i] as usize;
        let byte = input[i + 1];
        if o + count > out.len() {
            return None;
        }
        for k in 0..count {
            out[o + k] = byte;
        }
        o += count;
        i += 2;
    }
    Some(o)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compresses_and_restores_sparse_app_page() {
        let mut page = [0u8; 256];
        page[128] = 0xAB;
        page[129] = 0xAB;
        let mut compressed = [0u8; 64];
        let clen = compress_rle(&page, &mut compressed).expect("sparse page compresses tightly");
        assert!(clen < 16);

        let mut restored = [0u8; 256];
        let rlen = decompress_rle(&compressed[..clen], &mut restored).unwrap();
        assert_eq!(rlen, page.len());
        assert_eq!(restored, page);
    }

    #[test]
    fn evicts_idle_ai_weights_before_killing_apps() {
        assert_eq!(classify_pressure(50, 100), MemoryPressure::Normal);
        assert_eq!(classify_pressure(75, 100), MemoryPressure::Elevated);
        assert_eq!(classify_pressure(95, 100), MemoryPressure::Critical);

        assert_eq!(
            next_eviction_target(MemoryPressure::Elevated, true, true, true),
            EvictionTarget::IdleAiWeights
        );
        assert_eq!(
            next_eviction_target(MemoryPressure::Critical, false, false, true),
            EvictionTarget::CompressFrozenAppsToZram
        );
        assert_eq!(
            next_eviction_target(MemoryPressure::Critical, false, false, false),
            EvictionTarget::KillLowestBackgroundTask
        );
    }
}
