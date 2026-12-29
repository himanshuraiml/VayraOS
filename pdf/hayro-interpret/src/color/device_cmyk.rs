use super::ToRgb;

const TABLE: &[u8; 9 * 9 * 9 * 9 * 3] = include_bytes!("../../assets/cmyk.bin");
const GRID: [u32; 9] = [0, 32, 64, 96, 128, 159, 191, 223, 255];

#[derive(Debug, Clone)]
pub(crate) struct DeviceCmyk;

#[inline]
fn pos(v: u8) -> (usize, i32) {
    let v = u32::from(v);
    let mut i = (v >> 5).min(7) as usize;
    if i < 7 && v >= GRID[i + 1] {
        i += 1;
    }
    let lo = GRID[i];
    let hi = GRID[i + 1];
    let frac = ((v - lo) * 256 + (hi - lo) / 2) / (hi - lo);
    (i, frac as i32)
}

#[inline]
fn lerp(a: i32, b: i32, f: i32) -> i32 {
    a + (((b - a) * f + 128) >> 8)
}

impl ToRgb for DeviceCmyk {
    /// Converts DeviceCMYK via the sampled `CGATS001Compat-v2-micro.icc` 9^4 table using integer
    /// quadrilinear interpolation.
    fn convert(&self, input: &[u8], output: &mut [u8]) -> Option<()> {
        const SC: usize = 9 * 9 * 9 * 3;
        const SM: usize = 9 * 9 * 3;
        const SY: usize = 9 * 3;

        for (cmyk, rgb) in input.as_chunks::<4>().0.iter().zip(output.as_chunks_mut::<3>().0) {
            if *cmyk == [0, 0, 0, 0] {
                *rgb = [255, 255, 255];
                continue;
            }
            let (ci, cf) = pos(cmyk[0]);
            let (mi, mf) = pos(cmyk[1]);
            let (yi, yf) = pos(cmyk[2]);
            let (ki, kf) = pos(cmyk[3]);
            let base = (((ci * 9 + mi) * 9 + yi) * 9 + ki) * 3;
            for ch in 0..3 {
                let p = |dc: usize, dm: usize, dy: usize, dk: usize| -> i32 {
                    i32::from(TABLE[base + dc * SC + dm * SM + dy * SY + dk * 3 + ch])
                };
                let c00 = lerp(p(0, 0, 0, 0), p(0, 0, 0, 1), kf);
                let c01 = lerp(p(0, 0, 1, 0), p(0, 0, 1, 1), kf);
                let c10 = lerp(p(0, 1, 0, 0), p(0, 1, 0, 1), kf);
                let c11 = lerp(p(0, 1, 1, 0), p(0, 1, 1, 1), kf);
                let c20 = lerp(p(1, 0, 0, 0), p(1, 0, 0, 1), kf);
                let c21 = lerp(p(1, 0, 1, 0), p(1, 0, 1, 1), kf);
                let c30 = lerp(p(1, 1, 0, 0), p(1, 1, 0, 1), kf);
                let c31 = lerp(p(1, 1, 1, 0), p(1, 1, 1, 1), kf);
                let m0 = lerp(lerp(c00, c01, yf), lerp(c10, c11, yf), mf);
                let m1 = lerp(lerp(c20, c21, yf), lerp(c30, c31, yf), mf);
                rgb[ch] = lerp(m0, m1, cf).clamp(0, 255) as u8;
            }
        }

        Some(())
    }
}
