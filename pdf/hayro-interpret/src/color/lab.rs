use super::ToRgb;
use hayro_syntax::object::Dict;
use hayro_syntax::object::dict::keys::{BLACK_POINT, RANGE, WHITE_POINT};

#[derive(Debug, Clone)]
pub(crate) struct Lab {
    pub(super) range: [f32; 4],
    white_point: [f32; 3],
}

impl Lab {
    pub(super) fn new(dict: &Dict<'_>) -> Option<Self> {
        let white_point = dict.get::<[f32; 3]>(WHITE_POINT).unwrap_or([1.0, 1.0, 1.0]);
        let _black_point = dict.get::<[f32; 3]>(BLACK_POINT).unwrap_or([0.0, 0.0, 0.0]);
        let range = dict
            .get::<[f32; 4]>(RANGE)
            .unwrap_or([-100.0, 100.0, -100.0, 100.0]);

        Some(Self { range, white_point })
    }

    /// Direct CIE L*a*b* to sRGB conversion (replacing `moxcms`).
    fn convert_pixel(&self, input: [u8; 3]) -> [u8; 3] {
        let l = input[0] as f32 * (100.0 / 255.0);
        let a = (input[1] as f32 - 128.0).clamp(self.range[0], self.range[1]);
        let b = (input[2] as f32 - 128.0).clamp(self.range[2], self.range[3]);

        let m = (l + 16.0) / 116.0;
        let g = |t: f32| {
            if t >= 6.0 / 29.0 {
                t * t * t
            } else {
                (108.0 / 841.0) * (t - 4.0 / 29.0)
            }
        };

        let x = self.white_point[0] * g(m + a / 500.0);
        let y = self.white_point[1] * g(m);
        let z = self.white_point[2] * g(m - b / 200.0);

        // Scale source white point to D65.
        let xd = x * (0.95047 / self.white_point[0].max(1e-6));
        let yd = y;
        let zd = z * (1.08883 / self.white_point[2].max(1e-6));

        let srgb = |v: f32| {
            let v = if v <= 0.0031308 {
                12.92 * v
            } else {
                1.055 * libm::powf(v, 1.0 / 2.4) - 0.055
            };
            (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8
        };

        let r = 3.2404542 * xd - 1.5371385 * yd - 0.4985314 * zd;
        let gr = -0.9692660 * xd + 1.8760108 * yd + 0.0415560 * zd;
        let bl = 0.0556434 * xd - 0.2040259 * yd + 1.0572252 * zd;
        [srgb(r), srgb(gr), srgb(bl)]
    }
}

impl ToRgb for Lab {
    fn convert(&self, input: &[u8], output: &mut [u8]) -> Option<()> {
        for (src, dst) in input.as_chunks::<3>().0.iter().zip(output.as_chunks_mut::<3>().0) {
            *dst = self.convert_pixel(*src);
        }
        Some(())
    }

    fn convert_in_place(&self, input: &mut [u8]) -> Option<()> {
        for px in input.as_chunks_mut::<3>().0 {
            *px = self.convert_pixel(*px);
        }
        Some(())
    }
}
