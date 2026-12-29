//! Finds the pictures in the files of films: AV1, VP8, VP9, H.264 and H.265 in WebM and MP4. They are only
//! taken out here; decoding them is done elsewhere.

use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;

use crate::mp4::{is_mp4, Pictures};
use crate::pieces::{About, Kind};
use crate::stream::{Place, Shared, Step};
use crate::units::Setup;
use crate::webm::{self, Block, Webm};
use crate::{read_exactly, Source};

/// Larger than any that are meant to be shown in time.
const MAX_PACKET: usize = 16 << 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Codec {
    Av1,
    Vp8,
    Vp9,
    H264,
    H265,
}

enum Inner {
    Webm(Webm),
    Mp4(Pictures),
    /// `true`: what comes next is not there yet.
    Stream(Shared, Place, bool),
}

pub struct Movie {
    pub codec: Codec,
    /// As the file says it.
    pub size: (u32, u32),
    /// In milliseconds.
    pub length: Option<u64>,
    setup: Setup,
    inner: Inner,
}

/// One packet, that is, mostly one picture. They come in the order in which they are decoded,
/// which is not always that of their times.
pub type Packet = Block;

impl Movie {
    /// `None` if there are no pictures in it.
    pub fn open(source: &mut impl Source) -> Result<Option<Self>, String> {
        let start = read_exactly(source, 0, 12)?;
        if webm::is_webm(&start) {
            let Some((webm, track)) = Webm::open(source, webm::PICTURES)? else { return Ok(None) };
            if track.is_wrapped {
                return Err("the pictures of this film are protected".into());
            }
            let codec = match &track.codec[..] {
                "V_AV1" => Codec::Av1,
                "V_VP8" => Codec::Vp8,
                "V_VP9" => Codec::Vp9,
                "V_MPEG4/ISO/AVC" => Codec::H264,
                "V_MPEGH/ISO/HEVC" => Codec::H265,
                _ => return Err(UNKNOWN.into()),
            };
            return Self::new(codec, track.size, webm.length, &track.config, Inner::Webm(webm)).map(Some);
        }
        if !is_mp4(&start) {
            return Ok(None);
        }
        let Some((pictures, what)) = Pictures::open(source)? else { return Ok(None) };
        let codec = match &what.kind {
            b"av01" => Codec::Av1,
            b"vp08" => Codec::Vp8,
            b"vp09" => Codec::Vp9,
            b"avc1" | b"avc3" => Codec::H264,
            b"hvc1" | b"hev1" => Codec::H265,
            b"encv" => return Err("the pictures of this film are protected".into()),
            _ => return Err(UNKNOWN.into()),
        };
        Self::new(codec, what.size, pictures.length, &what.config, Inner::Mp4(pictures)).map(Some)
    }

    /// What is put in there while it plays. `about`: as it is at the start.
    pub fn of_stream(about: &Rc<About>, frames: Shared) -> Option<Self> {
        let Kind::Pictures(codec) = about.kind else { return None };
        Some(Self { codec, size: about.size, length: None, setup: Setup::default(), inner: Inner::Stream(frames, Place::default(), false) })
    }

    /// What comes next has not arrived yet.
    pub fn waits(&self) -> bool {
        match &self.inner {
            Inner::Stream(frames, _, waits) => *waits || !frames.borrow().ended,
            _ => false,
        }
    }

    /// Which decoder a packet needs, and how large its pictures are. In a stream, that can
    /// change.
    pub fn kind_of(&self, packet: &Packet) -> (Codec, (u32, u32)) {
        if let Inner::Stream(frames, ..) = &self.inner {
            if let Some(about) = frames.borrow().get(packet.at).map(|f| f.about.clone()) {
                if let Kind::Pictures(codec) = about.kind {
                    return (codec, about.size);
                }
            }
        }
        (self.codec, self.size)
    }

    fn new(codec: Codec, size: (u32, u32), length: Option<u64>, config: &[u8], inner: Inner) -> Result<Self, String> {
        let setup = Setup::of(codec, config).ok_or("what describes the pictures of this film is damaged")?;
        Ok(Self { codec, size, length, setup, inner })
    }

    pub fn next(&mut self, source: &mut impl Source) -> Result<Option<Packet>, String> {
        match &mut self.inner {
            Inner::Webm(w) => w.next(source),
            Inner::Mp4(m) => Ok(m.next()),
            Inner::Stream(frames, place, waits) => {
                let frames = frames.borrow();
                let step = frames.next(place);
                *waits = step == Step::Wait;
                let Step::Take(time) = step else { return Ok(None) };
                Ok(frames.get(time).map(|f| Block { time: f.shown / 1000, is_key: f.is_key, at: time, len: f.data.len() }))
            }
        }
    }

    /// What the decoder gets. Empty if it is too large or not all there.
    pub fn load(&self, source: &mut impl Source, packet: &Packet) -> Result<Vec<u8>, String> {
        if let Inner::Stream(frames, ..) = &self.inner {
            // It can have been taken away meanwhile.
            return Ok(match frames.borrow().get(packet.at) {
                Some(f) => f.about.setup.packet(&f.data, f.is_key),
                None => Vec::new(),
            });
        }
        if packet.len > MAX_PACKET || packet.at.saturating_add(packet.len as u64) > source.size() {
            return Ok(Vec::new());
        }
        let data = read_exactly(source, packet.at, packet.len)?;
        Ok(self.setup.packet(&data, packet.is_key))
    }

    /// To the last picture with which one can start and that is not later than this.
    pub fn seek(&mut self, source: &mut impl Source, ms: u64) -> Result<(), String> {
        match &mut self.inner {
            Inner::Webm(w) => w.seek(source, ms),
            Inner::Mp4(m) => {
                m.seek(ms);
                Ok(())
            }
            Inner::Stream(_, place, waits) => {
                (*place, *waits) = (Place::new(ms.saturating_mul(1000)), false);
                Ok(())
            }
        }
    }
}

const UNKNOWN: &str = "films of this kind cannot be shown, only AV1, VP8, VP9, H.264 and H.265";
