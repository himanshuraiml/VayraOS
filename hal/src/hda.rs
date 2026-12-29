//! Sound chips of PCs ("HD Audio"): finds the ways from their converters to loudspeakers and
//! headphones, and switches them on. Every maker connects the parts of a chip differently, so
//! it is asked what it has. Nothing it answers is trusted.

use alloc::collections::VecDeque;
use alloc::vec::Vec;

/// One chip.
pub trait Codec {
    /// Sends a command of 20 bits to one of its parts. `None` if it does not answer.
    fn ask(&mut self, node: u8, command: u32) -> Option<u32>;
}

/// 48 kHz, 16 bits, two channels, as the hardware writes it.
pub const FORMAT: u16 = 0x0011;

const PARAMETER: u32 = 0xF_0000;
const PARTS: u32 = 0x04;
const GROUP_KIND: u32 = 0x05;
const ABILITIES: u32 = 0x09;
const PIN_ABILITIES: u32 = 0x0C;
const IN_AMPLIFIER: u32 = 0x0D;
const CONNECTIONS: u32 = 0x0E;
const OUT_AMPLIFIER: u32 = 0x12;

const GET_CONNECTIONS: u32 = 0xF_0200;
const GET_POWER: u32 = 0xF_0500;
const GET_SENSE: u32 = 0xF_0900;
const GET_USE: u32 = 0xF_1C00;
const SET_FORMAT: u32 = 0x2_0000;
const SET_AMPLIFIER: u32 = 0x3_0000;
const SELECT: u32 = 0x7_0100;
const SET_POWER: u32 = 0x7_0500;
const SET_STREAM: u32 = 0x7_0600;
const SET_PIN: u32 = 0x7_0700;
const SENSE: u32 = 0x7_0900;
const SET_OUTSIDE_AMPLIFIER: u32 = 0x7_0C00;

const SOUND_GROUP: u32 = 1;
const CONVERTER: u32 = 0;
const MIXER: u32 = 2;
const SELECTOR: u32 = 3;
const PIN: u32 = 4;

const HAS_IN_AMPLIFIER: u32 = 1 << 1;
const HAS_OUT_AMPLIFIER: u32 = 1 << 2;
const OWN_AMPLIFIER: u32 = 1 << 3;
const HAS_CONNECTIONS: u32 = 1 << 8;
const DIGITAL: u32 = 1 << 9;

const PIN_TRIGGER: u32 = 1 << 1;
const PIN_NOTICES: u32 = 1 << 2;
const PIN_HEADPHONES: u32 = 1 << 3;
const PIN_OUT: u32 = 1 << 4;
const PIN_OUTSIDE_AMPLIFIER: u32 = 1 << 16;

/// Parts between a converter and a pin, with both.
const MAX_WAY: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq)]
enum Use {
    LineOut,
    Speaker,
    Headphones,
}

struct Part {
    node: u8,
    abilities: u32,
    connections: Vec<u8>,
}

impl Part {
    fn kind(&self) -> u32 {
        self.abilities >> 20 & 15
    }
}

/// A part on the way to a pin, and which of its connections leads on to the converter.
type Way = Vec<(u8, usize)>;

/// A pin that something can be heard at.
struct Exit {
    pin: u8,
    abilities: u32,
    to: Use,
    way: Way,
}

/// What was switched on.
#[derive(Debug, Default, PartialEq)]
pub struct Outputs {
    pub speakers: Vec<u8>,
    /// Headphones that the chip notices, and whether it must be told to look.
    pub headphones: Vec<(u8, bool)>,
    /// The speakers are off, as headphones are plugged in.
    pub quiet: bool,
}

fn parameter(codec: &mut impl Codec, node: u8, what: u32) -> Option<u32> {
    codec.ask(node, PARAMETER | what)
}

/// The numbers of the parts of a part.
fn parts(codec: &mut impl Codec, node: u8) -> Option<core::ops::Range<u8>> {
    let answer = parameter(codec, node, PARTS)?;
    let start = (answer >> 16) as u8;
    Some(start..start.saturating_add(answer as u8))
}

fn connections(codec: &mut impl Codec, node: u8) -> Option<Vec<u8>> {
    let about = parameter(codec, node, CONNECTIONS)?;
    let (count, is_long) = (about & 0x7F, about & 0x80 != 0);
    let (each, bits) = if is_long { (2, 16) } else { (4, 8) };
    let mut all: Vec<u8> = Vec::new();
    let mut words = 0;
    for i in 0..count {
        if i % each == 0 {
            words = codec.ask(node, GET_CONNECTIONS | i)?;
        }
        let entry = words >> (i % each * bits) & ((1 << bits) - 1);
        let (to, is_range) = (entry & !(1 << (bits - 1)), entry >> (bits - 1) != 0);
        // There are no parts with larger numbers. It keeps its place in the list.
        let to = u8::try_from(to).unwrap_or(0);
        match all.last() {
            // All after the last one, up to this one.
            Some(last) if is_range && *last < to => all.extend(last + 1..=to),
            _ => all.push(to),
        }
    }
    Some(all)
}

/// The shortest way from a pin back to a converter.
fn way(all: &[Part], pin: u8) -> Option<Way> {
    let find = |node: u8| all.iter().find(|p| p.node == node);
    let mut seen = [false; 256];
    seen[pin as usize] = true;
    let mut queue: VecDeque<Way> = VecDeque::from([Vec::from([(pin, 0)])]);
    while let Some(so_far) = queue.pop_front() {
        let Some(part) = so_far.last().and_then(|l| find(l.0)) else { continue };
        if part.kind() == CONVERTER {
            return Some(so_far);
        }
        if so_far.len() == MAX_WAY {
            continue;
        }
        for (i, next) in part.connections.iter().enumerate() {
            let leads_on = find(*next).is_some_and(|n| matches!(n.kind(), CONVERTER | MIXER | SELECTOR) && n.abilities & DIGITAL == 0);
            if leads_on && !core::mem::replace(&mut seen[*next as usize], true) {
                let mut longer = so_far.clone();
                if let Some(last) = longer.last_mut() {
                    last.1 = i;
                }
                longer.push((*next, 0));
                queue.push_back(longer);
            }
        }
    }
    None
}

/// Every pin with a way to it. `all`: also those that nothing should be connected to.
fn exits(codec: &mut impl Codec, parts: &[Part], all: bool) -> Option<Vec<Exit>> {
    let mut found = Vec::new();
    for p in parts.iter().filter(|p| p.kind() == PIN && p.abilities & DIGITAL == 0) {
        let abilities = parameter(codec, p.node, PIN_ABILITIES)?;
        let used = codec.ask(p.node, GET_USE)?;
        let to = match used >> 20 & 15 {
            _ if all => Use::Speaker,
            _ if used >> 30 == 1 => continue, // Nothing is connected.
            0 => Use::LineOut,
            1 => Use::Speaker,
            2 => Use::Headphones,
            _ => continue,
        };
        if abilities & PIN_OUT != 0 {
            found.extend(way(parts, p.node).map(|way| Exit { pin: p.node, abilities, to, way }));
        }
    }
    Some(found)
}

/// The value for as loud as it comes, neither louder nor quieter.
fn unchanged(codec: &mut impl Codec, group: u8, part: &Part, what: u32) -> Option<u32> {
    let from = if part.abilities & OWN_AMPLIFIER != 0 { part.node } else { group };
    let about = parameter(codec, from, what)?;
    Some((about & 0x7F).min(about >> 8 & 0x7F))
}

const LEFT_AND_RIGHT: u32 = 0b11 << 12;
const OUT: u32 = 1 << 15;
const IN: u32 = 1 << 14;
const MUTE: u32 = 1 << 7;

/// Switches on what is on the way to these pins.
fn open(codec: &mut impl Codec, group: u8, parts: &[Part], exits: &[Exit], stream: u8) -> Option<()> {
    let used: Vec<(&Part, usize)> = exits
        .iter()
        .flat_map(|e| &e.way)
        .filter_map(|(node, i)| parts.iter().find(|p| p.node == *node).map(|p| (p, *i)))
        .collect();
    for (p, _) in &used {
        codec.ask(p.node, SET_POWER)?;
        // Nothing else is mixed in, such as a microphone.
        if p.kind() == MIXER && p.abilities & HAS_IN_AMPLIFIER != 0 {
            for i in 0..p.connections.len().min(16) as u32 {
                codec.ask(p.node, SET_AMPLIFIER | IN | LEFT_AND_RIGHT | i << 8 | MUTE)?;
            }
        }
    }
    for (p, i) in &used {
        if p.kind() == CONVERTER {
            codec.ask(p.node, SET_FORMAT | FORMAT as u32)?;
            codec.ask(p.node, SET_STREAM | (stream as u32 & 15) << 4)?;
        } else {
            if p.kind() != MIXER && p.connections.len() > 1 {
                codec.ask(p.node, SELECT | *i as u32)?;
            }
            if p.kind() != PIN && p.abilities & HAS_IN_AMPLIFIER != 0 && *i < 16 {
                let gain = unchanged(codec, group, p, IN_AMPLIFIER)?;
                codec.ask(p.node, SET_AMPLIFIER | IN | LEFT_AND_RIGHT | (*i as u32) << 8 | gain)?;
            }
        }
        if p.abilities & HAS_OUT_AMPLIFIER != 0 {
            let gain = unchanged(codec, group, p, OUT_AMPLIFIER)?;
            codec.ask(p.node, SET_AMPLIFIER | OUT | LEFT_AND_RIGHT | gain)?;
        }
    }
    for e in exits {
        let headphones = if e.to == Use::Headphones && e.abilities & PIN_HEADPHONES != 0 { PIN_ON_LOUD } else { 0 };
        codec.ask(e.pin, SET_PIN | PIN_ON | headphones)?;
        if e.abilities & PIN_OUTSIDE_AMPLIFIER != 0 {
            codec.ask(e.pin, SET_OUTSIDE_AMPLIFIER | 0b10)?;
        }
    }
    Some(())
}

const PIN_ON: u32 = 0x40;
const PIN_ON_LOUD: u32 = 0x80;

/// Switches on everything that can be heard, for the sound with this number. `None` if the
/// chip has nothing of that kind, such as one that only serves a screen.
pub fn start(codec: &mut impl Codec, stream: u8) -> Option<Outputs> {
    for group in parts(codec, 0)? {
        if parameter(codec, group, GROUP_KIND)? & 0xFF != SOUND_GROUP {
            continue;
        }
        codec.ask(group, SET_POWER)?;
        // It may take a while to wake up.
        for _ in 0..2000 {
            if codec.ask(group, GET_POWER)? >> 4 & 15 == 0 {
                break;
            }
        }
        let mut all = Vec::new();
        for node in parts(codec, group)? {
            let abilities = parameter(codec, node, ABILITIES)?;
            let connections = if abilities & HAS_CONNECTIONS != 0 { connections(codec, node)? } else { Vec::new() };
            all.push(Part { node, abilities, connections });
        }
        let mut found = exits(codec, &all, false)?;
        if found.is_empty() {
            // Some firmware does not say what is connected.
            found = exits(codec, &all, true)?;
        }
        if found.is_empty() {
            continue;
        }
        open(codec, group, &all, &found, stream)?;
        let mut outputs = Outputs::default();
        for e in found {
            match e.to {
                Use::Speaker => outputs.speakers.push(e.pin),
                Use::Headphones if e.abilities & PIN_NOTICES != 0 => outputs.headphones.push((e.pin, e.abilities & PIN_TRIGGER != 0)),
                _ => {}
            }
        }
        return Some(outputs);
    }
    None
}

impl Outputs {
    /// Whether there is anything to do for [`Self::look`].
    pub fn can_change(&self) -> bool {
        !self.speakers.is_empty() && !self.headphones.is_empty()
    }

    /// Turns the speakers off while headphones are plugged in.
    pub fn look(&mut self, codec: &mut impl Codec) -> Option<()> {
        let mut quiet = false;
        for (pin, has_trigger) in &self.headphones {
            if *has_trigger {
                codec.ask(*pin, SENSE)?;
            }
            quiet |= codec.ask(*pin, GET_SENSE)? >> 31 != 0;
        }
        if quiet != self.quiet {
            for pin in &self.speakers {
                codec.ask(*pin, SET_PIN | if quiet { 0 } else { PIN_ON })?;
            }
            self.quiet = quiet;
        }
        Some(())
    }
}

/// What the hardware has played of a ring of parts of the same length, which it reads again
/// and again. Parts are counted from the start.
#[derive(Debug, Default)]
pub struct Ring {
    /// Bytes played, and when that was.
    played: u64,
    at_ns: u64,
    /// The next part that is written.
    next: u64,
}

impl Ring {
    /// The hardware begins now.
    pub fn start_clock(&mut self, now_ns: u64) {
        self.at_ns = now_ns;
    }

    /// `position`: where in the ring the hardware is; `size` of the ring in bytes; `rate`:
    /// bytes a second. Returns the parts that were played since the last time.
    pub fn moved(&mut self, position: u32, now_ns: u64, size: u64, part: u64, rate: u64) -> core::ops::Range<u64> {
        let before = self.played / part;
        let ahead = (position as u64 % size + size - self.played % size) % size;
        // If nobody has looked for long, it may have gone around several times.
        let expected = (now_ns.saturating_sub(self.at_ns) as u128 * rate as u128 / 1_000_000_000) as u64;
        if ahead > expected + size / 2 {
            return before..before; // It seems to have gone back a little.
        }
        let rounds = (expected.saturating_sub(ahead) + size / 2) / size;
        self.played += ahead + rounds * size;
        self.at_ns = now_ns;
        let now = self.played / part;
        now - (now - before).min(size / part)..now
    }

    /// The part to fill next, if fewer than `most` are waiting or played.
    pub fn room(&mut self, part: u64, most: u64) -> Option<u64> {
        let now = self.played / part;
        if self.next <= now && self.played != 0 {
            // Too late: the hardware is there already, and has perhaps read some of the next.
            self.next = now + 2;
        }
        (self.next - now < most).then_some(self.next)
    }

    pub fn filled(&mut self) {
        self.next += 1;
    }

    pub fn is_over(&self, part: u64) -> bool {
        self.played / part >= self.next
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::collections::BTreeMap;
    use alloc::vec;

    /// Answers from a table; everything that is set is written down.
    #[derive(Default)]
    struct Chip {
        answers: BTreeMap<(u8, u32), u32>,
        set: Vec<(u8, u32)>,
        left: Option<usize>,
    }

    impl Codec for Chip {
        fn ask(&mut self, node: u8, command: u32) -> Option<u32> {
            if let Some(left) = &mut self.left {
                *left = left.checked_sub(1)?;
            }
            if command < PARAMETER {
                self.set.push((node, command));
                return Some(0);
            }
            Some(self.answers.get(&(node, command)).copied().unwrap_or(0))
        }
    }

    impl Chip {
        fn with(mut self, node: u8, abilities: u32, connections: &[u8]) -> Self {
            let has = if connections.is_empty() { 0 } else { HAS_CONNECTIONS };
            self.answers.insert((node, PARAMETER | ABILITIES), abilities | has);
            self.answers.insert((node, PARAMETER | CONNECTIONS), connections.len() as u32);
            for (i, four) in connections.chunks(4).enumerate() {
                let word = four.iter().rev().fold(0, |w, c| w << 8 | *c as u32);
                self.answers.insert((node, GET_CONNECTIONS | i as u32 * 4), word);
            }
            self
        }

        fn pin(mut self, node: u8, abilities: u32, used: u32, connections: &[u8]) -> Self {
            self.answers.insert((node, PARAMETER | PIN_ABILITIES), abilities);
            self.answers.insert((node, GET_USE), used);
            self.with(node, PIN << 20 | HAS_OUT_AMPLIFIER | HAS_IN_AMPLIFIER, connections)
        }

        fn groups(mut self, first: u8, count: u8) -> Self {
            self.answers.insert((0, PARAMETER | PARTS), 1 << 16 | 1);
            self.answers.insert((1, PARAMETER | GROUP_KIND), 1);
            self.answers.insert((1, PARAMETER | PARTS), (first as u32) << 16 | count as u32);
            // 0 dB is step 0x57 of 0x57.
            self.answers.insert((1, PARAMETER | OUT_AMPLIFIER), 0x57 << 8 | 0x57);
            self
        }

        fn was_set(&self, node: u8, command: u32) -> bool {
            self.set.contains(&(node, command))
        }
    }

    const NOTHING: u32 = 0x4000_0000;

    /// As in many laptops: two converters, each with a mixer, a speaker and headphones that
    /// can choose between both, a microphone and a digital way out.
    fn laptop() -> Chip {
        let amplifier = HAS_OUT_AMPLIFIER;
        Chip::default()
            .groups(2, 0x20)
            .with(2, amplifier, &[])
            .with(3, amplifier, &[])
            .with(6, DIGITAL, &[])
            .with(0x0C, MIXER << 20 | HAS_IN_AMPLIFIER, &[2, 0x0B])
            .with(0x0D, MIXER << 20 | HAS_IN_AMPLIFIER, &[3, 0x0B])
            .with(0x0B, MIXER << 20 | HAS_IN_AMPLIFIER, &[0x18])
            .pin(0x14, PIN_OUT | PIN_OUTSIDE_AMPLIFIER, 0x9017_0110, &[0x0C, 0x0D])
            .pin(0x18, 1 << 5, 0x90A0_0000, &[])
            .pin(0x1A, PIN_OUT, NOTHING, &[0x0C])
            .pin(0x21, PIN_OUT | PIN_NOTICES | PIN_HEADPHONES, 0x0221_1020, &[0x0D, 0x0C])
            .with(0x1E, PIN << 20 | DIGITAL, &[6])
    }

    #[test]
    fn a_laptop_plays_with_its_speaker_and_headphones() {
        let mut chip = laptop();
        let out = start(&mut chip, 1).unwrap();
        assert_eq!((&*out.speakers, &*out.headphones), (&[0x14][..], &[(0x21, false)][..]));
        for node in [2, 3] {
            assert!(chip.was_set(node, SET_STREAM | 0x10) && chip.was_set(node, SET_FORMAT | 0x11));
            assert!(chip.was_set(node, SET_AMPLIFIER | 0xB000 | 0x57));
        }
        // The converter is heard, what else goes into the mixer is not.
        assert!(chip.was_set(0x0C, SET_AMPLIFIER | 0x7000) && chip.was_set(0x0C, SET_AMPLIFIER | 0x7180));
        assert!(!chip.was_set(0x0C, SET_AMPLIFIER | 0x7100));
        assert!(chip.was_set(0x14, SET_PIN | 0x40) && chip.was_set(0x14, SET_OUTSIDE_AMPLIFIER | 2) && chip.was_set(0x14, SELECT));
        assert!(chip.was_set(0x21, SET_PIN | 0xC0) && !chip.was_set(0x21, SET_OUTSIDE_AMPLIFIER | 2));
        // Nothing is done to the microphone, the unused pin and the digital way.
        assert!(chip.set.iter().all(|(node, _)| ![6, 0x18, 0x1A, 0x1E].contains(node)));
    }

    #[test]
    fn headphones_turn_the_speakers_off() {
        let mut chip = laptop();
        let mut out = start(&mut chip, 1).unwrap();
        assert!(out.can_change());
        chip.set.clear();
        out.look(&mut chip).unwrap();
        assert!(chip.set.is_empty());
        chip.answers.insert((0x21, GET_SENSE), 1 << 31);
        out.look(&mut chip).unwrap();
        out.look(&mut chip).unwrap();
        assert!(out.quiet && chip.set == [(0x14, SET_PIN)]);
        chip.answers.insert((0x21, GET_SENSE), 0);
        out.look(&mut chip).unwrap();
        assert!(!out.quiet && chip.set.last() == Some(&(0x14, SET_PIN | 0x40)));
    }

    #[test]
    fn pins_without_a_use_are_a_last_resort() {
        let chip = || Chip::default().groups(2, 2).with(2, 0, &[]);
        let mut silent = chip().pin(3, PIN_OUT, NOTHING, &[2]);
        assert_eq!(start(&mut silent, 1).unwrap().speakers, [3]);
        // Chips for screens, and chips without any part.
        let mut screen = Chip::default().groups(2, 2).with(2, DIGITAL, &[]).with(3, PIN << 20 | DIGITAL, &[2]);
        assert_eq!(start(&mut screen, 1), None);
        assert_eq!(start(&mut Chip::default(), 1), None);
        assert_eq!(start(&mut chip().pin(3, 0, 0x9017_0110, &[2]), 1), None);
    }

    #[test]
    fn lists_of_connections_can_have_ranges_and_long_numbers() {
        let mut chip = Chip::default().with(5, 0, &[2, 0x80 | 5, 9, 0x80 | 3, 7]);
        assert_eq!(connections(&mut chip, 5).unwrap(), [2, 3, 4, 5, 9, 3, 7]);
        chip.answers.insert((6, PARAMETER | CONNECTIONS), 0x83);
        chip.answers.insert((6, GET_CONNECTIONS), 0x8004_0002);
        chip.answers.insert((6, GET_CONNECTIONS | 2), 0x0123);
        assert_eq!(connections(&mut chip, 6).unwrap(), [2, 3, 4, 0]);
    }

    #[test]
    fn circles_and_chips_that_stop_answering_end() {
        let mut circle = Chip::default()
            .groups(2, 3)
            .with(2, MIXER << 20, &[3])
            .with(3, SELECTOR << 20, &[2, 3])
            .pin(4, PIN_OUT, 0x9017_0110, &[2]);
        assert_eq!(start(&mut circle, 1), None);
        let mut enough = 0;
        while start(&mut Chip { left: Some(enough), ..laptop() }, 1).is_none() {
            enough += 1;
            assert!(enough < 1000);
        }
        assert!(enough > 50);
    }

    #[test]
    fn answers_without_sense_end() {
        struct Noise(u32);
        impl Codec for Noise {
            fn ask(&mut self, _: u8, _: u32) -> Option<u32> {
                self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                Some(self.0 >> 3)
            }
        }
        for seed in 0..100 {
            start(&mut Noise(seed), 1);
        }
        struct Same(u32);
        impl Codec for Same {
            fn ask(&mut self, _: u8, _: u32) -> Option<u32> {
                Some(self.0)
            }
        }
        for answer in [u32::MAX, 0, 0x0101_0101, 0x0001_00FF] {
            start(&mut Same(answer), 1);
        }
    }

    const PART: u64 = 100;
    const SIZE: u64 = 800;
    const RATE: u64 = 1000;
    const MS: u64 = 1_000_000;

    #[test]
    fn the_ring_is_filled_ahead_of_the_hardware() {
        let mut r = Ring::default();
        let fill = |r: &mut Ring| core::iter::from_fn(|| r.room(PART, 3).inspect(|_| r.filled())).collect::<Vec<_>>();
        assert_eq!(fill(&mut r), vec![0, 1, 2]);
        assert_eq!(r.moved(50, 50 * MS, SIZE, PART, RATE), 0..0);
        assert_eq!(fill(&mut r), vec![]);
        assert_eq!(r.moved(210, 210 * MS, SIZE, PART, RATE), 0..2);
        assert_eq!(fill(&mut r), vec![3, 4]);
        assert!(!r.is_over(PART));
        // Past the end of the ring.
        assert_eq!(r.moved(10, 810 * MS, SIZE, PART, RATE), 2..8);
        assert!(r.is_over(PART));
        // Too late for part 8, and 9 comes at any moment.
        assert_eq!(fill(&mut r), vec![10]);
    }

    #[test]
    fn whole_rounds_are_noticed_by_the_time() {
        let mut r = Ring::default();
        assert_eq!(r.moved(100, 1700 * MS, SIZE, PART, RATE), 9..17);
        assert_eq!(r.moved(100, 1705 * MS, SIZE, PART, RATE), 17..17);
        // Clocks that differ a little do not matter.
        assert_eq!(r.moved(90, 2550 * MS, SIZE, PART, RATE), 17..24);
        assert_eq!(r.moved(80, 2551 * MS, SIZE, PART, RATE), 24..24);
        assert_eq!(r.moved(110, 2570 * MS, SIZE, PART, RATE), 24..25);
    }
}
