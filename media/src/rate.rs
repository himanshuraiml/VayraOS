//! Changes the number of samples per second.

use alloc::vec::Vec;

use crate::{Pair, RATE};

/// Places between two samples for which the weights are known.
const PHASES: usize = 256;
/// Samples used on each side for one new sample.
const SIDE: usize = 8;

pub struct Converter {
    pub from: u32,
    /// For each phase one weight for every sample used.
    weights: Vec<f32>,
    taps: usize,
    /// The last samples seen, as many as are needed for the next ones.
    recent: Vec<Pair>,
    /// Where the next new sample is, in samples from the start of `recent`, times [`RATE`].
    at: u64,
}

impl Converter {
    pub fn new(from: u32) -> Self {
        // Tones too high for the new rate would come back as wrong ones: fewer get through.
        let scale = (RATE as f32 / from as f32).min(1.0);
        let side = if from == RATE { 0 } else { (SIDE as f32 / scale) as usize + 1 };
        let taps = side * 2;
        let mut weights = Vec::with_capacity(PHASES * taps);
        for phase in (0..PHASES).filter(|_| taps > 0) {
            let first = weights.len();
            for tap in 0..taps {
                let x = tap as f32 - (side as f32 - 1.0) - phase as f32 / PHASES as f32;
                let window = 0.5 + 0.5 * libm::cosf(core::f32::consts::PI * (x / side as f32).clamp(-1.0, 1.0));
                let y = core::f32::consts::PI * x * scale * 0.96;
                weights.push(window * if y == 0.0 { 1.0 } else { libm::sinf(y) / y });
            }
            // The loudness must not depend on the phase.
            let sum: f32 = weights[first..].iter().sum();
            weights[first..].iter_mut().for_each(|w| *w /= sum);
        }
        Self {
            from,
            weights,
            taps,
            recent: alloc::vec![[0; 2]; side.saturating_sub(1)],
            at: 0,
        }
    }

    pub fn convert(&mut self, new: &[Pair], out: &mut Vec<Pair>) {
        if self.taps == 0 {
            out.extend_from_slice(new);
            return;
        }
        self.recent.extend_from_slice(new);
        let one = RATE as u64;
        while let Some(used) = {
            let first = (self.at / one) as usize;
            self.recent.get(first..first + self.taps)
        } {
            let phase = (self.at % one) as usize * PHASES / RATE as usize;
            let weights = &self.weights[phase * self.taps..][..self.taps];
            let mut sum = [0.0f32; 2];
            for (pair, w) in used.iter().zip(weights) {
                sum[0] += pair[0] as f32 * w;
                sum[1] += pair[1] as f32 * w;
            }
            // Too large values become the largest one.
            out.push(sum.map(|s| libm::roundf(s) as i16));
            self.at += self.from as u64;
        }
        let done = ((self.at / one) as usize).min(self.recent.len());
        self.recent.drain(..done);
        self.at -= done as u64 * one;
    }

    /// The new samples that still waited for later ones.
    pub fn finish(&mut self, out: &mut Vec<Pair>) {
        let silence = alloc::vec![[0; 2]; self.taps / 2];
        self.convert(&silence, out);
    }
}
