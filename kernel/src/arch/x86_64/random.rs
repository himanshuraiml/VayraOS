//! Random numbers of a PC, from everything that has some: the processor, the firmware, and
//! the exact times at which things happen.

use core::arch::asm;

use new_os_hal::boot::BootInfo;
use new_os_hal::rng::Rng;

use super::cpu::{cpuid, in8, ticks};
use crate::lock::IrqLock;

static RNG: IrqLock<Rng> = IrqLock::new(Rng::new());

/// From the processor's own source, if it has one.
fn hardware() -> Option<[u8; 32]> {
    if cpuid(1, 0)[2] & 1 << 30 == 0 {
        return None;
    }
    let mut all = [0; 32];
    for part in all.chunks_exact_mut(8) {
        let word = (0..10).find_map(|_| {
            let (value, ok): (u64, u8);
            unsafe { asm!("rdrand {}", "setc {}", out(reg) value, out(reg_byte) ok, options(nomem, nostack)) };
            // Some old ones only ever answer this.
            (ok != 0 && value != u64::MAX).then_some(value)
        })?;
        part.copy_from_slice(&word.to_le_bytes());
    }
    Some(all)
}

/// How long the same slow operation takes changes a little each time, and nobody can say
/// how. Counts one bit for every eight times that were a surprise.
fn from_times(rng: &mut Rng) {
    let (mut before, mut seen, mut surprises) = (ticks(), [0u64; 4], 0);
    for i in 0..20_000 {
        unsafe { in8(0x61) };
        let now = ticks();
        let took = now - before;
        before = now;
        rng.add(&now.to_le_bytes(), 0);
        if !seen.contains(&took) {
            seen[i % 4] = took;
            surprises += 1;
        }
        if surprises == 8 * 256 {
            break;
        }
    }
    rng.add(&[], surprises / 8);
}

/// Collects enough to start with. Returns where most of it came from.
pub fn start(info: &BootInfo) -> &'static str {
    let mut rng = RNG.lock();
    rng.add(&ticks().to_le_bytes(), 0);
    let firmware = info.has_seed != 0 && info.seed != [0; 32];
    rng.add(&info.seed, if firmware { 256 } else { 0 });
    let processor = hardware();
    if let Some(bytes) = processor {
        rng.add(&bytes, 256);
    }
    from_times(&mut rng);
    match (processor, firmware, rng.is_ready()) {
        (Some(_), ..) => "processor",
        (_, true, _) => "firmware",
        (.., true) => "times",
        _ => "nothing yet",
    }
}

/// When a key or the mouse was used.
pub fn note_time() {
    RNG.lock().add(&ticks().to_le_bytes(), 1);
}

/// Fills `out`, or returns `false` and leaves it unusable.
pub fn fill(out: &mut [u8]) -> bool {
    let mut rng = RNG.lock();
    if let Some(bytes) = hardware() {
        rng.add(&bytes, 0);
    }
    rng.fill(out)
}
