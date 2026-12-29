//! Vorbis, the sound in most OGG files. Follows the "Vorbis I specification" of Xiph.Org.

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use crate::ogg::Ogg;
use crate::{Facts, Pair, Source};

/// Damaged files could ask for much more memory than any real one needs.
const MAX_NUMBERS: usize = 1 << 20;
const MAX_CHANNELS: usize = 8;

/// Reads from the lowest bit of each byte on. `None` at the end, which is not always a mistake.
struct Bits<'a> {
    data: &'a [u8],
    at: usize,
}

impl Bits<'_> {
    /// Up to 32.
    fn take(&mut self, count: u32) -> Option<u32> {
        let end = self.at + count as usize;
        if end > self.data.len() * 8 {
            self.at = self.data.len() * 8;
            return None;
        }
        let n = self.look() & ((1u64 << count) - 1);
        self.at = end;
        Some(n as u32)
    }

    /// At least the next 32 bits, with zeros after the end.
    fn look(&self) -> u64 {
        let from = self.at / 8;
        let word = match self.data.get(from..from + 8) {
            Some(b) => u64::from_le_bytes(b.try_into().expect("8 bytes")),
            None => self.data[from.min(self.data.len())..].iter().rev().fold(0, |n, b| n << 8 | *b as u64),
        };
        word >> (self.at % 8)
    }

    fn flag(&mut self) -> Option<bool> {
        self.take(1).map(|b| b != 0)
    }

    fn usize(&mut self, count: u32) -> Option<usize> {
        self.take(count).map(|n| n as usize)
    }
}

/// How many bits a number needs.
fn width(n: usize) -> u32 {
    usize::BITS - n.leading_zeros()
}

/// Bits that are looked up at once.
const FAST: u32 = 9;
const LEAF: u32 = 1 << 31;
/// A code that means nothing.
const NONE: u32 = u32::MAX;

struct Book {
    dimensions: usize,
    /// For the next bits: a leaf (its entry and the number of bits used) or a place in `tree`.
    fast: Vec<(u32, u8)>,
    /// For a zero and a one: the next place, or an entry with [`LEAF`].
    tree: Vec<[u32; 2]>,
    /// `dimensions` numbers for each entry, if it stands for numbers.
    values: Vec<f32>,
}

impl Book {
    fn read(bits: &mut Bits, budget: &mut usize) -> Option<Self> {
        if bits.take(24)? != 0x56_4342 {
            return None;
        }
        let dimensions = bits.usize(16)?;
        let entries = bits.usize(24)?;
        *budget = budget.checked_sub(entries)?;
        let mut lengths = vec![0u8; entries];
        if bits.flag()? {
            let (mut at, mut length) = (0, bits.take(5)? as u8 + 1);
            while at < entries {
                let count = bits.usize(width(entries - at))?;
                lengths.get_mut(at..at + count)?.fill(length);
                at += count;
                length += 1;
                if length > 33 {
                    return None;
                }
            }
        } else {
            let sparse = bits.flag()?;
            for l in &mut lengths {
                if !sparse || bits.flag()? {
                    *l = bits.take(5)? as u8 + 1;
                }
            }
        }
        if lengths.contains(&33) {
            return None;
        }
        let tree = tree(&lengths)?;
        let fast = (0..1u32 << FAST).map(|code| {
            let mut at = 0;
            for bit in 0..FAST {
                at = tree[at as usize][(code >> bit & 1) as usize];
                if at & LEAF != 0 {
                    return (at, bit as u8 + 1);
                }
            }
            (at, FAST as u8)
        }).collect();
        let values = Self::values(bits, dimensions, entries, budget)?;
        Some(Self { dimensions, fast, tree, values })
    }

    fn values(bits: &mut Bits, dimensions: usize, entries: usize, budget: &mut usize) -> Option<Vec<f32>> {
        let kind = bits.take(4)?;
        if kind == 0 {
            return Some(Vec::new());
        }
        let (least, step) = (float(bits.take(32)?), float(bits.take(32)?));
        let size = bits.take(4)? + 1;
        let adds_up = bits.flag()?;
        let all = entries.checked_mul(dimensions).filter(|a| *a > 0)?;
        *budget = budget.checked_sub(all)?;
        let count = match kind {
            1 => {
                // The largest number that fits in all dimensions.
                let fits = |n: usize| (0..dimensions).try_fold(1usize, |p, _| p.checked_mul(n)).is_some_and(|p| p <= entries);
                (1..=entries).take_while(|n| *n == 1 || fits(*n)).last()?
            }
            2 => all,
            _ => return None,
        };
        let numbers = (0..count).map(|_| bits.take(size)).collect::<Option<Vec<u32>>>()?;
        let mut values = Vec::with_capacity(all);
        for entry in 0..entries {
            let (mut last, mut rest) = (0.0, entry);
            for d in 0..dimensions {
                let n = if kind == 1 { rest % count } else { entry * dimensions + d };
                rest /= count;
                let value = numbers[n] as f32 * step + least + last;
                if adds_up {
                    last = value;
                }
                values.push(value);
            }
        }
        Some(values)
    }

    fn entry(&self, bits: &mut Bits) -> Option<usize> {
        let next = bits.look();
        let (mut at, mut used) = self.fast[(next & ((1 << FAST) - 1)) as usize];
        while at & LEAF == 0 {
            at = self.tree[at as usize][(next >> used & 1) as usize];
            used += 1;
        }
        bits.at += used as usize;
        if at == NONE || bits.at > bits.data.len() * 8 {
            bits.at = bits.data.len() * 8;
            return None;
        }
        Some((at & !LEAF) as usize)
    }

    fn numbers(&self, bits: &mut Bits) -> Option<&[f32]> {
        let entry = self.entry(bits)?;
        self.values.get(entry * self.dimensions..(entry + 1) * self.dimensions)
    }
}

fn float(n: u32) -> f32 {
    let value = (n & 0x1F_FFFF) as f64 * libm::pow(2.0, (n >> 21 & 0x3FF) as f64 - 788.0);
    (if n >> 31 != 0 { -value } else { value }) as f32
}

/// Every entry gets the first free code of its length.
fn tree(lengths: &[u8]) -> Option<Vec<[u32; 2]>> {
    let mut tree = vec![[NONE; 2]];
    let mut free = [0u32; 33];
    let mut used = lengths.iter().enumerate().filter(|(_, l)| **l > 0);
    if let (Some((only, _)), None) = (used.next(), used.next()) {
        tree[0] = [only as u32 | LEAF; 2];
        return Some(tree);
    }
    let mut first = true;
    for (entry, length) in lengths.iter().enumerate().filter(|(_, l)| **l > 0) {
        let length = *length as usize;
        let mut code = 0;
        if core::mem::take(&mut first) {
            (1..=length).for_each(|l| free[l] = 1 << (32 - l));
        } else {
            let at = (1..=length).rev().find(|l| free[*l] != 0)?;
            code = core::mem::take(&mut free[at]);
            (at + 1..=length).for_each(|l| free[l] = code + (1 << (32 - l)));
        }
        let mut at = 0;
        for bit in 0..length {
            let side = (code >> (31 - bit) & 1) as usize;
            if bit + 1 == length {
                tree[at][side] = entry as u32 | LEAF;
            } else {
                if tree[at][side] == NONE {
                    tree[at][side] = tree.len() as u32;
                    tree.push([NONE; 2]);
                }
                at = tree[at][side] as usize;
            }
        }
    }
    Some(tree)
}

#[derive(Default)]
struct FloorClass {
    dimensions: usize,
    /// Bits that say which of `books` is used for each number.
    sub: u32,
    master: usize,
    books: Vec<Option<usize>>,
}

/// The rough shape of the loudness over all frequencies: lines between points.
struct Floor {
    partitions: Vec<usize>,
    classes: Vec<FloorClass>,
    multiplier: usize,
    /// Places of the points, in the order of the file.
    places: Vec<usize>,
    /// The same sorted, as numbers of points.
    order: Vec<usize>,
    /// For each point from the third on: the nearest ones on both sides that come before it.
    near: Vec<(usize, usize)>,
}

impl Floor {
    fn read(bits: &mut Bits, books: usize) -> Option<Self> {
        let partitions = (0..bits.usize(5)?).map(|_| bits.usize(4)).collect::<Option<Vec<_>>>()?;
        let count = partitions.iter().max().map_or(0, |m| m + 1);
        let mut classes = Vec::new();
        for _ in 0..count {
            let mut c = FloorClass { dimensions: bits.usize(3)? + 1, sub: bits.take(2)?, ..Default::default() };
            if c.sub > 0 {
                c.master = bits.usize(8).filter(|b| *b < books)?;
            }
            for _ in 0..1 << c.sub {
                let book = bits.usize(8)?;
                if book > books {
                    return None;
                }
                c.books.push(book.checked_sub(1));
            }
            classes.push(c);
        }
        let multiplier = bits.usize(2)? + 1;
        let size = bits.take(4)?;
        let mut places = vec![0, 1 << size];
        for p in &partitions {
            for _ in 0..classes[*p].dimensions {
                places.push(bits.usize(size)?);
            }
        }
        let mut order: Vec<usize> = (0..places.len()).collect();
        order.sort_by_key(|i| places[*i]);
        if places.len() > 65 || order.windows(2).any(|w| places[w[0]] == places[w[1]]) {
            return None;
        }
        let near = (2..places.len()).map(|i| {
            let before = (0..i).filter(|j| places[*j] < places[i]).max_by_key(|j| places[*j]).unwrap_or(0);
            let after = (0..i).filter(|j| places[*j] > places[i]).min_by_key(|j| places[*j]).unwrap_or(1);
            (before, after)
        }).collect();
        Some(Self { partitions, classes, multiplier, places, order, near })
    }

    /// The heights of the points, those that are not used as `None`. `None` if all is silent.
    fn decode(&self, bits: &mut Bits, books: &[Book]) -> Option<Vec<Option<i32>>> {
        if !bits.flag()? {
            return None;
        }
        let range = [256, 128, 86, 64][self.multiplier - 1];
        let size = width(range as usize - 1);
        let mut all = vec![bits.take(size)? as i32, bits.take(size)? as i32];
        for p in &self.partitions {
            let class = &self.classes[*p];
            let mut which = if class.sub > 0 { books[class.master].entry(bits)? } else { 0 };
            for _ in 0..class.dimensions {
                let book = class.books[which & ((1 << class.sub) - 1)];
                which >>= class.sub;
                all.push(match book {
                    Some(b) => books[b].entry(bits)? as i32,
                    None => 0,
                });
            }
        }
        let mut heights: Vec<Option<i32>> = vec![None; all.len()];
        let mut guessed = all.clone();
        (heights[0], heights[1]) = (Some(all[0]), Some(all[1]));
        for i in 2..all.len() {
            let (a, b) = self.near[i - 2];
            let guess = on_line((self.places[a], guessed[a]), (self.places[b], guessed[b]), self.places[i]);
            let value = all[i];
            guessed[i] = guess;
            if value == 0 {
                continue;
            }
            let (high, low) = (range - guess, guess);
            let room = high.min(low) * 2;
            guessed[i] = if value >= room {
                if high > low { value } else { range - 1 - value }
            } else if value % 2 == 1 {
                guess - (value + 1) / 2
            } else {
                guess + value / 2
            };
            guessed[i] = guessed[i].clamp(0, range - 1);
            heights[i] = Some(guessed[i]);
            // The points around it are used, too.
            for near in [a, b] {
                heights[near] = Some(guessed[near]);
            }
        }
        Some(heights)
    }

    /// Multiplies `out` with the shape.
    fn apply(&self, heights: &[Option<i32>], out: &mut [f32], loudness: &[f32; 256]) {
        let mut last = (0, heights[0].unwrap_or(0) * self.multiplier as i32);
        for i in &self.order[1..] {
            let Some(height) = heights[*i] else { continue };
            let next = (self.places[*i], height * self.multiplier as i32);
            line(last, next, out, loudness);
            last = next;
        }
        let end = last.0.min(out.len());
        out[end..].iter_mut().for_each(|o| *o *= loudness[last.1.clamp(0, 255) as usize]);
    }
}

fn on_line(a: (usize, i32), b: (usize, i32), at: usize) -> i32 {
    let (dy, dx) = (b.1 - a.1, (b.0 - a.0) as i32);
    let off = dy.abs() * (at - a.0) as i32 / dx;
    if dy < 0 { a.1 - off } else { a.1 + off }
}

/// Exactly as the specification draws it, so that rounding is the same everywhere.
fn line(a: (usize, i32), b: (usize, i32), out: &mut [f32], loudness: &[f32; 256]) {
    let (dy, dx) = (b.1 - a.1, (b.0 - a.0) as i32);
    let base = dy / dx;
    let step = if dy < 0 { base - 1 } else { base + 1 };
    let rest = dy.abs() - base.abs() * dx;
    let (mut y, mut error) = (a.1, 0);
    for o in out.iter_mut().take(b.0).skip(a.0) {
        *o *= loudness[y.clamp(0, 255) as usize];
        error += rest;
        if error >= dx {
            error -= dx;
            y += step;
        } else {
            y += base;
        }
    }
}

/// The fine details, which the shape is multiplied with.
struct Residue {
    kind: u32,
    begin: usize,
    end: usize,
    part: usize,
    classes: usize,
    class_book: usize,
    /// For each class and pass.
    books: Vec<[Option<usize>; 8]>,
}

impl Residue {
    fn read(bits: &mut Bits, books: &[Book]) -> Option<Self> {
        let kind = bits.take(16).filter(|k| *k <= 2)?;
        let (begin, end) = (bits.usize(24)?, bits.usize(24)?);
        let part = bits.usize(24)? + 1;
        let classes = bits.usize(6)? + 1;
        let class_book = bits.usize(8).filter(|b| books.get(*b).is_some_and(|b| b.dimensions > 0))?;
        let mut used = Vec::new();
        for _ in 0..classes {
            let low = bits.take(3)?;
            used.push(low | if bits.flag()? { bits.take(5)? << 3 } else { 0 });
        }
        let mut all = Vec::new();
        for passes in used {
            let mut of_class = [None; 8];
            for (_, book) in of_class.iter_mut().enumerate().filter(|(i, _)| passes >> i & 1 != 0) {
                *book = Some(bits.usize(8).filter(|b| books.get(*b).is_some_and(|b| !b.values.is_empty()))?);
            }
            all.push(of_class);
        }
        Some(Self { kind, begin, end, part, classes, class_book, books: all })
    }

    /// Adds to `out`; `None` if the packet ends before, which is allowed.
    fn decode(&self, bits: &mut Bits, books: &[Book], out: &mut [Vec<f32>], silent: &[bool]) -> Option<()> {
        if self.kind == 2 {
            if silent.iter().all(|s| *s) {
                return Some(());
            }
            let count = out.len();
            let mut together = vec![vec![0.0; out[0].len() * count]];
            let done = self.parts(bits, books, &mut together, &[false]);
            for (c, o) in out.iter_mut().enumerate() {
                o.iter_mut().zip(together[0].iter().skip(c).step_by(count)).for_each(|(o, t)| *o = *t);
            }
            return done;
        }
        self.parts(bits, books, out, silent)
    }

    fn parts(&self, bits: &mut Bits, books: &[Book], out: &mut [Vec<f32>], silent: &[bool]) -> Option<()> {
        let size = out.first()?.len();
        let (begin, end) = (self.begin.min(size), self.end.min(size));
        let count = end.saturating_sub(begin) / self.part;
        let class_book = &books[self.class_book];
        let at_once = class_book.dimensions;
        let mut classes = vec![vec![0usize; count + at_once]; out.len()];
        for pass in 0..8 {
            let mut first = 0;
            while first < count {
                if pass == 0 {
                    for (classes, _) in classes.iter_mut().zip(silent).filter(|(_, s)| !**s) {
                        let mut all = class_book.entry(bits)?;
                        for i in (0..at_once).rev() {
                            classes[first + i] = all % self.classes;
                            all /= self.classes;
                        }
                    }
                }
                for part in first..(first + at_once).min(count) {
                    for (c, out) in out.iter_mut().enumerate().filter(|(c, _)| !silent[*c]) {
                        let Some(book) = self.books[classes[c][part]][pass] else { continue };
                        let from = begin + part * self.part;
                        self.add(bits, &books[book], &mut out[from..from + self.part])?;
                    }
                }
                first += at_once;
            }
        }
        Some(())
    }

    fn add(&self, bits: &mut Bits, book: &Book, out: &mut [f32]) -> Option<()> {
        if self.kind == 0 {
            let step = out.len() / book.dimensions;
            for i in 0..step {
                for (d, n) in book.numbers(bits)?.iter().enumerate() {
                    out[i + d * step] += n;
                }
            }
        } else {
            for piece in out.chunks_mut(book.dimensions) {
                piece.iter_mut().zip(book.numbers(bits)?).for_each(|(o, n)| *o += n);
            }
        }
        Some(())
    }
}

struct Mapping {
    /// Pairs of channels that are stored as a size and a direction.
    pairs: Vec<(usize, usize)>,
    /// The part for each channel, and floor and residue for each part.
    parts: Vec<usize>,
    kinds: Vec<(usize, usize)>,
}

impl Mapping {
    fn read(bits: &mut Bits, channels: usize, floors: usize, residues: usize) -> Option<Self> {
        if bits.take(16)? != 0 {
            return None;
        }
        let count = if bits.flag()? { bits.usize(4)? + 1 } else { 1 };
        let mut pairs = Vec::new();
        if bits.flag()? {
            let size = width(channels - 1);
            for _ in 0..bits.usize(8)? + 1 {
                let (a, b) = (bits.usize(size)?, bits.usize(size)?);
                if a == b || a >= channels || b >= channels {
                    return None;
                }
                pairs.push((a, b));
            }
        }
        if bits.take(2)? != 0 {
            return None;
        }
        let mut parts = vec![0; channels];
        if count > 1 {
            for p in &mut parts {
                *p = bits.usize(4).filter(|p| *p < count)?;
            }
        }
        let mut kinds = Vec::new();
        for _ in 0..count {
            bits.take(8)?;
            kinds.push((bits.usize(8).filter(|f| *f < floors)?, bits.usize(8).filter(|r| *r < residues)?));
        }
        Some(Self { pairs, parts, kinds })
    }
}

/// Turns frequencies into sound (an inverse MDCT), for blocks of one size.
pub struct Transform {
    /// Of the block; there are half as many frequencies.
    size: usize,
    turns: Vec<[f32; 2]>,
    /// For the transform inside, which is a common FFT.
    inner: Vec<[f32; 2]>,
    /// The rising half of the window.
    window: Vec<f32>,
    work: Vec<[f32; 2]>,
}

fn turn(part: f64) -> [f32; 2] {
    let angle = -core::f64::consts::TAU * part;
    [libm::cos(angle) as f32, libm::sin(angle) as f32]
}

fn times(a: [f32; 2], b: [f32; 2]) -> [f32; 2] {
    [a[0] * b[0] - a[1] * b[1], a[0] * b[1] + a[1] * b[0]]
}

impl Transform {
    pub fn new(size: usize) -> Self {
        let quarter = size / 4;
        let sine = |x: f64| libm::sin(x * core::f64::consts::FRAC_PI_2);
        let window = |i: usize| {
            let s = sine((i as f64 + 0.5) / (size / 2) as f64);
            sine(s * s) as f32
        };
        Self {
            size,
            turns: (0..quarter).map(|i| turn((i as f64 + 0.125) / size as f64)).collect(),
            inner: (0..quarter / 2).map(|i| turn(i as f64 / quarter as f64)).collect(),
            window: (0..size / 2).map(window).collect(),
            work: vec![[0.0; 2]; quarter],
        }
    }

    pub fn run(&mut self, from: &[f32], out: &mut Vec<f32>) {
        let (half, quarter) = (self.size / 2, self.size / 4);
        let shift = usize::BITS - quarter.trailing_zeros();
        for i in 0..quarter {
            let to = if quarter > 1 { i.reverse_bits() >> shift } else { 0 };
            self.work[to] = times([from[2 * i], from[half - 1 - 2 * i]], self.turns[i]);
        }
        let mut len = 1;
        while len < quarter {
            let step = quarter / (2 * len);
            for block in self.work.chunks_exact_mut(2 * len) {
                let (a, b) = block.split_at_mut(len);
                for (i, (a, b)) in a.iter_mut().zip(b).enumerate() {
                    let t = times(*b, self.inner[i * step]);
                    (*a, *b) = ([a[0] + t[0], a[1] + t[1]], [a[0] - t[0], a[1] - t[1]]);
                }
            }
            len *= 2;
        }
        // Now the frequencies are waves of half a block; the rest of the block mirrors them.
        out.clear();
        out.resize(self.size, 0.0);
        for i in 0..quarter {
            let t = times(self.work[i], self.turns[i]);
            for (at, value) in [(2 * i, t[0]), (half - 1 - 2 * i, -t[1])] {
                if at >= quarter {
                    out[at - quarter] = value;
                } else {
                    out[3 * quarter + at] = -value;
                }
                out[3 * quarter - 1 - at] = -value;
            }
        }
    }
}

struct Setup {
    channels: usize,
    books: Vec<Book>,
    floors: Vec<Floor>,
    residues: Vec<Residue>,
    mappings: Vec<Mapping>,
    /// Whether the block is a long one, and the mapping.
    modes: Vec<(bool, usize)>,
}

impl Setup {
    fn read(data: &[u8], channels: usize) -> Option<Self> {
        let mut bits = Bits { data: data.strip_prefix(b"\x05vorbis")?, at: 0 };
        let bits = &mut bits;
        let mut budget = MAX_NUMBERS;
        let books = (0..bits.usize(8)? + 1).map(|_| Book::read(bits, &mut budget)).collect::<Option<Vec<_>>>()?;
        for _ in 0..bits.take(6)? + 1 {
            bits.take(16)?;
        }
        let floors = (0..bits.usize(6)? + 1).map(|_| {
            // The first kind was only used before the format was finished.
            bits.take(16).filter(|kind| *kind == 1)?;
            Floor::read(bits, books.len())
        }).collect::<Option<Vec<_>>>()?;
        let residues = (0..bits.usize(6)? + 1).map(|_| Residue::read(bits, &books)).collect::<Option<Vec<_>>>()?;
        let mappings = (0..bits.usize(6)? + 1)
            .map(|_| Mapping::read(bits, channels, floors.len(), residues.len()))
            .collect::<Option<Vec<_>>>()?;
        let modes = (0..bits.usize(6)? + 1).map(|_| {
            let long = bits.flag()?;
            bits.take(32).filter(|kinds| *kinds == 0)?;
            Some((long, bits.usize(8).filter(|m| *m < mappings.len())?))
        }).collect::<Option<Vec<_>>>()?;
        bits.flag().filter(|f| *f)?;
        Some(Self { channels, books, floors, residues, mappings, modes })
    }
}

/// Decodes packets, wherever they come from.
pub struct Packets {
    pub rate: u32,
    setup: Setup,
    /// For short and long blocks.
    transforms: [Transform; 2],
    loudness: [f32; 256],
    /// The second half of the last block, for each channel.
    last: Vec<Vec<f32>>,
}

pub struct Vorbis {
    ogg: Ogg,
    packets: Packets,
    /// Where the sound begins in the file.
    start: u64,
    /// Samples made since the start, if that is known.
    made: Option<u64>,
    packet: Vec<u8>,
}

/// The packet with the texts about the music.
pub fn comments(source: &mut impl Source) -> Result<Vec<u8>, String> {
    let (mut ogg, mut packet) = (Ogg::open(source)?, Vec::new());
    ogg.packet(source, &mut packet)?;
    ogg.packet(source, &mut packet)?;
    Ok(packet.strip_prefix(b"\x03vorbis").unwrap_or(&[]).to_vec())
}

impl Packets {
    /// `None` if these first and third packets are not right.
    pub fn new(first: &[u8], third: &[u8]) -> Option<Self> {
        let head = first.strip_prefix(b"\x01vorbis").filter(|h| h.len() >= 23)?;
        let channels = head[4] as usize;
        let rate = u32::from_le_bytes([head[5], head[6], head[7], head[8]]);
        let (short, long) = (head[21] & 15, head[21] >> 4);
        if !(1..=MAX_CHANNELS).contains(&channels) || !(1000..=700_000).contains(&rate) || !(6 <= short && short <= long && long <= 13) {
            return None;
        }
        let setup = Setup::read(third, channels)?;
        let mut loudness = [0.0; 256];
        // From almost nothing to 1 in equal steps for the ear.
        loudness.iter_mut().enumerate().for_each(|(i, l)| *l = libm::pow(1.0649863e-7, (255 - i) as f64 / 255.0) as f32);
        Some(Self { rate, setup, transforms: [Transform::new(1 << short), Transform::new(1 << long)], loudness, last: Vec::new() })
    }

    /// The next one does not follow on the last one.
    pub fn restart(&mut self) {
        self.last.clear();
    }

    /// Damaged ones give nothing.
    pub fn read(&mut self, packet: &[u8], out: &mut Vec<Pair>) {
        if self.block(packet, out).is_none() {
            self.last.clear();
        }
    }

    fn block(&mut self, packet: &[u8], out: &mut Vec<Pair>) -> Option<()> {
        let mut bits = Bits { data: packet, at: 0 };
        if bits.flag()? {
            return Some(()); // Not sound.
        }
        let setup = &self.setup;
        let (long, mapping) = *setup.modes.get(bits.usize(width(setup.modes.len() - 1))?)?;
        // Whether the blocks around it are long.
        let around = if long { [bits.flag()?, bits.flag()?] } else { [false; 2] };
        let mapping = &setup.mappings[mapping];
        let size = self.transforms[long as usize].size;

        let mut shapes = Vec::with_capacity(setup.channels);
        for part in &mapping.parts {
            shapes.push(setup.floors[mapping.kinds[*part].0].decode(&mut bits, &setup.books));
        }
        let mut silent: Vec<bool> = shapes.iter().map(Option::is_none).collect();
        for (a, b) in &mapping.pairs {
            if !silent[*a] || !silent[*b] {
                (silent[*a], silent[*b]) = (false, false);
            }
        }
        let mut waves: Vec<Vec<f32>> = vec![vec![0.0; size / 2]; setup.channels];
        for (part, (_, residue)) in mapping.kinds.iter().enumerate() {
            let own: Vec<usize> = (0..setup.channels).filter(|c| mapping.parts[*c] == part).collect();
            if own.is_empty() {
                continue;
            }
            let mut some: Vec<Vec<f32>> = own.iter().map(|c| core::mem::take(&mut waves[*c])).collect();
            let quiet: Vec<bool> = own.iter().map(|c| silent[*c]).collect();
            setup.residues[*residue].decode(&mut bits, &setup.books, &mut some, &quiet);
            own.iter().zip(some).for_each(|(c, wave)| waves[*c] = wave);
        }
        for (a, b) in mapping.pairs.iter().rev() {
            let (mut first, second) = (core::mem::take(&mut waves[*a]), &mut waves[*b]);
            for (size, side) in first.iter_mut().zip(second) {
                let (s, d) = (*size, *side);
                (*size, *side) = match (s > 0.0, d > 0.0) {
                    (true, true) => (s, s - d),
                    (true, false) => (s + d, s),
                    (false, true) => (s, s + d),
                    (false, false) => (s - d, s),
                };
            }
            waves[*a] = first;
        }

        let mut now = Vec::with_capacity(setup.channels);
        for (c, wave) in waves.iter_mut().enumerate() {
            let mut sound = Vec::new();
            match &shapes[c] {
                Some(heights) => {
                    setup.floors[mapping.kinds[mapping.parts[c]].0].apply(heights, wave, &self.loudness);
                    self.transforms[long as usize].run(wave, &mut sound);
                }
                None => sound.resize(size, 0.0),
            }
            // Next to a short block only as much gets louder or quieter as that one has.
            for (side, near) in around.into_iter().enumerate() {
                let window = &self.transforms[(long && near) as usize].window;
                let edge = (size / 2 - window.len()) / 2;
                let at = |i: usize| if side == 0 { i } else { size - 1 - i };
                (0..edge).for_each(|i| sound[at(i)] = 0.0);
                window.iter().enumerate().for_each(|(i, w)| sound[at(edge + i)] *= w);
            }
            now.push(sound);
        }
        if self.last.len() == setup.channels {
            // From the middle of the last block to the middle of this one.
            let old = self.last[0].len();
            let count = old / 2 + size / 4;
            let sample = |c: usize, i: usize| {
                let new = (i + size / 4).checked_sub(old / 2).map_or(0.0, |i| now[c][i]);
                self.last[c].get(i).unwrap_or(&0.0) + new
            };
            // Three, and five or more, have one in the middle.
            let has_middle = setup.channels == 3 || setup.channels > 4;
            let right = if has_middle { 2 } else { 1.min(setup.channels - 1) };
            out.extend((0..count).map(|i| {
                let middle = if has_middle { sample(1, i) * 0.7 } else { 0.0 };
                [0, right].map(|c| libm::roundf((sample(c, i) + middle) * 32768.0) as i16)
            }));
        }
        now.iter_mut().for_each(|n| drop(n.drain(..size / 2)));
        self.last = now;
        Some(())
    }
}

impl Vorbis {
    pub fn open(source: &mut impl Source) -> Result<(Self, Facts), String> {
        let damaged = || String::from("this OGG file is damaged");
        let (mut ogg, mut packet) = (Ogg::open(source)?, Vec::new());
        ogg.packet(source, &mut packet)?.ok_or_else(damaged)?;
        if !packet.starts_with(b"\x01vorbis") {
            let kind = if packet.starts_with(b"OpusHead") { "Opus" } else { "another kind of sound" };
            return Err(alloc::format!("this OGG file contains {kind}, only Vorbis can be played"));
        }
        let first = core::mem::take(&mut packet);
        ogg.packet(source, &mut packet)?;
        ogg.packet(source, &mut packet)?;
        let packets = Packets::new(&first, &packet).ok_or_else(damaged)?;
        let start = ogg.next_page();
        let length = ogg.length(source)?;
        let rate = packets.rate;
        Ok((Self { ogg, packets, start, made: Some(0), packet }, Facts { rate, length: length.filter(|l| *l > 0) }))
    }

    pub fn seek(&mut self, source: &mut impl Source, to: u64) -> u64 {
        self.packets.restart();
        let from = self.ogg.seek(source, self.start, to).unwrap_or_else(|_| {
            self.ogg.go_to(self.start);
            0
        });
        self.made = (from == 0).then_some(0);
        from
    }

    /// One packet. Damaged ones are left out.
    pub fn read(&mut self, source: &mut impl Source, out: &mut Vec<Pair>) -> Result<bool, String> {
        let Some(end) = self.ogg.packet(source, &mut self.packet)? else { return Ok(false) };
        let before = out.len();
        self.packets.read(&self.packet, out);
        self.made = self.made.map(|m| m + (out.len() - before) as u64);
        if let Some(end) = end {
            // The last block is rarely needed up to its end.
            let too_much = self.made.map_or(0, |m| m.saturating_sub(end.position)) as usize;
            if end.is_last {
                out.truncate(out.len() - too_much.min(out.len() - before));
            }
            self.made = Some(end.position);
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_fast_transform_is_the_slow_one() {
        for size in [64usize, 256, 2048] {
            let from: Vec<f32> = (0..size / 2).map(|i| ((i * 7919 + 13) % 101) as f32 / 50.0 - 1.0).collect();
            let mut out = Vec::new();
            Transform::new(size).run(&from, &mut out);
            for i in (0..size).step_by(size / 64) {
                let right: f64 = from.iter().enumerate().map(|(k, x)| {
                    let turn = (i as f64 + 0.5 + size as f64 / 4.0) * (k as f64 + 0.5) / size as f64;
                    *x as f64 * libm::cos(turn * core::f64::consts::TAU)
                }).sum();
                assert!((out[i] as f64 - right).abs() < 0.002, "{size} {i}: {} {right}", out[i]);
            }
        }
    }

    #[test]
    fn codes_are_given_in_order() {
        // The example of the specification.
        let t = tree(&[2, 4, 4, 4, 4, 2, 3, 3]).unwrap();
        let find = |code: &str| code.bytes().fold(0, |at, b| t[at as usize][(b - b'0') as usize]) & !LEAF;
        let codes = ["00", "0100", "0101", "0110", "0111", "10", "110", "111"];
        assert!(codes.iter().enumerate().all(|(i, c)| find(c) == i as u32));
        assert!(tree(&[1, 1, 1]).is_none());
        assert_eq!(float(0x6040_0000 | 1 << 20), (1u64 << 20) as f32 * libm::pow(2.0, 770.0 - 788.0) as f32);
    }
}
