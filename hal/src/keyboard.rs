//! What the keys of a keyboard type. Keys are numbered as on Linux ("evdev").

use alloc::string::String;

pub struct Layout {
    /// In the settings.
    pub id: &'static str,
    pub name: &'static str,
    /// For places with little room.
    pub short: &'static str,
    /// Of the bar and the keyboard on the screen.
    pub sign: &'static str,
    pub about: &'static str,
    /// For each row its first key, and for each key what it types: alone, with Shift, with
    /// AltGr. An entry of [`WORDS`] stands for more than one character.
    rows: [(i32, &'static str); 6],
    /// Those that wait for a letter, as ^ and e become ê. Not with AltGr.
    accents: &'static str,
    /// AltGr types what the US keyboard does, so that nothing is out of reach.
    has_latin: bool,
}

/// What some keys of the Hindi keyboard type.
const WORDS: [(char, &str); 5] = [
    ('\u{1}', "\u{94d}\u{930}"),
    ('\u{2}', "\u{930}\u{94d}"),
    ('\u{3}', "\u{91c}\u{94d}\u{91e}"),
    ('\u{4}', "\u{924}\u{94d}\u{930}"),
    ('\u{5}', "\u{915}\u{94d}\u{937}"),
];

const US: [(i32, &str); 6] = [
    (2, "1! 2@ 3# 4$ 5% 6^ 7& 8* 9( 0) -_ =+"),
    (16, "qQ wW eE rR tT yY uU iI oO pP [{ ]}"),
    (30, "aA sS dD fF gG hH jJ kK lL ;: '\" `~"),
    (43, "\\| zZ xX cC vV bB nN mM ,< .> /?"),
    (86, "<>"),
    (0, ""),
];

pub const LAYOUTS: [Layout; 7] = [
    Layout {
        id: "us",
        name: "English (US)",
        short: "US",
        sign: "EN",
        about: "",
        rows: US,
        accents: "",
        has_latin: false,
    },
    Layout {
        id: "uk",
        name: "English (UK)",
        short: "UK",
        sign: "EN",
        about: "\u{a3} above the 3",
        rows: [
            (2, "1! 2\" 3\u{a3} 4$\u{20ac} 5% 6^ 7& 8* 9( 0) -_ =+"),
            US[1],
            (30, "aA sS dD fF gG hH jJ kK lL ;: '@ `\u{ac}"),
            (43, "#~ zZ xX cC vV bB nN mM ,< .> /?"),
            (86, "\\|"),
            (0, ""),
        ],
        accents: "",
        has_latin: false,
    },
    Layout {
        id: "in",
        name: "English (India)",
        short: "India",
        sign: "EN",
        about: "\u{20b9} with right Alt + 4",
        rows: [(2, "1! 2@ 3# 4$\u{20b9} 5% 6^ 7& 8* 9( 0) -_ =+"), US[1], US[2], US[3], US[4], US[5]],
        accents: "",
        has_latin: false,
    },
    // InScript, the standard of India.
    Layout {
        id: "hi",
        name: "\u{939}\u{93f}\u{928}\u{94d}\u{926}\u{940} (Hindi)",
        short: "Hindi",
        sign: "\u{939}\u{93f}",
        about: "InScript",
        rows: [
            (2, "१ऍ २ॅ ३\u{1} ४\u{2} ५\u{3} ६\u{4} ७\u{5} ८श ९( ०) -ः ृऋ"),
            (16, "ौऔ ैऐ ाआ ीई ूऊ बभ हङ गघ दध जझ डढ ़ञ"),
            (30, "ोओ ेए ्अ िइ ुउ पफ रऱ कख तथ चछ टठ ॊऒ"),
            (43, "ॉऑ ॆऎ ंँ मण नऩ वऴ लळ सश ,ष .। य?"),
            (86, "<>"),
            (0, ""),
        ],
        accents: "",
        has_latin: true,
    },
    Layout {
        id: "de",
        name: "Deutsch (German)",
        short: "German",
        sign: "DE",
        about: "",
        rows: [
            (2, "1! 2\"² 3§³ 4$ 5% 6& 7/{ 8([ 9)] 0=} ß?\\ ´`"),
            (16, "qQ@ wW eE€ rR tT zZ uU iI oO pP üÜ +*~"),
            (30, "aA sS dD fF gG hH jJ kK lL öÖ äÄ ^°"),
            (43, "#' yY xX cC vV bB nN mMµ ,; .: -_"),
            (86, "<>|"),
            (0, ""),
        ],
        accents: "^´`",
        has_latin: false,
    },
    Layout {
        id: "fr",
        name: "Français (French)",
        short: "French",
        sign: "FR",
        about: "",
        rows: [
            (2, "&1 é2~ \"3# '4{ (5[ -6| è7` _8\\ ç9^ à0@ )°] =+}"),
            (16, "aA zZ eE€ rR tT yY uU iI oO pP ^¨ $£¤"),
            (30, "qQ sS dD fF gG hH jJ kK lL mM ù% ²"),
            (43, "*µ wW xX cC vV bB nN ,? ;. :/ !§"),
            (86, "<>"),
            (0, ""),
        ],
        accents: "^¨",
        has_latin: false,
    },
    Layout {
        id: "es",
        name: "Español (Spanish)",
        short: "Spanish",
        sign: "ES",
        about: "",
        rows: [
            (2, "1!| 2\"@ 3·# 4$~ 5%€ 6&¬ 7/ 8( 9) 0= '? ¡¿"),
            (16, "qQ wW eE€ rR tT yY uU iI oO pP `^[ +*]"),
            (30, "aA sS dD fF gG hH jJ kK lL ñÑ ´¨{ ºª\\"),
            (43, "çÇ} zZ xX cC vV bB nN mM ,; .: -_"),
            (86, "<>"),
            (0, ""),
        ],
        accents: "`^´¨",
        has_latin: false,
    },
];

/// An accent, followed by letters without and with it.
const WITH_ACCENT: [&str; 4] = ["^aâeêiîoôuû", "¨aäeëiïoöuüyÿ", "´aáeéiíoóuúyý", "`aàeèiìoòuù"];

fn with_accent(accent: char, letter: char) -> Option<char> {
    let table = WITH_ACCENT.iter().find_map(|t| t.strip_prefix(accent))?;
    let small = letter.to_lowercase().next()?;
    let at = table.chars().step_by(2).position(|c| c == small)?;
    let made = table.chars().nth(2 * at + 1)?;
    if letter == small { Some(made) } else { made.to_uppercase().next() }
}

const SPACE: i32 = 57;
/// Beside the left Shift. Not every keyboard has it.
pub const EXTRA: i32 = 86;
const DIGITS: core::ops::RangeInclusive<i32> = 2..=11;

const SHIFTS: u8 = 0b11;
const CTRLS: u8 = 0b1100;
const ALTS: u8 = 0b11_0000;
const ALT_GR: u8 = 0b10_0000;

impl Layout {
    /// The number of the one with this name in the settings.
    pub fn number(id: &str) -> Option<usize> {
        LAYOUTS.iter().position(|l| l.id == id)
    }

    /// What is on a key: alone, with Shift (`level` 1), or with AltGr (2).
    pub fn on_key(&self, code: i32, level: usize) -> Option<char> {
        if code == SPACE {
            return (level < 2).then_some(' ');
        }
        let (first, keys) = self.rows.iter().filter(|r| r.0 <= code && !r.1.is_empty()).max_by_key(|r| r.0)?;
        keys.split(' ').nth((code - first) as usize)?.chars().nth(level)
    }

    /// What to show on a key while these are held. Nothing if it does nothing.
    pub fn shown(&self, stroke: Stroke) -> String {
        match stroke.on(self) {
            (Some(key), by_alt_gr) if by_alt_gr || !stroke.alt() => Self::text(key),
            _ => String::new(),
        }
    }

    /// The text for [`Self::on_key`].
    pub fn text(key: char) -> String {
        match WORDS.iter().find(|w| w.0 == key) {
            Some((_, word)) => (*word).into(),
            None => key.into(),
        }
    }
}

/// A key that was pressed, with what was held at that time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stroke {
    pub code: i32,
    /// One bit for each key: both Shifts, both Ctrls, both Alts.
    held: u8,
    caps_lock: bool,
}

impl Stroke {
    pub fn shift(&self) -> bool {
        self.held & SHIFTS != 0
    }

    pub fn ctrl(&self) -> bool {
        self.held & CTRLS != 0
    }

    pub fn alt(&self) -> bool {
        self.held & ALTS != 0
    }

    /// What it types, and whether AltGr was a part of that.
    fn on(&self, layout: &Layout) -> (Option<char>, bool) {
        let shift = self.shift();
        if self.held & ALT_GR != 0 {
            let own = layout.on_key(self.code, 2);
            let latin = || LAYOUTS[0].on_key(self.code, shift as usize).filter(|c| layout.has_latin && *c != ' ');
            if let Some(c) = own.or_else(latin) {
                return (Some(c), true);
            }
        }
        if self.ctrl() || self.alt() {
            // Shortcuts are the same everywhere, but letters are where they are written.
            let written = layout.on_key(self.code, shift as usize).filter(|c| c.is_ascii() && !DIGITS.contains(&self.code));
            return (written.or_else(|| LAYOUTS[0].on_key(self.code, shift as usize)), false);
        }
        let plain = layout.on_key(self.code, 0);
        let shifted = layout.on_key(self.code, 1);
        // Caps Lock is only for what is the same letter, small and large.
        let is_letter = plain.zip(shifted).is_some_and(|(a, b)| a != b && a.to_uppercase().eq([b]));
        (if shift != (self.caps_lock && is_letter) { shifted } else { plain }, false)
    }
}

/// Puts accents and letters together.
#[derive(Debug, Default, Clone)]
pub struct Typing {
    accent: Option<char>,
}

impl Typing {
    /// What appears now, and whether AltGr was only held for that.
    pub fn stroke(&mut self, layout: &Layout, stroke: Stroke) -> (String, bool) {
        let (key, by_alt_gr) = stroke.on(layout);
        let Some(key) = key else {
            // Such as Enter, or an arrow: an accent on its own is given up.
            self.accent = None;
            return (String::new(), false);
        };
        if stroke.ctrl() || stroke.alt() && !by_alt_gr {
            self.accent = None;
            return (key.into(), false);
        }
        let is_accent = !by_alt_gr && layout.accents.contains(key);
        let text = match self.accent.take() {
            None if is_accent => {
                self.accent = Some(key);
                String::new()
            }
            None => Layout::text(key),
            // Twice, or with a space: the accent itself.
            Some(accent) if key == ' ' || key == accent => accent.into(),
            Some(accent) => match with_accent(accent, key) {
                Some(letter) => letter.into(),
                None => String::from(accent) + &Layout::text(key),
            },
        };
        (text, by_alt_gr)
    }
}

/// What was typed, on some keyboard. For a password when it is not known on which.
pub fn read_strokes(strokes: &[Stroke], layout: &Layout) -> String {
    let mut typing = Typing::default();
    strokes.iter().map(|s| typing.stroke(layout, *s).0).collect()
}

/// Which keys are held.
#[derive(Debug, Default)]
pub struct Held {
    keys: u8,
    caps_lock: bool,
}

pub const LEFT_SHIFT: i32 = 42;
pub const LEFT_CTRL: i32 = 29;
pub const RIGHT_ALT: i32 = 100;

impl Held {
    /// `true` if `code` is such a key.
    pub fn track(&mut self, code: i32, down: bool) -> bool {
        const CAPS_LOCK: i32 = 58;
        if code == CAPS_LOCK {
            self.caps_lock ^= down;
            return true;
        }
        let Some(bit) = [LEFT_SHIFT, 54, LEFT_CTRL, 97, 56, RIGHT_ALT].iter().position(|c| *c == code) else {
            return false;
        };
        match down {
            true => self.keys |= 1 << bit,
            false => self.keys &= !(1 << bit),
        }
        true
    }

    pub fn stroke(&self, code: i32) -> Stroke {
        Stroke { code, held: self.keys, caps_lock: self.caps_lock }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Keys, with `S`, `C` and `G` in front for Shift, Ctrl and AltGr and `L` for Caps Lock.
    fn types(id: &str, keys: &str) -> String {
        let layout = &LAYOUTS[Layout::number(id).unwrap()];
        let mut held = Held::default();
        let mut strokes = Vec::new();
        for key in keys.split(' ') {
            let code = key.trim_start_matches(|c: char| c.is_ascii_alphabetic());
            let with: Vec<i32> = key[..key.len() - code.len()].chars().map(|c| match c {
                'S' => LEFT_SHIFT,
                'C' => LEFT_CTRL,
                'G' => RIGHT_ALT,
                _ => 58,
            }).collect();
            with.iter().for_each(|k| assert!(held.track(*k, true)));
            strokes.push(held.stroke(code.parse().unwrap()));
            with.iter().filter(|k| **k != 58).for_each(|k| assert!(held.track(*k, false)));
        }
        read_strokes(&strokes, layout)
    }

    #[test]
    fn every_key_types() {
        for l in &LAYOUTS {
            for code in (2..=13).chain(16..=27).chain(30..=41).chain(43..=53).chain([EXTRA, SPACE]) {
                assert!(l.on_key(code, 0).is_some(), "{} {code}", l.id);
                assert!(l.on_key(code, 1).is_some() || (l.id, code) == ("fr", 41), "{} {code}", l.id);
            }
            for code in [0, 1, 14, 15, 28, 29, 42, 54, 55, 56, 58, 59, 85, 87, 103, 200] {
                assert_eq!((l.on_key(code, 0), l.on_key(code, 1)), (None, None), "{} {code}", l.id);
            }
            // Commands and addresses need all of these.
            let all: String = (0..90).flat_map(|c| (0..3).filter_map(move |level| l.on_key(c, level))).collect();
            for c in ' '..='~' {
                assert!(all.contains(c) || l.has_latin, "{} has no {c}", l.id);
            }
        }
    }

    #[test]
    fn english() {
        assert_eq!(types("us", "S30 48 S4 2 57 S40 L30 S30 2 S2 41 86"), "Ab#1 \"Aa1!`<");
        assert_eq!(types("uk", "S4 S3 S40 43 86 G5"), "\u{a3}\"@#\\\u{20ac}");
        assert_eq!(types("in", "G5 5 S5"), "\u{20b9}4$");
    }

    #[test]
    fn hindi() {
        assert_eq!(types("hi", "47 46 50 32 38 31 57 22 33 47 32 24 19"), "नमस्ते हिन्दी");
        assert_eq!(types("hi", "S8 57 S7 57 S6"), "क्ष त्र ज्ञ");
        assert_eq!(types("hi", "G30 SG30 G2 SG53 S52"), "aA1?।");
        // Shortcuts stay what they are.
        assert_eq!(types("hi", "C46 C2"), "c1");
    }

    #[test]
    fn accents() {
        assert_eq!(types("fr", "26 18 S26 S18 26 57 26 26 26 45"), "ê\u{cb}^^^x");
        assert_eq!(types("fr", "16 G11 S3 L3 S16"), "a@2\u{e9}a");
        assert_eq!(types("de", "13 18 S13 S30 44 21 G16 L26"), "éÀyz@Ü");
        assert_eq!(types("es", "39 40 30 S40 22 G40 26 28 30"), "ñáü{a");
        assert_eq!(types("fr", "C16 C30 C2 26 C46 18"), "aq1ce");
    }

    #[test]
    fn no_key_is_a_surprise() {
        for l in &LAYOUTS {
            for held in 0..64 {
                let strokes: Vec<_> = (-5..300).chain([i32::MIN, i32::MAX]).map(|code| Stroke { code, held, caps_lock: code % 2 == 0 }).collect();
                read_strokes(&strokes, l);
            }
        }
    }
}
