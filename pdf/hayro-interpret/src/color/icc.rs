use super::{ToLuma, ToRgb};
use core::fmt::{Debug, Formatter};

#[derive(Clone)]
pub(crate) struct ICCProfile {
    number_components: usize,
    is_srgb: bool,
}

impl Debug for ICCProfile {
    fn fmt(&self, f: &mut Formatter<'_>) -> core::fmt::Result {
        write!(f, "ICCColor {{..}}")
    }
}

impl ICCProfile {
    /// Without `moxcms`, only sRGB profiles are recognized; others fall back to `/Alternate` or
    /// the matching device color space.
    pub(super) fn new(profile: &[u8], number_components: usize) -> Option<Self> {
        const SRGB_MARKER: &[u8] = b"sRGB";

        let is_srgb = number_components == 3
            && profile
                .get(52..56)
                .map(|device_model| device_model == SRGB_MARKER)
                .unwrap_or(false);
        if is_srgb {
            Some(Self {
                number_components,
                is_srgb: true,
            })
        } else {
            None
        }
    }

    pub(super) fn number_components(&self) -> usize {
        self.number_components
    }

    pub(super) fn is_srgb(&self) -> bool {
        self.is_srgb
    }

    pub(super) fn is_lab(&self) -> bool {
        false
    }
}

impl ToRgb for ICCProfile {
    fn convert(&self, input: &[u8], output: &mut [u8]) -> Option<()> {
        if self.is_srgb {
            let n = input.len().min(output.len());
            output[..n].copy_from_slice(&input[..n]);
            Some(())
        } else {
            None
        }
    }

    fn convert_in_place(&self, _input: &mut [u8]) -> Option<()> {
        self.is_srgb.then_some(())
    }
}

impl ToLuma for ICCProfile {
    fn to_luma(&self, _input: &mut [u8]) -> Option<()> {
        None
    }
}
