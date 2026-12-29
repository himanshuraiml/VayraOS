//! H.264 and H.265, whose packets are a row of "units" (NAL).

use alloc::collections::VecDeque;

use crate::{Codec, Damaged, Raw, MAX_PIXELS};

enum Kind {
    #[cfg(feature = "h264")]
    H264(rust_h264::decoder::Decoder),
    #[cfg(feature = "h265")]
    H265(rust_h265::Decoder),
}

enum Frame {
    #[cfg(feature = "h264")]
    H264(rust_h264::decoder::Frame),
    #[cfg(feature = "h265")]
    H265(rust_h265::Frame),
}

pub struct Units {
    kind: Kind,
    /// The first is lent out while `is_lent`.
    frames: VecDeque<Frame>,
    is_lent: bool,
    /// By what brightness and colours are mixed (2: not said), and if all values are used.
    colours: (u8, bool),
}

impl Units {
    pub fn new(codec: Codec) -> Option<Self> {
        let kind = match codec {
            #[cfg(feature = "h264")]
            Codec::H264 => Kind::H264(rust_h264::decoder::Decoder::new()),
            #[cfg(feature = "h265")]
            Codec::H265 => Kind::H265(rust_h265::Decoder::with_limits(rust_h265::DecodeLimits { max_picture_pixels: MAX_PIXELS as u64, ..Default::default() })),
            _ => return None,
        };
        Some(Self { kind, frames: VecDeque::new(), is_lent: false, colours: (2, false) })
    }

    /// What follows a damaged unit can still be fine.
    pub fn put(&mut self, packet: &[u8]) -> Result<(), Damaged> {
        self.frames.clear();
        self.is_lent = false;
        let mut is_damaged = false;
        match &mut self.kind {
            #[cfg(feature = "h264")]
            Kind::H264(decoder) => {
                use rust_h264::nal::{parse_annex_b, parse_sps_info, NalUnitType};
                for unit in parse_annex_b(packet) {
                    if unit.nal_unit_type == NalUnitType::Sps {
                        match parse_sps_info(&unit) {
                            Ok(info) if info.coded_width as u64 * info.coded_height as u64 <= MAX_PIXELS as u64 => self.colours = (info.matrix, info.full_range),
                            _ => return Err(Damaged),
                        }
                    }
                    match decoder.decode_nal(&unit) {
                        Ok(frame) => self.frames.extend(frame.map(Frame::H264)),
                        Err(_) => is_damaged = true,
                    }
                }
                self.frames.extend(decoder.flush().map(Frame::H264));
            }
            #[cfg(feature = "h265")]
            Kind::H265(decoder) => {
                for unit in rust_h265::parse_annex_b(packet) {
                    if let Some(colours) = rust_h265::colours(&unit) {
                        self.colours = colours;
                    }
                    match decoder.decode_nal(&unit) {
                        Ok(frame) => self.frames.extend(frame.map(Frame::H265)),
                        Err(_) => is_damaged = true,
                    }
                }
                while let Some(frame) = decoder.flush() {
                    self.frames.push_back(Frame::H265(frame));
                }
            }
        }
        if is_damaged && self.frames.is_empty() { Err(Damaged) } else { Ok(()) }
    }

    /// Whether there is one more; `to` stays right until the next call.
    pub fn next(&mut self, to: &mut Raw) -> bool {
        if core::mem::replace(&mut self.is_lent, true) {
            self.frames.pop_front();
        }
        let Some(frame) = self.frames.front() else {
            self.is_lent = false;
            return false;
        };
        let (planes, sizes, depth, format) = match frame {
            #[cfg(feature = "h264")]
            Frame::H264(f) => {
                use rust_h264::decoder::ChromaFormat;
                let format = match f.chroma_format {
                    ChromaFormat::Yuv420 => 1,
                    ChromaFormat::Yuv422 => 2,
                };
                ([&f.y, &f.u, &f.v].map(|p| (p.as_ptr(), p.len())), (f.width, f.height), f.bit_depth, format)
            }
            #[cfg(feature = "h265")]
            Frame::H265(f) => {
                use rust_h265::PixelData;
                let bytes = |p: &PixelData| match p {
                    PixelData::U8(p) => (p.as_ptr(), p.len()),
                    // The lowest byte first, as everywhere here.
                    PixelData::U16(p) => (p.as_ptr() as *const u8, p.len() * 2),
                };
                ([&f.y, &f.u, &f.v].map(bytes), (f.width, f.height), f.bit_depth, f.chroma_format_idc as i32)
            }
        };
        let bytes = if depth > 8 { 2 } else { 1 };
        let (half_x, half_y) = (format == 1 || format == 2, format == 1);
        let (w, h) = (sizes.0 as usize, sizes.1 as usize);
        let (few_w, few_h) = (w.div_ceil(1 + half_x as usize), h.div_ceil(1 + half_y as usize));
        // Never trust a size: `Raw` has to be right.
        if planes[0].1 < w * h * bytes || format != 0 && planes[1..].iter().any(|p| p.1 < few_w * few_h * bytes) {
            to.width = 0;
            return true;
        }
        *to = Raw {
            planes: [planes[0].0, if format == 0 { core::ptr::null() } else { planes[1].0 }, if format == 0 { core::ptr::null() } else { planes[2].0 }],
            strides: [w * bytes, few_w * bytes, few_w * bytes].map(|s| s as isize),
            width: w as i32,
            height: h as i32,
            depth: depth as i32,
            half_x: half_x as i32,
            half_y: half_y as i32,
            matrix: self.colours.0 as i32,
            full: self.colours.1 as i32,
        };
        true
    }
}
