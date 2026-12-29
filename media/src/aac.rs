//! AAC ("low complexity"), the sound in M4A files, also without a box around it (ADTS).
//! Follows ISO/IEC 14496-3. Files with "high efficiency" play without the highest tones,
//! because those are only described in a part that is left out here.

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use crate::aac_codes::{FOR_SCALES, FOR_SPECTRUM};
use crate::mp4::Mp4;
use crate::vorbis::Transform;
use crate::{read_exactly, Facts, Pair, Source};

/// Samples that a packet gives for each channel.
const FRAME: usize = 1024;
const SHORT: usize = 128;
const MAX_CHANNELS: usize = 8;
const DAMAGED: &str = "this AAC file is damaged";

const RATES: [u32; 13] = [96_000, 88_200, 64_000, 48_000, 44_100, 32_000, 24_000, 22_050, 16_000, 12_000, 11_025, 8_000, 7_350];

// The frequencies are divided into bands, which get wider like the ear hears them.
const LONG_96: &[u16] = &[
    0, 4, 8, 12, 16, 20, 24, 28, 32, 36, 40, 44, 48, 52, 56, 64, 72, 80, 88, 96, 108, 120, 132, 144, 156, 172, 188, 212, 240,
    276, 320, 384, 448, 512, 576, 640, 704, 768, 832, 896, 960, 1024,
];
const LONG_64: &[u16] = &[
    0, 4, 8, 12, 16, 20, 24, 28, 32, 36, 40, 44, 48, 52, 56, 64, 72, 80, 88, 100, 112, 124, 140, 156, 172, 192, 216, 240, 268,
    304, 344, 384, 424, 464, 504, 544, 584, 624, 664, 704, 744, 784, 824, 864, 904, 944, 984, 1024,
];
const LONG_48: &[u16] = &[
    0, 4, 8, 12, 16, 20, 24, 28, 32, 36, 40, 48, 56, 64, 72, 80, 88, 96, 108, 120, 132, 144, 160, 176, 196, 216, 240, 264, 292,
    320, 352, 384, 416, 448, 480, 512, 544, 576, 608, 640, 672, 704, 736, 768, 800, 832, 864, 896, 928, 1024,
];
const LONG_32: &[u16] = &[
    0, 4, 8, 12, 16, 20, 24, 28, 32, 36, 40, 48, 56, 64, 72, 80, 88, 96, 108, 120, 132, 144, 160, 176, 196, 216, 240, 264, 292,
    320, 352, 384, 416, 448, 480, 512, 544, 576, 608, 640, 672, 704, 736, 768, 800, 832, 864, 896, 928, 960, 992, 1024,
];
const LONG_24: &[u16] = &[
    0, 4, 8, 12, 16, 20, 24, 28, 32, 36, 40, 44, 52, 60, 68, 76, 84, 92, 100, 108, 116, 124, 136, 148, 160, 172, 188, 204, 220,
    240, 260, 284, 308, 336, 364, 396, 432, 468, 508, 552, 600, 652, 704, 768, 832, 896, 960, 1024,
];
const LONG_16: &[u16] = &[
    0, 8, 16, 24, 32, 40, 48, 56, 64, 72, 80, 88, 100, 112, 124, 136, 148, 160, 172, 184, 196, 212, 228, 244, 260, 280, 300,
    320, 344, 368, 396, 424, 456, 492, 532, 572, 616, 664, 716, 772, 832, 896, 960, 1024,
];
const LONG_8: &[u16] = &[
    0, 12, 24, 36, 48, 60, 72, 84, 96, 108, 120, 132, 144, 156, 172, 188, 204, 220, 236, 252, 268, 288, 308, 328, 348, 372, 396,
    420, 448, 476, 508, 544, 580, 620, 664, 712, 764, 820, 880, 944, 1024,
];
const SHORT_64: &[u16] = &[0, 4, 8, 12, 16, 20, 24, 32, 40, 48, 64, 92, 128];
const SHORT_48: &[u16] = &[0, 4, 8, 12, 16, 20, 28, 36, 44, 56, 68, 80, 96, 112, 128];
const SHORT_24: &[u16] = &[0, 4, 8, 12, 16, 20, 24, 28, 36, 44, 52, 64, 76, 92, 108, 128];
const SHORT_16: &[u16] = &[0, 4, 8, 12, 16, 20, 24, 28, 32, 40, 48, 60, 72, 88, 108, 128];
const SHORT_8: &[u16] = &[0, 4, 8, 12, 16, 20, 24, 28, 36, 44, 52, 60, 72, 88, 108, 128];

/// For each of [`RATES`]: bands of long and short blocks, and up to which ones the shape of
/// the sound in time is kept (see [`Shaping`]).
const BANDS: [(&[u16], &[u16], usize, usize); 13] = [
    (LONG_96, SHORT_64, 31, 9),
    (LONG_96, SHORT_64, 31, 9),
    (LONG_64, SHORT_64, 34, 10),
    (LONG_48, SHORT_48, 40, 14),
    (LONG_48, SHORT_48, 42, 14),
    (LONG_32, SHORT_48, 51, 14),
    (LONG_24, SHORT_24, 46, 14),
    (LONG_24, SHORT_24, 46, 14),
    (LONG_16, SHORT_16, 42, 14),
    (LONG_16, SHORT_16, 42, 14),
    (LONG_16, SHORT_16, 42, 14),
    (LONG_8, SHORT_8, 39, 14),
    (LONG_8, SHORT_8, 39, 14),
];

/// Reads from the highest bit of each byte on.
struct Bits<'a> {
    data: &'a [u8],
    at: usize,
}

impl Bits<'_> {
    fn flag(&mut self) -> Option<bool> {
        let byte = self.data.get(self.at / 8)?;
        let bit = byte & 0x80 >> (self.at % 8) != 0;
        self.at += 1;
        Some(bit)
    }

    /// Up to 24.
    fn take(&mut self, count: usize) -> Option<usize> {
        let end = self.at + count;
        if end > self.data.len() * 8 {
            return None;
        }
        let from = self.at / 8;
        let word = (0..4).fold(0u32, |n, i| n << 8 | *self.data.get(from + i).unwrap_or(&0) as u32);
        let n = ((word << (self.at % 8)) as u64) << count >> 32;
        self.at = end;
        Some(n as usize)
    }

    fn skip(&mut self, count: usize) -> Option<()> {
        self.at = self.at.checked_add(count).filter(|a| *a <= self.data.len() * 8)?;
        Some(())
    }
}

/// Which number a code stands for: at each step the next bit chooses.
struct Book(Vec<[u16; 2]>);

const LEAF: u16 = 0x8000;

impl Book {
    fn new(codes: &[u32]) -> Self {
        let mut steps = vec![[0; 2]];
        for (value, code) in codes.iter().enumerate() {
            let len = code.ilog2();
            let mut at = 0;
            for i in (0..len).rev() {
                let bit = (code >> i & 1) as usize;
                if i == 0 {
                    steps[at][bit] = LEAF | value as u16;
                } else {
                    if steps[at][bit] == 0 {
                        steps[at][bit] = steps.len() as u16;
                        steps.push([0; 2]);
                    }
                    at = steps[at][bit] as usize;
                }
            }
        }
        Self(steps)
    }

    fn read(&self, bits: &mut Bits) -> Option<usize> {
        let mut at = 0;
        loop {
            let next = self.0[at][bits.flag()? as usize];
            if next & LEAF != 0 {
                return Some((next & !LEAF) as usize);
            }
            at = next as usize;
        }
    }
}

/// How the numbers of a band are written.
const SILENT: u8 = 0;
const NOISE: u8 = 13;
/// Taken from the left channel, turned around or not.
const AS_LEFT_TURNED: u8 = 14;
const AS_LEFT: u8 = 15;

/// How a packet is divided in time. Sudden sounds are in eight short blocks.
#[derive(Clone)]
struct Layout {
    kind: u8,
    /// Which of the two windows.
    shape: usize,
    bands: usize,
    /// Neighbouring short blocks can share what is said about them: first one, and how many.
    groups: Vec<(usize, usize)>,
}

const START: u8 = 1;
const EIGHT: u8 = 2;
const STOP: u8 = 3;

impl Layout {
    fn read(bits: &mut Bits, rate: usize) -> Option<Self> {
        if bits.flag()? {
            return None;
        }
        let kind = bits.take(2)? as u8;
        let shape = bits.flag()? as usize;
        let mut groups = vec![(0, 1)];
        let bands;
        if kind == EIGHT {
            bands = bits.take(4)?;
            for i in 1..8 {
                match bits.flag()? {
                    true => groups.last_mut()?.1 += 1,
                    false => groups.push((i, 1)),
                }
            }
        } else {
            bands = bits.take(6)?;
            if bits.flag()? {
                return None; // Prediction is not part of "low complexity".
            }
        }
        let own = Self { kind, shape, bands, groups };
        (bands < own.edges(rate).len()).then_some(own)
    }

    fn edges(&self, rate: usize) -> &'static [u16] {
        if self.kind == EIGHT { BANDS[rate].1 } else { BANDS[rate].0 }
    }

    /// Group, first block, number of blocks and band of everything there is.
    fn each(&self) -> impl Iterator<Item = (usize, usize, usize, usize)> + '_ {
        let groups = self.groups.iter().enumerate();
        groups.flat_map(|(g, (first, count))| (0..self.bands).map(move |band| (g, *first, *count, band)))
    }
}

/// A filter over the frequencies, which keeps the shape of the sound in time ("TNS").
struct Shaping {
    block: usize,
    bands: usize,
    backwards: bool,
    factors: Vec<f32>,
    /// The band after the last one it is for.
    end: usize,
}

struct Channel {
    layout: Layout,
    /// For each group, up to 64 bands.
    kinds: Vec<u8>,
    scales: Vec<f32>,
    shaping: Vec<Shaping>,
    /// The frequencies, one short block after the other.
    lines: Vec<f32>,
}

struct Books {
    scales: Book,
    spectrum: Vec<Book>,
}

/// The four thirds power, by which large numbers get coarser.
fn grown(n: i32) -> f32 {
    let size = n.unsigned_abs() as f32;
    let size = size * libm::cbrtf(size);
    if n < 0 { -size } else { size }
}

fn power(quarters: i32) -> f32 {
    libm::exp2f(quarters as f32 / 4.0)
}

impl Channel {
    fn read(bits: &mut Bits, books: &Books, rate: usize, layout: Option<&Layout>, random: &mut u32) -> Option<Self> {
        let loudness = bits.take(8)? as i32;
        let layout = match layout {
            Some(shared) => shared.clone(),
            None => Layout::read(bits, rate)?,
        };
        let is_short = layout.kind == EIGHT;
        let edges = layout.edges(rate);
        let kinds = Self::kinds(bits, &layout)?;
        let mut own = Self { scales: vec![0.0; kinds.len()], kinds, shaping: Vec::new(), lines: vec![0.0; FRAME], layout };
        own.scales(bits, books, loudness)?;

        let mut pulses = Vec::new();
        if bits.flag()? {
            let count = bits.take(2)? + 1;
            let mut at = *edges.get(bits.take(6)?)? as usize;
            for _ in 0..count {
                at += bits.take(5)?;
                pulses.push((at, bits.take(4)? as i32));
            }
            if is_short || at >= FRAME {
                return None;
            }
        }
        if bits.flag()? {
            own.shaping(bits, edges.len() - 1)?;
        }
        if bits.flag()? {
            return None; // Another kind of AAC.
        }

        let mut numbers = [0i32; FRAME];
        for (g, first, count, band) in own.layout.each() {
            let (kind, scale) = (own.kinds[g * 64 + band], own.scales[g * 64 + band]);
            for block in first..first + count {
                let range = block * SHORT + edges[band] as usize..block * SHORT + edges[band + 1] as usize;
                let lines = &mut own.lines[range.clone()];
                match kind {
                    1..=11 => {
                        spectrum(bits, &books.spectrum[kind as usize - 1], kind, &mut numbers[range.clone()])?;
                        for (at, more) in pulses.iter().filter(|p| range.contains(&p.0)) {
                            numbers[*at] += if numbers[*at] > 0 { *more } else { -*more };
                        }
                        lines.iter_mut().zip(&numbers[range]).for_each(|(l, n)| *l = grown(*n) * scale);
                    }
                    NOISE => {
                        for line in lines.iter_mut() {
                            *random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                            *line = (*random as i32 >> 16) as f32;
                        }
                        let energy: f32 = lines.iter().map(|l| l * l).sum();
                        let scale = scale / libm::sqrtf(energy.max(1.0));
                        lines.iter_mut().for_each(|l| *l *= scale);
                    }
                    _ => {}
                }
            }
        }
        Some(own)
    }

    fn kinds(bits: &mut Bits, layout: &Layout) -> Option<Vec<u8>> {
        let mut kinds = vec![SILENT; layout.groups.len() * 64];
        let len_bits = if layout.kind == EIGHT { 3 } else { 5 };
        for group in kinds.chunks_exact_mut(64) {
            let mut band = 0;
            while band < layout.bands {
                let kind = bits.take(4)? as u8;
                let mut end = band;
                loop {
                    let more = bits.take(len_bits)?;
                    end += more;
                    if more < (1 << len_bits) - 1 {
                        break;
                    }
                }
                if kind == 12 || end > layout.bands {
                    return None;
                }
                group[band..end].fill(kind);
                band = end;
            }
        }
        Some(kinds)
    }

    /// How loud each band is, as the difference to the one before.
    fn scales(&mut self, bits: &mut Bits, books: &Books, loudness: i32) -> Option<()> {
        let (mut normal, mut noise, mut left) = (loudness, loudness - 90, 0);
        let mut first_noise = true;
        for (g, _, _, band) in self.layout.each() {
            let kind = self.kinds[g * 64 + band];
            if kind == SILENT {
                continue;
            }
            let change = if kind == NOISE && core::mem::take(&mut first_noise) {
                bits.take(9)? as i32 - 256
            } else {
                books.scales.read(bits)? as i32 - 60
            };
            let (value, start) = match kind {
                NOISE => (&mut noise, 0),
                AS_LEFT | AS_LEFT_TURNED => (&mut left, 0),
                _ => (&mut normal, 100),
            };
            *value += change;
            if !(-255..=255).contains(value) {
                return None;
            }
            let quarters = if start == 0 && kind != NOISE { -*value } else { *value - start };
            self.scales[g * 64 + band] = power(quarters);
        }
        Some(())
    }

    fn shaping(&mut self, bits: &mut Bits, all_bands: usize) -> Option<()> {
        let is_short = self.layout.kind == EIGHT;
        let (count_bits, bands_bits, order_bits) = if is_short { (1, 4, 3) } else { (2, 6, 5) };
        for block in 0..if is_short { 8 } else { 1 } {
            let mut end = all_bands;
            let count = bits.take(count_bits)?;
            let fine = count > 0 && bits.flag()?;
            for _ in 0..count {
                let bands = bits.take(bands_bits)?;
                let order = bits.take(order_bits)?;
                if order > 20 {
                    return None;
                }
                let (mut backwards, mut factors) = (false, Vec::<f32>::new());
                if order > 0 {
                    backwards = bits.flag()?;
                    let width = if fine { 4 } else { 3 };
                    let written = width - bits.flag()? as usize;
                    for _ in 0..order {
                        let n = bits.take(written)? as i32;
                        let n = if n >> (written - 1) != 0 { n - (1 << written) } else { n };
                        let steps = (1 << (width - 1)) as f32 + if n < 0 { 0.5 } else { -0.5 };
                        let new = libm::sinf(n as f32 * core::f32::consts::FRAC_PI_2 / steps);
                        // Each one changes those before it.
                        let old = factors.clone();
                        factors.iter_mut().zip(old.iter().rev()).for_each(|(f, o)| *f += new * o);
                        factors.push(new);
                    }
                }
                let start = end.saturating_sub(bands);
                self.shaping.push(Shaping { block, bands: start, backwards, factors, end });
                end = start;
            }
        }
        Some(())
    }

    fn shape(&mut self, rate: usize) {
        let edges = self.layout.edges(rate);
        let most = if self.layout.kind == EIGHT { BANDS[rate].3 } else { BANDS[rate].2 };
        let place = |band: usize| edges[band.min(most).min(self.layout.bands)] as usize;
        for s in &self.shaping {
            let lines = &mut self.lines[s.block * SHORT..][place(s.bands)..place(s.end)];
            let len = lines.len();
            for i in 0..len {
                let at = |i: usize| if s.backwards { len - 1 - i } else { i };
                let before = s.factors.iter().take(i).enumerate();
                let sum: f32 = before.map(|(j, f)| f * lines[at(i - 1 - j)]).sum();
                lines[at(i)] -= sum;
            }
        }
    }
}

/// Reads the numbers of a band, four or two with each code.
fn spectrum(bits: &mut Bits, book: &Book, kind: u8, out: &mut [i32]) -> Option<()> {
    // How many different numbers there are, and which one is the lowest.
    let (count, base, lowest) = match kind {
        1 | 2 => (4, 3, -1),
        3 | 4 => (4, 3, 0),
        5 | 6 => (2, 9, -4),
        7 | 8 => (2, 8, 0),
        9 | 10 => (2, 13, 0),
        _ => (2, 17, 0),
    };
    for some in out.chunks_exact_mut(count) {
        let mut code = book.read(bits)? as i32;
        for n in some.iter_mut().rev() {
            *n = code % base + lowest;
            code /= base;
        }
        if lowest < 0 {
            continue;
        }
        let mut turned = [false; 4];
        for (n, turned) in some.iter().zip(&mut turned) {
            *turned = *n != 0 && bits.flag()?;
        }
        for (n, turned) in some.iter_mut().zip(turned) {
            if kind == 11 && *n == 16 {
                let mut len = 4;
                while bits.flag()? {
                    len += 1;
                    if len > 12 {
                        return None;
                    }
                }
                *n = (1 << len) + bits.take(len)? as i32;
            }
            if turned {
                *n = -*n;
            }
        }
    }
    Some(())
}

/// Two channels that were packed together.
fn read_pair(bits: &mut Bits, books: &Books, rate: usize, random: &mut u32) -> Option<[Channel; 2]> {
    let mut shared = None;
    // For each band, whether these are the middle and the difference.
    let (mut middle, mut chosen) = (vec![false; 8 * 64], false);
    if bits.flag()? {
        let layout = Layout::read(bits, rate)?;
        match bits.take(2)? {
            0 => {}
            1 => {
                chosen = true;
                for (g, _, _, band) in layout.each() {
                    middle[g * 64 + band] = bits.flag()?;
                }
            }
            2 => middle.fill(true),
            _ => return None,
        }
        shared = Some(layout);
    }
    let mut left = Channel::read(bits, books, rate, shared.as_ref(), random)?;
    let mut right = Channel::read(bits, books, rate, shared.as_ref(), random)?;
    let Some(layout) = shared else { return Some([left, right]) };
    let edges = layout.edges(rate);
    for (g, first, count, band) in layout.each() {
        let i = g * 64 + band;
        let (a, b) = (left.kinds[i], right.kinds[i]);
        for block in first..first + count {
            let range = block * SHORT + edges[band] as usize..block * SHORT + edges[band + 1] as usize;
            let both = left.lines[range.clone()].iter_mut().zip(&mut right.lines[range]);
            if matches!(b, AS_LEFT | AS_LEFT_TURNED) {
                let turned = (b == AS_LEFT_TURNED) != (chosen && middle[i]);
                let scale = if turned { -right.scales[i] } else { right.scales[i] };
                both.for_each(|(l, r)| *r = *l * scale);
            } else if middle[i] && (a, b) == (NOISE, NOISE) {
                // The same noise in both.
                let scale = right.scales[i] / left.scales[i];
                both.for_each(|(l, r)| *r = *l * scale);
            } else if middle[i] && a != NOISE && b != NOISE {
                both.for_each(|(l, r)| (*l, *r) = (*l + *r, *l - *r));
            }
        }
    }
    Some([left, right])
}

/// What of a channel goes on in the next packet.
#[derive(Clone)]
struct Tail {
    lines: Vec<f32>,
    shape: usize,
}

pub struct Decoder {
    /// Index in [`RATES`].
    rate: usize,
    books: Books,
    long: Transform,
    short: Transform,
    /// The rising halves of the two windows, for long and short blocks.
    windows: [[Vec<f32>; 2]; 2],
    tails: Vec<Tail>,
    random: u32,
    wave: Vec<f32>,
}

/// A window that is steeper than a sine.
fn steep(size: usize, alpha: f64) -> Vec<f32> {
    // Of Bessel, as a sum.
    let curve = |x: f64| (1..50).rev().fold(1.0, |sum, n| sum * x / (n * n) as f64 + 1.0);
    let part = |i: usize| {
        let angle = alpha * core::f64::consts::PI / size as f64;
        curve((i * (size - i)) as f64 * angle * angle)
    };
    let all: f64 = (0..=size).map(part).sum();
    let mut sum = 0.0;
    let mut next = |i| {
        sum += part(i);
        libm::sqrt(sum / all) as f32
    };
    (0..size).map(|i| next(i)).collect()
}

impl Decoder {
    /// For what an M4A file says about its sound, and pairs of samples per second.
    pub fn of(config: &[u8]) -> Result<(Self, u32), String> {
        let rate = setup(config).ok_or(DAMAGED)??;
        Ok((Self::new(rate), RATES[rate]))
    }

    /// The next packet does not follow on the last one.
    pub fn restart(&mut self) {
        self.tails.clear();
    }

    /// Like [`Self::packet`], but what is damaged is silent.
    pub fn read(&mut self, data: &[u8], out: &mut Vec<Pair>) {
        let before = out.len();
        if self.packet(data, out).is_none() {
            out.truncate(before);
            out.resize(before + FRAME, [0; 2]);
            self.tails.clear();
        }
    }

    fn new(rate: usize) -> Self {
        let sine = |size: usize| -> Vec<f32> {
            let step = core::f64::consts::FRAC_PI_2 / size as f64;
            (0..size).map(|i| libm::sin((i as f64 + 0.5) * step) as f32).collect()
        };
        Self {
            rate,
            books: Books { scales: Book::new(FOR_SCALES), spectrum: FOR_SPECTRUM.iter().map(|b| Book::new(b)).collect() },
            long: Transform::new(2 * FRAME),
            short: Transform::new(2 * SHORT),
            windows: [[sine(FRAME), sine(SHORT)], [steep(FRAME, 4.0), steep(SHORT, 6.0)]],
            tails: Vec::new(),
            random: 1,
            wave: Vec::new(),
        }
    }

    /// Adds the sound of one packet. `None` if it is damaged.
    fn packet(&mut self, data: &[u8], out: &mut Vec<Pair>) -> Option<()> {
        let mut bits = Bits { data, at: 0 };
        let mut channels = Vec::new();
        // Whether the parts so far were pairs, and whether the last one is only for deep tones.
        let (mut first_is_pair, mut deep) = (false, None);
        loop {
            let part = bits.take(3)?;
            if part == 7 {
                break;
            }
            match part {
                0 | 3 => {
                    bits.skip(4)?;
                    if part == 3 {
                        deep = Some(channels.len());
                    }
                    channels.push(Channel::read(&mut bits, &self.books, self.rate, None, &mut self.random)?);
                }
                1 => {
                    bits.skip(4)?;
                    first_is_pair |= channels.is_empty();
                    channels.extend(read_pair(&mut bits, &self.books, self.rate, &mut self.random)?);
                }
                4 => {
                    bits.skip(4)?;
                    let aligned = bits.flag()?;
                    let mut len = bits.take(8)?;
                    if len == 255 {
                        len += bits.take(8)?;
                    }
                    if aligned {
                        bits.at = bits.at.next_multiple_of(8);
                    }
                    bits.skip(8 * len)?;
                }
                5 => drop(program(&mut bits)?),
                6 => {
                    let mut len = bits.take(4)?;
                    if len == 15 {
                        len += bits.take(8)?.checked_sub(1)?;
                    }
                    bits.skip(8 * len)?;
                }
                _ => return None, // Channels that depend on others are very rare.
            }
            if channels.len() > MAX_CHANNELS {
                return None;
            }
        }
        if channels.is_empty() {
            return None;
        }
        let empty = Tail { lines: vec![0.0; FRAME], shape: 0 };
        self.tails.resize(channels.len(), empty);
        let mut mixed = vec![[0.0f32; 2]; FRAME];
        let count = channels.len() - deep.is_some() as usize;
        for (c, mut channel) in channels.into_iter().enumerate() {
            channel.shape(self.rate);
            let sound = self.sound(c, &channel);
            if deep == Some(c) {
                continue;
            }
            // One in the middle comes first, then pairs; one behind can be the last.
            let from_middle = if first_is_pair { c + 1 } else { c };
            let share = match (count, from_middle) {
                (1, _) => [1.0, 1.0],
                (2, _) => [(c == 0) as u8 as f32, (c == 1) as u8 as f32],
                (_, 0) => [0.7, 0.7],
                (4, 3) if !first_is_pair => [0.5, 0.5],
                (_, 1) => [1.0, 0.0],
                (_, 2) => [0.0, 1.0],
                (_, n) if n % 2 == 1 => [0.7, 0.0],
                _ => [0.0, 0.7],
            };
            for (pair, value) in mixed.iter_mut().zip(sound) {
                pair[0] += value * share[0];
                pair[1] += value * share[1];
            }
        }
        out.extend(mixed.into_iter().map(|pair| pair.map(|v| libm::roundf(v) as i16)));
        Some(())
    }

    /// Turns the frequencies of a channel into sound, which begins in the packet before.
    fn sound(&mut self, c: usize, channel: &Channel) -> Vec<f32> {
        let Layout { kind, shape, .. } = channel.layout;
        let tail = &mut self.tails[c];
        let (old, new) = (&self.windows[tail.shape], &self.windows[shape]);
        const EDGE: usize = (FRAME - SHORT) / 2;
        let mut all = vec![0.0; 2 * FRAME];
        if kind == EIGHT {
            for (i, lines) in channel.lines.chunks_exact(SHORT).enumerate() {
                self.short.run(lines, &mut self.wave);
                let rising = if i == 0 { &old[1] } else { &new[1] };
                let to = &mut all[EDGE + i * SHORT..][..2 * SHORT];
                for j in 0..SHORT {
                    to[j] += self.wave[j] * rising[j] / SHORT as f32;
                    to[2 * SHORT - 1 - j] += self.wave[2 * SHORT - 1 - j] * new[1][j] / SHORT as f32;
                }
            }
        } else {
            self.long.run(&channel.lines, &mut self.wave);
            // Next to short blocks, only a short part gets louder or quieter.
            let edge = |i: usize, is_short: bool, window: &[Vec<f32>; 2]| match i.checked_sub(EDGE) {
                _ if !is_short => window[0][i],
                None => 0.0,
                Some(i) => *window[1].get(i).unwrap_or(&1.0),
            };
            for i in 0..FRAME {
                let j = 2 * FRAME - 1 - i;
                all[i] = self.wave[i] * edge(i, kind == STOP, old) / FRAME as f32;
                all[j] = self.wave[j] * edge(i, kind == START, new) / FRAME as f32;
            }
        }
        let ending = all.split_off(FRAME);
        all.iter_mut().zip(&tail.lines).for_each(|(a, t)| *a += t);
        *tail = Tail { lines: ending, shape };
        all
    }
}

/// A list of channels in an unusual order. Returns how many there are.
fn program(bits: &mut Bits) -> Option<usize> {
    bits.skip(4 + 2 + 4)?;
    let (front, side, back) = (bits.take(4)?, bits.take(4)?, bits.take(4)?);
    let (deep, data, coupled) = (bits.take(2)?, bits.take(3)?, bits.take(4)?);
    for len in [4, 4, 3] {
        if bits.flag()? {
            bits.skip(len)?;
        }
    }
    let mut channels = deep;
    for _ in 0..front + side + back {
        channels += 1 + bits.flag()? as usize;
        bits.skip(4)?;
    }
    bits.skip(4 * deep + 4 * data + 5 * coupled)?;
    bits.at = bits.at.next_multiple_of(8);
    let words = bits.take(8)?;
    bits.skip(8 * words)?;
    Some(channels)
}

/// Reads what an M4A file says about its sound; returns the index of the rate.
fn setup(data: &[u8]) -> Option<Result<usize, String>> {
    let mut bits = Bits { data, at: 0 };
    let kind = |bits: &mut Bits| match bits.take(5)? {
        31 => Some(32 + bits.take(6)?),
        kind => Some(kind),
    };
    let rate = |bits: &mut Bits| match bits.take(4)? {
        15 => {
            let rate = bits.take(24)? as u32;
            RATES.iter().position(|r| *r == rate)
        }
        i => Some(i).filter(|i| *i < RATES.len()),
    };
    let (mut kind_now, own_rate) = (kind(&mut bits)?, rate(&mut bits)?);
    bits.skip(4)?;
    if matches!(kind_now, 5 | 29) {
        rate(&mut bits)?;
        kind_now = kind(&mut bits)?;
    }
    let is_long = !bits.flag()?;
    if kind_now != 2 || !is_long {
        return Some(Err(alloc::format!("this kind of AAC ({kind_now}) cannot be played, only the common one")));
    }
    Some(Ok(own_rate))
}

// --- Without a box ---

/// The head of a packet: size of the head, of all of it, and the index of the rate.
struct Head {
    len: usize,
    size: usize,
    rate: usize,
}

fn head(b: &[u8]) -> Option<Head> {
    let &[0xFF, second, c, d, e, f, g, ..] = b else { return None };
    let size = (d as usize & 3) << 11 | (e as usize) << 3 | f as usize >> 5;
    let len = if second & 1 != 0 { 7 } else { 9 };
    let rate = (c >> 2 & 15) as usize;
    // Several packets with one head are allowed, but nobody makes them.
    let fine = second & 0xF6 == 0xF0 && c >> 6 == 1 && rate < RATES.len() && size > len && g & 3 == 0;
    fine.then_some(Head { len, size, rate })
}

enum Place {
    Plain { start: u64, at: u64, size: u64 },
    Boxed(Mp4),
}

pub struct Aac {
    decoder: Decoder,
    place: Place,
    /// Samples to leave out, and how many follow, if that is known.
    skip: u64,
    left: Option<u64>,
    length: Option<u64>,
    /// What was read of the file, and from where.
    near: (u64, Vec<u8>),
}

/// So much is searched for the next packet at most.
const MAX_SEARCH: u64 = 256 * 1024;

impl Aac {
    /// `None` if it is something else.
    pub fn open(source: &mut impl Source, start: u64) -> Result<Option<(Self, Facts)>, String> {
        let begin = read_exactly(source, start, 8)?;
        let (place, rate) = if crate::mp4::is_mp4(&begin) {
            let mp4 = Mp4::open(source)?;
            let rate = setup(&mp4.config).ok_or(DAMAGED)??;
            (Place::Boxed(mp4), rate)
        } else {
            let Some(first) = head(&begin) else { return Ok(None) };
            // Two of them, because other files can begin like this by chance.
            let next = read_exactly(source, start + first.size as u64, 8)?;
            if !next.is_empty() && head(&next).is_none() {
                return Ok(None);
            }
            (Place::Plain { start, at: start, size: source.size() }, first.rate)
        };
        let mut own = Self { decoder: Decoder::new(rate), place, skip: 0, left: None, length: None, near: (0, Vec::new()) };
        own.length = match &own.place {
            Place::Boxed(mp4) => {
                let most = (mp4.count() * FRAME as u64).saturating_sub(mp4.skip);
                Some(mp4.length.map_or(most, |l| l.min(most)))
            }
            Place::Plain { .. } => own.estimate(source)?,
        };
        own.seek(0);
        let facts = Facts { rate: RATES[rate], length: own.length };
        Ok(Some((own, facts)))
    }

    /// By the first packets, how long all of it may be.
    fn estimate(&mut self, source: &mut impl Source) -> Result<Option<u64>, String> {
        let (mut count, mut bytes) = (0, 0);
        while count < 200 {
            let Some((_, size)) = self.next(source)? else { break };
            count += 1;
            bytes += size as u64 + 7;
        }
        let Place::Plain { start, at, size } = &self.place else { return Ok(None) };
        // A short one was read up to its end.
        let all = if *at >= *size { count } else { (size - start) * count / bytes.max(1) };
        Ok(Some(all * FRAME as u64))
    }

    pub fn seek(&mut self, to: u64) -> u64 {
        self.decoder.tails.clear();
        (self.skip, self.left) = (0, None);
        match &mut self.place {
            Place::Boxed(mp4) => {
                // One packet earlier, because every packet needs the one before.
                let place = to + mp4.skip;
                let packet = (place / FRAME as u64).saturating_sub(1);
                mp4.go_to(packet);
                self.skip = place - packet * FRAME as u64;
                self.left = self.length.map(|l| l.saturating_sub(to));
            }
            Place::Plain { start, at, size } => {
                let part = to as u128 * (*size - *start) as u128 / self.length.unwrap_or(0).max(1) as u128;
                *at = *start + part as u64;
            }
        }
        to
    }

    /// Some bytes of the file, fewer at its end.
    fn bytes(&mut self, source: &mut impl Source, at: u64, len: usize) -> Result<&[u8], String> {
        // The place may be any number that a file says.
        let end = at.checked_add(len as u64).filter(|_| at <= source.size()).ok_or("the file is damaged")?;
        if at < self.near.0 || end > self.near.0 + self.near.1.len() as u64 {
            self.near = (at, read_exactly(source, at, len.max(8192))?);
        }
        let from = (at - self.near.0) as usize;
        Ok(&self.near.1[from..self.near.1.len().min(from + len)])
    }

    /// Where the next packet is, without its head.
    fn next(&mut self, source: &mut impl Source) -> Result<Option<(u64, usize)>, String> {
        let Place::Plain { at, size, .. } = self.place else {
            let Place::Boxed(mp4) = &mut self.place else { return Ok(None) };
            return Ok(mp4.packet());
        };
        for here in at..size.min(at + MAX_SEARCH) {
            let Some(found) = head(self.bytes(source, here, 8)?) else { continue };
            let end = here + found.size as u64;
            // After a jump, only two in a row are certain.
            if here != at && end < size && head(self.bytes(source, end, 8)?).is_none() {
                continue;
            }
            if let Place::Plain { at, .. } = &mut self.place {
                *at = end;
            }
            return Ok(Some((here + found.len as u64, found.size - found.len)));
        }
        Ok(None)
    }

    /// One packet. Damaged ones are silent.
    pub fn read(&mut self, source: &mut impl Source, out: &mut Vec<Pair>) -> Result<bool, String> {
        /// More than eight channels can need.
        const MAX_PACKET: usize = 16 * 1024;
        if self.left == Some(0) {
            return Ok(false);
        }
        let Some((at, size)) = self.next(source)? else { return Ok(false) };
        let data = self.bytes(source, at, size.min(MAX_PACKET))?.to_vec();
        let before = out.len();
        self.decoder.read(&data, out);
        let skip = self.skip.min(FRAME as u64);
        self.skip -= skip;
        out.drain(before..before + skip as usize);
        if let Some(left) = &mut self.left {
            out.truncate(before + (*left).min((out.len() - before) as u64) as usize);
            *left -= (out.len() - before) as u64;
        }
        Ok(true)
    }
}
