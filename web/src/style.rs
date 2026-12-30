//! What each element looks like: the browser's own rules, then the page's.

use alloc::borrow::Cow;
use alloc::boxed::Box;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::css::{self, Around, Sheet};
use crate::html::Document;
use crate::Font;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Display {
    None,
    Inline,
    InlineBlock,
    Block,
    ListItem,
    Flex,
    Grid,
    Table,
    RowGroup,
    Row,
    Cell,
}

/// Pixels and percent together, as `calc(100% - 20px)` needs.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Length {
    Auto,
    Is { px: i32, percent: f32 },
}

pub const ZERO: Length = Length::Is { px: 0, percent: 0.0 };

impl Length {
    pub const fn px(px: i32) -> Self {
        Self::Is { px, percent: 0.0 }
    }

    /// `None` for `auto`.
    pub fn of(self, whole: i32) -> Option<i32> {
        match self {
            Self::Auto => None,
            Self::Is { px, percent } => Some(limit(px + (whole as f32 * percent / 100.0) as i32)),
        }
    }

    pub fn has_percent(self) -> bool {
        matches!(self, Self::Is { percent, .. } if percent != 0.0)
    }
}

/// Keeps sizes from strangers where sums of them do not overflow.
fn limit(px: i32) -> i32 {
    px.clamp(-20_000, 100_000)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Align {
    Start,
    Center,
    End,
    Stretch,
    Between,
    Around,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Vertical {
    Baseline,
    Sub,
    Super,
    Middle,
    Top,
    Bottom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Marker {
    None,
    Disc,
    Circle,
    Square,
    Number,
    Letter(bool),
    Roman(bool),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum LineHeight {
    Normal,
    Times(f32),
    Px(i32),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Track {
    /// As wide as what is in it.
    Auto,
    Px(Length),
    Share(f32),
    /// As many as fit, each at least this wide.
    Fill(i32),
}

/// How an element leaves its usual place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Position {
    Static,
    Relative,
    Absolute,
    /// Stays in the window.
    Fixed,
    /// Moves with the page until it would leave the window.
    Sticky,
}

/// How large a picture is made for its place.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Fit {
    /// Behind an element its own size; an image fills its place.
    None,
    /// All of the place is covered.
    Cover,
    /// All of the picture can be seen.
    Contain,
    Size(Length, Length),
}

/// A picture behind an element.
#[derive(Debug, Clone, PartialEq)]
pub struct Ground {
    pub address: Rc<str>,
    pub fit: Fit,
    /// From left to right, and from top to bottom.
    pub repeat: [bool; 2],
    pub at: [Length; 2],
}

/// Rows or columns of a grid that an element takes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Place {
    /// The first line, counted from 1.
    pub from: Option<i32>,
    /// 0 is all.
    pub span: usize,
}

/// Colours are `0xAARRGGBB`. Sides are in the order top, right, bottom, left.
#[derive(Debug, Clone)]
pub struct Style {
    // These also apply to what is inside.
    pub color: u32,
    pub font: Font,
    pub line_height: LineHeight,
    pub align: Align,
    pub center_blocks: bool,
    pub keep_spaces: bool,
    pub keep_lines: bool,
    pub wrap: bool,
    pub marker: Marker,
    pub hidden: bool,
    /// The mouse goes through it to what is below.
    pub through: bool,
    pub underline: bool,
    pub strike: bool,
    pub upper: Option<bool>,
    pub collapse: bool,
    pub spacing: i32,
    // These do not.
    pub display: Display,
    pub background: u32,
    pub margin: [Length; 4],
    pub padding: [Length; 4],
    pub border: [i32; 4],
    border_drawn: [bool; 4],
    pub border_color: [u32; 4],
    pub radius: i32,
    pub width: Length,
    pub min_width: Length,
    pub max_width: Length,
    pub height: Length,
    pub min_height: Length,
    pub max_height: Length,
    pub border_box: bool,
    /// `Some(true)`: to the right.
    pub float: Option<bool>,
    /// Below floats at the left, at the right.
    pub clear: [bool; 2],
    /// It reaches around the floats in it.
    pub holds_floats: bool,
    pub clips: bool,
    /// Whether overflow is cut off on the x and y axes (`hidden` or `clip`).
    pub cut: [bool; 2],
    overflow_set: [bool; 2],
    pub vertical: Vertical,
    pub column: bool,
    pub wraps: bool,
    pub justify: Align,
    pub items: Align,
    pub align_self: Option<Align>,
    pub grow: f32,
    pub shrink: f32,
    pub basis: Length,
    pub gap: [i32; 2],
    pub tracks: Vec<Track>,
    pub rows: Vec<Track>,
    /// Names of the places in each row of a grid.
    pub areas: Vec<Vec<String>>,
    /// The name of its place in a grid, or else the rows and columns.
    pub area: String,
    pub place: [Place; 2],
    pub position: Position,
    /// Distances from the edges of what it is placed in.
    pub inset: [Length; 4],
    /// What is above others; `None` is the order of the page.
    pub z: Option<i32>,
    /// By how much it is moved in the end; percents are of its own size.
    pub moved: [Length; 2],
    pub ground: Option<Box<Ground>>,
    pub fit: Fit,
    transparent: bool,
    masked: bool,
    away: bool,
    shifted_out: bool,
}

impl Style {
    fn first() -> Self {
        Self {
            color: 0xFF1A1A1A,
            font: Font { size: 16, bold: false, italic: false, mono: false },
            line_height: LineHeight::Normal,
            align: Align::Start,
            center_blocks: false,
            keep_spaces: false,
            keep_lines: false,
            wrap: true,
            marker: Marker::Disc,
            hidden: false,
            through: false,
            underline: false,
            strike: false,
            upper: None,
            collapse: false,
            spacing: 2,
            display: Display::Inline,
            background: 0,
            margin: [ZERO; 4],
            padding: [ZERO; 4],
            border: [3; 4],
            border_drawn: [false; 4],
            border_color: [0; 4],
            radius: 0,
            width: Length::Auto,
            min_width: Length::Auto,
            max_width: Length::Auto,
            height: Length::Auto,
            min_height: ZERO,
            max_height: Length::Auto,
            border_box: false,
            float: None,
            clear: [false; 2],
            holds_floats: false,
            clips: false,
            cut: [false; 2],
            overflow_set: [false; 2],
            vertical: Vertical::Baseline,
            column: false,
            wraps: false,
            justify: Align::Start,
            items: Align::Stretch,
            align_self: None,
            grow: 0.0,
            shrink: 1.0,
            basis: Length::Auto,
            gap: [0; 2],
            tracks: Vec::new(),
            rows: Vec::new(),
            areas: Vec::new(),
            area: String::new(),
            place: [Place { from: None, span: 1 }; 2],
            position: Position::Static,
            inset: [Length::Auto; 4],
            z: None,
            moved: [ZERO; 2],
            ground: None,
            fit: Fit::None,
            transparent: false,
            masked: false,
            away: false,
            shifted_out: false,
        }
    }

    fn inherit(&self) -> Self {
        Self {
            color: self.color,
            font: self.font,
            line_height: self.line_height,
            align: self.align,
            center_blocks: self.center_blocks,
            keep_spaces: self.keep_spaces,
            keep_lines: self.keep_lines,
            wrap: self.wrap,
            marker: self.marker,
            hidden: self.hidden,
            through: self.through,
            underline: self.underline,
            strike: self.strike,
            upper: self.upper,
            collapse: self.collapse,
            spacing: self.spacing,
            ..Self::first()
        }
    }

    /// Whether it leaves no gap where it would be.
    pub fn is_placed(&self) -> bool {
        matches!(self.position, Position::Absolute | Position::Fixed)
    }

    fn ground(&mut self) -> &mut Ground {
        let new = || Ground { address: Rc::from(""), fit: Fit::None, repeat: [true; 2], at: [ZERO; 2] };
        self.ground.get_or_insert_with(|| Box::new(new()))
    }

    /// Reads what the `background` properties say about a picture.
    fn set_ground(&mut self, name: &str, value: &str, data: Option<&Rc<str>>, units: &Units) {
        // Of several pictures the last one: it is the lowest, and the others are often only shades.
        let last = split_commas(value).filter(|v| v.contains("url(")).last();
        let value = last.or(split_commas(value).last()).unwrap_or("");
        if let "background" | "background-image" = name {
            let address = match data {
                Some(d) => Some(Rc::clone(d)),
                None => css::address_ends(value).map(|(from, to)| Rc::from(value[from..to].trim())),
            };
            if name == "background" || address.is_none() {
                self.ground = None;
            }
            let Some(address) = address else { return };
            self.ground().address = address;
        }
        let lower = value.to_ascii_lowercase();
        fn slash(s: &str) -> Option<(&str, &str)> {
            let mut depth = 0i32;
            s.bytes()
                .enumerate()
                .find(|&(_, b)| match b {
                    b'(' => {
                        depth += 1;
                        false
                    }
                    b')' => {
                        depth = (depth - 1).max(0);
                        false
                    }
                    b'/' => depth == 0,
                    _ => false,
                })
                .map(|(i, _)| (&s[..i], &s[i + 1..]))
        }
        let (place, size) = match name {
            "background" => slash(&lower).unwrap_or((&lower, "")),
            "background-size" => ("", &*lower),
            _ => (&*lower, ""),
        };
        let g = self.ground();
        for part in parts(place) {
            match part {
                "no-repeat" => g.repeat = [false; 2],
                "repeat-x" => g.repeat = [true, false],
                "repeat-y" => g.repeat = [false, true],
                "repeat" => g.repeat = [true; 2],
                _ => {}
            }
        }
        if name != "background-size" {
            let share = |percent| Some(Length::Is { px: 0, percent });
            let mut at = [None; 2];
            for part in parts(place).filter(|p| !p.contains('(')) {
                match part {
                    "left" => at[0] = share(0.0),
                    "right" => at[0] = share(100.0),
                    "top" => at[1] = share(0.0),
                    "bottom" => at[1] = share(100.0),
                    _ => {
                        let l = if part == "center" { share(50.0) } else { units.length(part).filter(|l| *l != Length::Auto) };
                        if let (Some(l), Some(i)) = (l, at.iter().position(Option::is_none)) {
                            at[i] = Some(l);
                        }
                    }
                }
            }
            if at != [None; 2] {
                g.at = at.map(|a| a.or(share(50.0)).unwrap_or(ZERO));
            }
        }
        let mut sizes = parts(size).map_while(|p| match p {
            "cover" | "contain" => None,
            p => units.length(p),
        });
        if size.contains("cover") {
            g.fit = Fit::Cover;
        } else if size.contains("contain") {
            g.fit = Fit::Contain;
        } else if let Some(w) = sizes.next() {
            g.fit = Fit::Size(w, sizes.next().unwrap_or(Length::Auto));
        }
    }

    pub fn line(&self) -> i32 {
        let size = self.font.size as f32;
        match self.line_height {
            LineHeight::Normal => (size * 1.2 + 0.5) as i32,
            LineHeight::Times(n) => (size * n + 0.5) as i32,
            LineHeight::Px(px) => px,
        }
        .clamp(0, 2000)
    }
}

/// The browser's own rules.
const OWN: &str = "
address,article,aside,blockquote,body,center,dd,details,dialog,dir,div,dl,dt,fieldset,figcaption,figure,footer,form,
frameset,h1,h2,h3,h4,h5,h6,header,hgroup,hr,html,legend,main,menu,nav,ol,optgroup,p,pre,search,section,summary,ul,xmp{display:block}
head,script,style,title,meta,link,template,datalist,area,base,param,source,track,object,embed,audio,
noframes,noembed,option,dialog,rp,map area{display:none}
body{margin:8px}
p,dl,menu,ol,ul{margin:1em 0} li ul,li ol,dl dl{margin:0}
ul,menu,dir,ol{padding-left:40px} li{display:list-item} ol{list-style:decimal} ul ul{list-style:circle} ul ul ul{list-style:square}
dd{margin-left:40px} blockquote,figure{margin:1em 40px}
h1,h2,h3,h4,h5,h6,b,strong,th,dt{font-weight:bold}
h1{font-size:2em;margin:.67em 0} h2{font-size:1.5em;margin:.83em 0} h3{font-size:1.17em;margin:1em 0}
h4{margin:1.33em 0} h5{font-size:.83em;margin:1.67em 0} h6{font-size:.67em;margin:2.33em 0}
i,em,cite,dfn,var,address{font-style:italic}
pre,xmp,textarea{white-space:pre;margin:1em 0} code,kbd,samp,tt,pre,xmp{font-family:monospace;font-size:.875em} pre code{font-size:1em}
small,sub,sup{font-size:.83em} big{font-size:1.2em} sub{vertical-align:sub} sup{vertical-align:super}
a[href]{color:#0b57d0;text-decoration:underline} u,ins{text-decoration:underline} s,strike,del{text-decoration:line-through}
mark{background:#ffef8a} center{text-align:center}
hr{border-top:1px solid #b8b8c0;margin:.5em 0}
fieldset{border:1px solid #c0c0c8;padding:8px 12px;margin:0 2px} abbr{text-decoration:none}
table{display:table;font-size:1em;color:inherit} caption{display:block;text-align:center} tr{display:table-row}
thead,tbody,tfoot{display:table-row-group} td,th{display:table-cell;padding:1px;vertical-align:middle} th{text-align:center}
audio[controls],video,iframe,img,svg,canvas,select,input,textarea,button,meter,progress{display:inline-block} textarea{margin:0}
iframe{border:1px solid #b4b4be} iframe[frameborder='0'],iframe[frameborder=no]{border:0}
button,input[type=submit],input[type=button],input[type=reset]{background:#ececf0;border:1px solid #b4b4be;border-radius:5px;padding:3px 12px;text-align:center;color:#1a1a1a;font-size:14px;line-height:normal;box-sizing:border-box}
input[type=hidden]{display:none}
";

/// Splits at commas outside of brackets and quotes.
fn split_commas(value: &str) -> impl Iterator<Item = &str> {
    let (mut depth, mut quote, mut escaped) = (0i32, '\0', false);
    value.split(move |c: char| {
        if escaped {
            escaped = false;
            return false;
        }
        if quote != '\0' {
            if c == '\\' {
                escaped = true;
            } else if c == quote {
                quote = '\0';
            }
            return false;
        }
        match c {
            '"' | '\'' => quote = c,
            '(' => depth += 1,
            ')' => depth = (depth - 1).max(0),
            ',' if depth == 0 => return true,
            _ => {}
        }
        false
    })
}

/// Splits at spaces outside of brackets.
fn parts(value: &str) -> impl Iterator<Item = &str> + Clone {
    let mut depth = 0;
    value.split(move |c: char| {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            _ => {}
        }
        depth <= 0 && c.is_ascii_whitespace()
    })
    .filter(|p| !p.is_empty())
}

fn number(v: &str) -> Option<f32> {
    v.trim().parse().ok().filter(|n: &f32| n.is_finite())
}

fn round(n: f32) -> i32 {
    limit((if n < 0.0 { n - 0.5 } else { n + 0.5 }) as i32)
}

const COLORS: &[(&str, u32)] = &[
    ("black", 0), ("white", 0xFFFFFF), ("red", 0xFF0000), ("green", 0x008000), ("blue", 0x0000FF), ("yellow", 0xFFFF00),
    ("gray", 0x808080), ("grey", 0x808080), ("silver", 0xC0C0C0), ("maroon", 0x800000), ("olive", 0x808000),
    ("lime", 0x00FF00), ("aqua", 0x00FFFF), ("cyan", 0x00FFFF), ("teal", 0x008080), ("navy", 0x000080),
    ("fuchsia", 0xFF00FF), ("magenta", 0xFF00FF), ("purple", 0x800080), ("orange", 0xFFA500), ("pink", 0xFFC0CB),
    ("brown", 0xA52A2A), ("gold", 0xFFD700), ("beige", 0xF5F5DC), ("ivory", 0xFFFFF0), ("khaki", 0xF0E68C),
    ("coral", 0xFF7F50), ("tomato", 0xFF6347), ("crimson", 0xDC143C), ("salmon", 0xFA8072), ("indigo", 0x4B0082),
    ("violet", 0xEE82EE), ("plum", 0xDDA0DD), ("orchid", 0xDA70D6), ("tan", 0xD2B48C), ("chocolate", 0xD2691E),
    ("firebrick", 0xB22222), ("darkred", 0x8B0000), ("darkgreen", 0x006400), ("darkblue", 0x00008B),
    ("darkorange", 0xFF8C00), ("darkgray", 0xA9A9A9), ("darkgrey", 0xA9A9A9), ("lightgray", 0xD3D3D3),
    ("lightgrey", 0xD3D3D3), ("dimgray", 0x696969), ("dimgrey", 0x696969), ("gainsboro", 0xDCDCDC),
    ("whitesmoke", 0xF5F5F5), ("snow", 0xFFFAFA), ("ghostwhite", 0xF8F8FF), ("aliceblue", 0xF0F8FF),
    ("lavender", 0xE6E6FA), ("azure", 0xF0FFFF), ("honeydew", 0xF0FFF0), ("linen", 0xFAF0E6), ("seashell", 0xFFF5EE),
    ("lightblue", 0xADD8E6), ("skyblue", 0x87CEEB), ("steelblue", 0x4682B4), ("royalblue", 0x4169E1),
    ("dodgerblue", 0x1E90FF), ("cornflowerblue", 0x6495ED), ("slateblue", 0x6A5ACD), ("slategray", 0x708090),
    ("slategrey", 0x708090), ("midnightblue", 0x191970), ("turquoise", 0x40E0D0), ("lightgreen", 0x90EE90),
    ("seagreen", 0x2E8B57), ("forestgreen", 0x228B22), ("limegreen", 0x32CD32), ("lightyellow", 0xFFFFE0),
    ("wheat", 0xF5DEB3), ("hotpink", 0xFF69B4), ("deeppink", 0xFF1493), ("rebeccapurple", 0x663399),
];

pub fn color(v: &str) -> Option<u32> {
    let v = v.trim().to_ascii_lowercase();
    if v == "transparent" {
        return Some(0);
    }
    if let Some(hex) = v.strip_prefix('#') {
        let n = u32::from_str_radix(hex, 16).ok()?;
        let double = |n: u32, digits: u32| (0..digits).fold(0, |all, i| all | (n >> (i * 4) & 15) * 17 << (i * 8));
        return match hex.len() {
            3 => Some(0xFF00_0000 | double(n, 3)),
            4 => Some(double(n, 4).rotate_right(8)),
            6 => Some(0xFF00_0000 | n),
            8 => Some(n.rotate_right(8)),
            _ => None,
        };
    }
    if let Some((name, inside)) = v.split_once('(') {
        let inside = inside.trim_end_matches(')');
        let mut values = inside.split([',', ' ', '/']).filter(|p| !p.is_empty());
        let mut next = |whole: f32| {
            let v = values.next()?;
            match v.strip_suffix('%') {
                Some(p) => Some(number(p)? * whole / 100.0),
                None => number(v.trim_end_matches("deg")),
            }
        };
        let byte = |v: f32| (v.clamp(0.0, 255.0) + 0.5) as u32;
        let (r, g, b) = match name {
            "rgb" | "rgba" => (next(255.0)?, next(255.0)?, next(255.0)?),
            "hsl" | "hsla" => {
                let (h, s, l) = (next(360.0)?, next(1.0)?.clamp(0.0, 1.0), next(1.0)?.clamp(0.0, 1.0));
                let h = (h % 360.0 + 360.0) % 360.0 / 30.0;
                let a = s * if l < 0.5 { l } else { 1.0 - l };
                let part = |n: f32| {
                    let k = (n + h) % 12.0;
                    (l - a * (k - 3.0).min(9.0 - k).clamp(-1.0, 1.0)) * 255.0
                };
                (part(0.0), part(8.0), part(4.0))
            }
            _ => return None,
        };
        let alpha = next(1.0).unwrap_or(1.0);
        return Some(byte(alpha * 255.0) << 24 | byte(r) << 16 | byte(g) << 8 | byte(b));
    }
    COLORS.iter().find(|c| c.0 == v).map(|c| 0xFF00_0000 | c.1)
}

struct Units {
    em: f32,
    width: i32,
    height: i32,
}

/// What a calculation gives: a length with a part of the whole, or a plain number.
#[derive(Clone, Copy, PartialEq)]
struct Sum {
    px: f32,
    percent: f32,
    plain: bool,
}

const ZERO_SUM: Sum = Sum { px: 0.0, percent: 0.0, plain: true };

impl Sum {
    fn times(self, n: f32) -> Self {
        Self { px: self.px * n, percent: self.percent * n, ..self }
    }
}

impl Units {
    fn length(&self, v: &str) -> Option<Length> {
        let v = v.trim();
        if v.eq_ignore_ascii_case("auto") {
            return Some(Length::Auto);
        }
        let mut rest = v;
        let sum = self.factor(&mut rest, 0)?;
        if !rest.is_empty() || sum.plain && sum.px != 0.0 {
            return None;
        }
        if sum.percent != 0.0 || v.contains('%') {
            return Some(Length::Is { px: round(sum.px), percent: sum.percent.clamp(-1000.0, 1000.0) });
        }
        // A thin line stays visible.
        Some(Length::px(if sum.px > 0.0 { round(sum.px).max(1) } else { round(sum.px) }))
    }

    /// `2px + 50% * (3 - 1)`; takes what it understood from `rest`.
    fn sum(&self, rest: &mut &str, depth: usize) -> Option<Sum> {
        let mut all = self.product(rest, depth)?;
        loop {
            *rest = rest.trim_start();
            let sign = match rest.bytes().next() {
                Some(b'+') => 1.0,
                Some(b'-') => -1.0,
                _ => return Some(all),
            };
            *rest = &rest[1..];
            let one = self.product(rest, depth)?;
            if one.plain != all.plain && one != ZERO_SUM && all != ZERO_SUM {
                return None;
            }
            let plain = one.plain && all.plain;
            all = Sum { px: all.px + sign * one.px, percent: all.percent + sign * one.percent, plain };
        }
    }

    fn product(&self, rest: &mut &str, depth: usize) -> Option<Sum> {
        let mut all = self.factor(rest, depth)?;
        loop {
            *rest = rest.trim_start();
            let Some(op) = rest.bytes().next().filter(|b| b"*/".contains(b)) else { return Some(all) };
            *rest = &rest[1..];
            let one = self.factor(rest, depth)?;
            all = match (op, all.plain, one.plain) {
                (b'*', _, true) => all.times(one.px),
                (b'*', true, _) => one.times(all.px),
                (b'/', _, true) if one.px != 0.0 => all.times(1.0 / one.px),
                _ => return None,
            };
        }
    }

    /// A number with its unit, something in brackets, or `calc`, `min`, `max` and `clamp`.
    fn factor(&self, rest: &mut &str, depth: usize) -> Option<Sum> {
        if depth > 16 {
            return None;
        }
        *rest = rest.trim_start();
        let name = rest.find(|c: char| !c.is_ascii_alphabetic() && c != '-').unwrap_or(rest.len());
        if rest[name..].starts_with('(') {
            let name = rest[..name].to_ascii_lowercase();
            *rest = &rest[name.len() + 1..];
            let mut values = Vec::new();
            loop {
                values.push(self.sum(rest, depth + 1)?);
                *rest = rest.trim_start();
                let end = rest.bytes().next()?;
                *rest = &rest[1..];
                match end {
                    b')' => break,
                    b',' if values.len() < 20 => {}
                    _ => return None,
                }
            }
            // Near enough: what it is on a usual screen.
            let size = |s: &Sum| s.px + s.percent * self.width as f32 / 100.0;
            let least = |a: Sum, b: Sum| if size(&b) < size(&a) { b } else { a };
            let most = |a: Sum, b: Sum| if size(&b) > size(&a) { b } else { a };
            return match (name.as_str(), &values[..]) {
                ("" | "calc", [one]) => Some(*one),
                ("min", _) => values.into_iter().reduce(least),
                ("max", _) => values.into_iter().reduce(most),
                ("clamp", [low, v, high]) => Some(most(*low, least(*v, *high))),
                _ => None,
            };
        }
        let sign = rest.starts_with(['+', '-']) as usize;
        let digits = rest[sign..].find(|c: char| !c.is_ascii_digit() && c != '.').map_or(rest.len(), |i| i + sign);
        let n = number(&rest[..digits])?;
        let end = rest[digits..].find(|c: char| !c.is_ascii_alphabetic() && c != '%').map_or(rest.len(), |i| i + digits);
        let unit = rest[digits..end].to_ascii_lowercase();
        *rest = &rest[end..];
        let px = match unit.as_str() {
            "%" => return Some(Sum { px: 0.0, percent: n, plain: false }),
            "" => return Some(Sum { px: n, percent: 0.0, plain: true }),
            "px" => n,
            "em" => n * self.em,
            "rem" => n * 16.0,
            "pt" => n * 4.0 / 3.0,
            "ex" | "ch" => n * self.em / 2.0,
            "vw" | "dvw" | "svw" | "lvw" => n * self.width as f32 / 100.0,
            "vh" | "dvh" | "svh" | "lvh" => n * self.height as f32 / 100.0,
            "vmin" => n * self.width.min(self.height) as f32 / 100.0,
            "vmax" => n * self.width.max(self.height) as f32 / 100.0,
            "cm" => n * 37.8,
            "mm" => n * 3.78,
            "in" => n * 96.0,
            _ => return None,
        };
        Some(Sum { px, percent: 0.0, plain: false })
    }

    fn px(&self, v: &str) -> Option<i32> {
        self.length(v)?.of(0)
    }
}

fn alignment(v: &str) -> Option<Align> {
    Some(match v {
        "start" | "left" | "flex-start" | "baseline" | "normal" | "justify" => Align::Start,
        "center" => Align::Center,
        "end" | "right" | "flex-end" => Align::End,
        "stretch" => Align::Stretch,
        "space-between" => Align::Between,
        "space-around" | "space-evenly" => Align::Around,
        _ => return None,
    })
}

fn sides<T: Copy>(value: &str, parse: impl Fn(&str) -> Option<T>) -> Option<[T; 4]> {
    let v: Option<Vec<T>> = parts(value).map(parse).collect();
    Some(match v?[..] {
        [a] => [a; 4],
        [a, b] => [a, b, a, b],
        [a, b, c] => [a, b, c, b],
        [a, b, c, d] => [a, b, c, d],
        _ => return None,
    })
}

const SIDES: [&str; 4] = ["top", "right", "bottom", "left"];

impl Style {
    fn set_font_size(&mut self, value: &str, parent: u16, units: &Units) {
        let parent = parent as f32;
        let size = match value {
            "xx-small" => 9.0,
            "x-small" => 10.0,
            "small" => 13.0,
            "medium" | "initial" => 16.0,
            "large" => 18.0,
            "x-large" => 24.0,
            "xx-large" => 32.0,
            "smaller" => parent * 0.83,
            "larger" => parent * 1.2,
            "inherit" => parent,
            _ => match (Units { em: parent, ..*units }).length(value) {
                Some(l @ Length::Is { .. }) => l.of(round(parent)).unwrap_or(16) as f32,
                _ => return,
            },
        };
        self.away |= size < 1.0;
        self.font.size = size.clamp(6.0, 200.0) as u16;
    }

    /// Only the size of the letters, which other lengths depend on, and their colour.
    fn apply_first(&mut self, name: &str, value: &str, parent: &Style, units: &Units) {
        match name {
            "font-size" => self.set_font_size(value, parent.font.size, units),
            "font" => {
                self.font = Font { bold: false, italic: false, mono: false, ..self.font };
                for part in parts(value) {
                    let (size, line) = part.split_once('/').unwrap_or((part, ""));
                    match part {
                        "bold" | "bolder" | "600" | "700" | "800" | "900" => self.font.bold = true,
                        "italic" | "oblique" => self.font.italic = true,
                        "normal" | "100" | "200" | "300" | "400" | "500" => {}
                        _ if size.starts_with(|c: char| c.is_ascii_digit() || c == '.') => {
                            self.set_font_size(size, parent.font.size, units);
                            self.line_height = LineHeight::Normal;
                            if !line.is_empty() {
                                self.set_line_height(line, units);
                            }
                        }
                        _ => {}
                    }
                }
                self.font.mono = value.to_ascii_lowercase().contains("mono");
            }
            "color" => match value {
                "inherit" => self.color = parent.color,
                _ => self.color = color(value).unwrap_or(self.color),
            },
            _ => {}
        }
    }

    fn set_line_height(&mut self, value: &str, units: &Units) {
        let units = Units { em: self.font.size as f32, ..*units };
        self.line_height = match number(value) {
            Some(n) => LineHeight::Times(n.clamp(0.0, 20.0)),
            None => match units.length(value) {
                Some(l @ Length::Is { .. }) => LineHeight::Px(l.of(self.font.size as i32).unwrap_or(0)),
                _ => LineHeight::Normal,
            },
        };
    }

    fn set_border(&mut self, which: &[usize], value: &str, units: &Units) {
        let (mut width, mut drawn, mut tint) = (3, false, self.color);
        for part in parts(value) {
            match part {
                "none" | "hidden" => drawn = false,
                "solid" | "dashed" | "dotted" | "double" | "groove" | "ridge" | "inset" | "outset" => drawn = true,
                "thin" => width = 1,
                "medium" | "thick" => width = 3,
                _ => match (units.px(part), color(part)) {
                    (Some(px), _) => width = px,
                    (_, Some(c)) => tint = c,
                    _ => {}
                },
            }
        }
        for s in which {
            (self.border[*s], self.border_drawn[*s], self.border_color[*s]) = (width.clamp(0, 500), drawn, tint);
        }
    }

    fn apply(&mut self, name: &str, value: &str, data: Option<&Rc<str>>, parent: &Style, units: &Units) {
        let lower = value.to_ascii_lowercase();
        let v = lower.as_str();
        let set = |to: &mut Length, l: Option<Length>| *to = l.unwrap_or(*to);
        // Sizes that say "nothing special".
        let size = match v {
            "none" | "initial" | "unset" | "fit-content" | "max-content" | "min-content" => Some(Length::Auto),
            _ => units.length(v),
        };
        if let Some((what, side)) = name.split_once('-') {
            let side = match side {
                "inline-start" => "left",
                "inline-end" => "right",
                "block-start" => "top",
                "block-end" => "bottom",
                s => s,
            };
            if let Some(i) = SIDES.iter().position(|s| *s == side) {
                match what {
                    "margin" => return set(&mut self.margin[i], units.length(v)),
                    "padding" => return set(&mut self.padding[i], units.length(v)),
                    "border" => return self.set_border(&[i], v, units),
                    _ => {}
                }
            }
            if let (Some(i), "border") = (SIDES.iter().position(|s| side.starts_with(s) && side.contains('-')), what) {
                match side.rsplit('-').next() {
                    Some("width") => self.border[i] = units.px(v).unwrap_or(self.border[i]).clamp(0, 500),
                    Some("style") => self.border_drawn[i] = !matches!(v, "none" | "hidden"),
                    Some("color") => self.border_color[i] = color(v).unwrap_or(self.border_color[i]),
                    _ => {}
                }
                return;
            }
        }
        match name {
            "display" => {
                self.display = match v {
                    "none" => Display::None,
                    "inline" | "contents" => Display::Inline,
                    "inline-block" | "inline-flex" | "inline-grid" | "inline-table" => Display::InlineBlock,
                    "block" | "flow-root" => Display::Block,
                    "list-item" => Display::ListItem,
                    "flex" | "-webkit-flex" => Display::Flex,
                    "grid" => Display::Grid,
                    "table" => Display::Table,
                    "table-row-group" | "table-header-group" | "table-footer-group" => Display::RowGroup,
                    "table-row" => Display::Row,
                    "table-cell" => Display::Cell,
                    _ => self.display,
                }
            }
            "background-image" | "background-repeat" | "background-position" | "background-size" => {
                self.set_ground(name, value, data, units);
                // Of a gradient, its first colour.
                if name == "background-image" && v.contains("gradient(") && self.background == 0 {
                    self.apply("background-color", v, None, parent, units);
                }
            }
            "background" | "background-color" => {
                if name == "background" {
                    self.set_ground(name, value, data, units);
                }
                // Of a gradient, its first colour.
                let first = parts(v).find_map(color);
                let gradient = || v.split_once("gradient(")?.1.split_inclusive([',', ')']).find_map(|p| {
                    let p = p.trim().trim_end_matches(',');
                    color(p).or_else(|| color(parts(p).next()?))
                });
                match first.or_else(gradient) {
                    Some(c) => self.background = c,
                    None if name == "background" || v == "none" => self.background = 0,
                    None => {}
                }
            }
            "margin" => self.margin = sides(v, |v| units.length(v)).unwrap_or(self.margin),
            "padding" => self.padding = sides(v, |v| units.length(v)).unwrap_or(self.padding),
            "margin-inline" | "padding-inline" => {
                let to = if name.starts_with('m') { &mut self.margin } else { &mut self.padding };
                if let Some([start, end, ..]) = sides(v, |v| units.length(v)) {
                    (to[3], to[1]) = (start, end);
                }
            }
            "margin-block" | "padding-block" => {
                let to = if name.starts_with('m') { &mut self.margin } else { &mut self.padding };
                if let Some([start, end, ..]) = sides(v, |v| units.length(v)) {
                    (to[0], to[2]) = (start, end);
                }
            }
            "border" => self.set_border(&[0, 1, 2, 3], v, units),
            "border-width" => {
                let width = |v: &str| units.px(v).or(Some(3)).map(|w| w.clamp(0, 500));
                self.border = sides(v, width).unwrap_or(self.border);
            }
            "border-style" => {
                self.border_drawn = sides(v, |v| Some(!matches!(v, "none" | "hidden"))).unwrap_or(self.border_drawn)
            }
            "border-color" => self.border_color = sides(v, color).unwrap_or(self.border_color),
            "border-radius" => {
                self.radius = match units.length(parts(v).next().unwrap_or("")) {
                    Some(l) if l.has_percent() => 1000,
                    Some(l) => l.of(0).unwrap_or(0).max(0),
                    None => self.radius,
                }
            }
            "border-collapse" => self.collapse = v == "collapse",
            "border-spacing" => self.spacing = parts(v).next().and_then(|v| units.px(v)).unwrap_or(2).clamp(0, 100),
            "width" => set(&mut self.width, size),
            "max-width" => set(&mut self.max_width, size),
            "min-width" => set(&mut self.min_width, size),
            "height" => set(&mut self.height, size),
            "min-height" => set(&mut self.min_height, size),
            "max-height" => set(&mut self.max_height, size),
            "box-sizing" => self.border_box = v == "border-box",
            "float" => {
                self.float = match v {
                    "left" | "inline-start" => Some(false),
                    "right" | "inline-end" => Some(true),
                    _ => None,
                }
            }
            "clear" => self.clear = [matches!(v, "left" | "both"), matches!(v, "right" | "both")],
            "overflow" | "overflow-x" | "overflow-y" => {
                let kind = |p: &str| match p {
                    "visible" | "initial" | "unset" => Some((false, false)),
                    "hidden" | "clip" => Some((true, true)),
                    "auto" | "scroll" | "overlay" => Some((true, false)),
                    _ => None,
                };
                let mut it = parts(v);
                let (Some(first), second, None) = (it.next().and_then(kind), it.next(), it.next()) else { return };
                let second = match second {
                    Some(s) if name == "overflow" => match kind(s) {
                        Some(v) => v,
                        None => return,
                    },
                    Some(_) => return,
                    None => first,
                };
                if name != "overflow-y" {
                    (self.overflow_set[0], self.cut[0]) = first;
                }
                if name != "overflow-x" {
                    (self.overflow_set[1], self.cut[1]) = if name == "overflow" { second } else { first };
                }
                self.clips = self.overflow_set[0] || self.overflow_set[1];
            }
            "position" => {
                self.position = match v {
                    "relative" => Position::Relative,
                    "absolute" => Position::Absolute,
                    "fixed" => Position::Fixed,
                    "sticky" | "-webkit-sticky" => Position::Sticky,
                    _ => Position::Static,
                }
            }
            "left" | "top" | "right" | "bottom" => {
                let i = SIDES.iter().position(|s| *s == name).unwrap_or(0);
                self.away |= name != "bottom" && units.px(v).is_some_and(|px| px <= -900);
                set(&mut self.inset[i], units.length(v));
            }
            "inset" => self.inset = sides(v, |v| units.length(v)).unwrap_or(self.inset),
            "z-index" => self.z = v.parse::<i64>().ok().map(|z| z.clamp(-1_000_000_000, 1_000_000_000) as i32),
            "transform" | "translate" => {
                self.moved = [ZERO; 2];
                let mut hidden = false;
                let mut move_by = |axis: usize, v: &str| {
                    let Some(l) = units.length(v).filter(|l| *l != Length::Auto) else { return };
                    // Menus wait outside of the window until a script moves them in.
                    hidden |= matches!(l, Length::Is { percent, .. } if percent.abs() >= 100.0);
                    self.moved[axis] = l;
                };
                if name == "translate" {
                    parts(v).take(2).enumerate().for_each(|(i, v)| move_by(i, v));
                }
                for (what, values) in v.split_inclusive(')').filter_map(|p| p.trim().trim_end_matches(')').split_once('(')) {
                    let mut values = values.split(',').enumerate();
                    match what {
                        "translate" | "translate3d" => values.by_ref().take(2).for_each(|(i, v)| move_by(i, v)),
                        "translatex" => values.for_each(|(_, v)| move_by(0, v)),
                        "translatey" => values.for_each(|(_, v)| move_by(1, v)),
                        "scale" | "scalex" | "scaley" => self.away |= values.any(|v| number(v.1) == Some(0.0)),
                        _ => {}
                    }
                }
                self.shifted_out = hidden;
            }
            "object-fit" => {
                self.fit = match v {
                    "cover" => Fit::Cover,
                    "contain" | "scale-down" => Fit::Contain,
                    _ => Fit::None,
                }
            }
            "text-indent" => self.away |= size.and_then(|l| l.of(1000)).is_some_and(|px| px <= -900),
            "clip" => self.away |= v.starts_with("rect(") && v.contains(['0', '1']) && !v.contains(['2', '3', '4', '5']),
            "clip-path" => self.away |= v == "inset(50%)" || v == "inset(100%)",
            // Icons that are cut out of their colour would be plain boxes.
            "mask" | "mask-image" | "-webkit-mask" | "-webkit-mask-image" => self.masked = v.contains("url("),
            "opacity" => self.transparent = number(v) == Some(0.0),
            "pointer-events" => self.through = v == "none",
            "visibility" => self.hidden = matches!(v, "hidden" | "collapse"),
            "font-weight" => {
                self.font.bold = match v {
                    "bold" | "bolder" => true,
                    "inherit" => parent.font.bold,
                    _ => number(v).is_some_and(|n| n >= 600.0),
                }
            }
            "font-style" => self.font.italic = matches!(v, "italic" | "oblique"),
            "font-family" if v != "inherit" => self.font.mono = v.contains("mono") || v.contains("courier") || v.contains("consolas"),
            "line-height" if v != "inherit" => self.set_line_height(v, units),
            "text-align" => match v {
                "inherit" => self.align = parent.align,
                _ => self.align = alignment(v.trim_start_matches("-webkit-")).unwrap_or(self.align),
            },
            "text-decoration" | "text-decoration-line" => {
                // Lines of what is around stay, except that links may lose their own.
                let has = |what| parts(v).any(|p| p == what);
                self.underline = has("underline") || parent.underline;
                self.strike = has("line-through") || parent.strike;
            }
            "text-transform" => {
                self.upper = match v {
                    "uppercase" => Some(true),
                    "lowercase" => Some(false),
                    _ => None,
                }
            }
            "white-space" => {
                (self.keep_spaces, self.keep_lines, self.wrap) = match v {
                    "pre" => (true, true, false),
                    "pre-wrap" | "break-spaces" => (true, true, true),
                    "pre-line" => (false, true, true),
                    "nowrap" => (false, false, false),
                    "inherit" => (parent.keep_spaces, parent.keep_lines, parent.wrap),
                    "normal" | "initial" => (false, false, true),
                    _ => return,
                }
            }
            "vertical-align" => {
                self.vertical = match v {
                    "sub" => Vertical::Sub,
                    "super" => Vertical::Super,
                    "middle" => Vertical::Middle,
                    "top" | "text-top" => Vertical::Top,
                    "bottom" | "text-bottom" => Vertical::Bottom,
                    _ => Vertical::Baseline,
                }
            }
            "list-style" | "list-style-type" => {
                for part in parts(v) {
                    self.marker = match part {
                        "none" => Marker::None,
                        "disc" => Marker::Disc,
                        "circle" => Marker::Circle,
                        "square" => Marker::Square,
                        "decimal" | "decimal-leading-zero" => Marker::Number,
                        "lower-alpha" | "lower-latin" => Marker::Letter(false),
                        "upper-alpha" | "upper-latin" => Marker::Letter(true),
                        "lower-roman" => Marker::Roman(false),
                        "upper-roman" => Marker::Roman(true),
                        _ => self.marker,
                    }
                }
            }
            "flex-direction" => self.column = v.starts_with("column"),
            "flex-wrap" => self.wraps = v.starts_with("wrap"),
            "flex-flow" => (self.column, self.wraps) = (v.contains("column"), parts(v).any(|p| p.starts_with("wrap"))),
            "justify-content" => self.justify = alignment(v).unwrap_or(self.justify),
            "align-items" => self.items = alignment(v).unwrap_or(self.items),
            "align-self" => self.align_self = alignment(v),
            "flex-grow" => self.grow = number(v).unwrap_or(0.0).clamp(0.0, 1000.0),
            "flex-shrink" => self.shrink = number(v).unwrap_or(1.0).clamp(0.0, 1000.0),
            "flex-basis" => set(&mut self.basis, size),
            "flex" => {
                (self.grow, self.shrink, self.basis) = match v {
                    "none" => (0.0, 0.0, Length::Auto),
                    "auto" => (1.0, 1.0, Length::Auto),
                    "initial" => (0.0, 1.0, Length::Auto),
                    _ => {
                        let mut numbers = parts(v).filter_map(number).map(|n| n.clamp(0.0, 1000.0));
                        let grow = numbers.next().unwrap_or(1.0);
                        let shrink = numbers.next().unwrap_or(1.0);
                        let basis = parts(v).filter(|p| number(p).is_none()).find_map(|p| units.length(p));
                        (grow, shrink, basis.unwrap_or(ZERO))
                    }
                }
            }
            "gap" | "grid-gap" => {
                let mut values = parts(v).filter_map(|v| units.px(v)).map(|g| g.clamp(0, 1000));
                let row = values.next().unwrap_or(0);
                self.gap = [row, values.next().unwrap_or(row)];
            }
            "row-gap" | "grid-row-gap" => self.gap[0] = units.px(v).unwrap_or(0).clamp(0, 1000),
            "column-gap" | "grid-column-gap" => self.gap[1] = units.px(v).unwrap_or(0).clamp(0, 1000),
            "grid-template-columns" => self.tracks = tracks(v, units),
            "grid-template-rows" => self.rows = tracks(v, units),
            "grid-template-areas" => self.areas = areas(v),
            "grid-template" => {
                let (rows, columns) = v.split_once('/').unwrap_or((v, ""));
                self.tracks = tracks(columns, units);
                self.areas = areas(rows);
                // Heights stand after the names of each row.
                let bare: String = rows.split(['"', '\'']).step_by(2).collect::<Vec<_>>().join(" ");
                self.rows = if self.areas.is_empty() { tracks(rows, units) } else { tracks(&bare, units) };
            }
            "grid-column" | "grid-row" => {
                let (from, to) = v.split_once('/').unwrap_or((v, ""));
                self.place[(name == "grid-column") as usize] = place(from, to);
            }
            "grid-column-start" | "grid-row-start" => self.place[name.starts_with("grid-column") as usize].from = v.parse().ok(),
            "grid-column-end" | "grid-row-end" => {
                let p = &mut self.place[name.starts_with("grid-column") as usize];
                let from = p.from.map(|f| f.to_string()).unwrap_or_default();
                *p = place(&from, v);
            }
            "grid-area" => {
                let mut lines = v.split('/');
                let mut next = || lines.next().unwrap_or("").trim();
                let [top, left, bottom, right] = [next(), next(), next(), next()];
                self.area.clear();
                if left.is_empty() && !top.starts_with(|c: char| c.is_ascii_digit()) {
                    self.area = value.trim().into();
                } else {
                    self.place = [place(top, bottom), place(left, right)];
                }
            }
            _ => {}
        }
    }

    /// Attributes from before there were style sheets.
    fn apply_attributes(&mut self, doc: &Document, n: usize, units: &Units) {
        let tag = doc.tag(n);
        let attr = |name| doc.attr(n, name).map(str::trim).filter(|v| !v.is_empty());
        let size = |v: &str| match v.strip_suffix('%') {
            Some(p) => number(p).map(|percent| Length::Is { px: 0, percent: percent.clamp(0.0, 1000.0) }),
            None => number(v.trim_end_matches("px")).map(|n| Length::px(round(n))),
        };
        let table = matches!(tag, "table" | "td" | "th" | "tr" | "tbody" | "thead" | "body");
        if table || matches!(tag, "img" | "svg" | "video" | "iframe" | "hr" | "col") {
            self.width = attr("width").and_then(size).unwrap_or(self.width);
            self.height = attr("height").and_then(size).unwrap_or(self.height);
        }
        if table {
            let old = |v: &str| color(v).or_else(|| color(&(String::from("#") + v)));
            self.background = attr("bgcolor").and_then(old).unwrap_or(self.background);
        }
        if let Some(align) = attr("align").map(str::to_ascii_lowercase) {
            match tag {
                "table" if align == "center" => (self.margin[1], self.margin[3]) = (Length::Auto, Length::Auto),
                "img" | "table" if align != "center" => {
                    self.float = match align.as_str() {
                        "left" => Some(false),
                        "right" => Some(true),
                        _ => None,
                    }
                }
                _ => {
                    self.align = alignment(&align).unwrap_or(self.align);
                    self.center_blocks = align == "center";
                }
            }
        }
        if let Some(v) = attr("valign") {
            self.apply("vertical-align", v, None, &Style::first(), units);
        }
        match tag {
            "center" => self.center_blocks = true,
            "table" => {
                // What is around a table does not change how text is aligned in it.
                (self.align, self.center_blocks) = (Align::Start, false);
                self.spacing = attr("cellspacing").and_then(number).map_or(self.spacing, |n| round(n).clamp(0, 100));
                if attr("border").is_some_and(|b| b != "0") {
                    self.set_border(&[0, 1, 2, 3], "1px solid #909098", units);
                }
            }
            "td" | "th" => {
                if let Some(table) = doc.is_inside(n, "table") {
                    let of = |name| doc.attr(table, name).and_then(number);
                    if let Some(padding) = of("cellpadding") {
                        self.padding = [Length::px(round(padding).clamp(0, 200)); 4];
                    }
                    if doc.attr(table, "border").is_some_and(|b| b != "0") {
                        self.set_border(&[0, 1, 2, 3], "1px solid #909098", units);
                    }
                }
                if doc.attr(n, "nowrap").is_some() {
                    self.wrap = false;
                }
            }
            "font" => {
                self.color = attr("color").and_then(color).unwrap_or(self.color);
                if let Some(size) = attr("size") {
                    let of = |n: i32| [10, 10, 13, 16, 18, 24, 32, 48][n.clamp(1, 7) as usize];
                    let n = size.trim_start_matches('+').parse().unwrap_or(3);
                    self.font.size = of(if size.starts_with(['+', '-']) { 3 + n } else { n });
                }
            }
            "body" => self.color = attr("text").and_then(color).unwrap_or(self.color),
            _ => {}
        }
    }
}

/// Two lines of a grid, or one and how many tracks.
fn place(from: &str, to: &str) -> Place {
    let (from, to) = (from.trim(), to.trim());
    let span = |v: &str| v.strip_prefix("span")?.trim().parse::<usize>().ok();
    let line = |v: &str| v.parse::<i32>().ok().filter(|n| (-1000..1000).contains(n));
    let first = line(from).filter(|n| *n > 0);
    let span = match (span(from).or(span(to)), line(from), line(to)) {
        (Some(n), _, _) => n.clamp(1, 24),
        (_, Some(_), Some(to)) if to < 0 => 0,
        (_, Some(from), Some(to)) => (to - from).clamp(1, 24) as usize,
        _ => 1,
    };
    Place { from: first, span }
}

/// `"a a" "b c"`: a text for each row.
fn areas(v: &str) -> Vec<Vec<String>> {
    let rows = v.split(['"', '\'']).skip(1).step_by(2).take(50);
    rows.map(|r| r.split_ascii_whitespace().take(24).map(String::from).collect()).collect()
}

fn tracks(v: &str, units: &Units) -> Vec<Track> {
    let one = |v: &str| {
        let v = v.trim();
        if let Some(inside) = v.strip_prefix("minmax(") {
            // What it grows to counts.
            let (min, max) = inside.trim_end_matches(')').split_once(',').unwrap_or((inside, ""));
            let max = max.trim();
            return match max.strip_suffix("fr") {
                Some(n) => Track::Share(number(n).unwrap_or(1.0)),
                None => match (units.length(max), units.length(min)) {
                    (Some(l @ Length::Is { .. }), _) => Track::Px(l),
                    // As wide as what is in it.
                    _ if matches!(max, "auto" | "max-content" | "min-content") => Track::Auto,
                    (_, Some(l @ Length::Is { .. })) => Track::Px(l),
                    _ => Track::Share(1.0),
                },
            };
        }
        match (v.strip_suffix("fr").and_then(number), units.length(v)) {
            (Some(n), _) => Track::Share(n.clamp(0.1, 1000.0)),
            (_, Some(l @ Length::Is { .. })) => Track::Px(l),
            _ => Track::Auto,
        }
    };
    let mut out = Vec::new();
    for part in parts(v) {
        if matches!(part, "none" | "subgrid" | "initial") {
            return Vec::new();
        }
        if part.starts_with('[') {
            continue; // Names of lines.
        }
        match part.strip_prefix("repeat(").and_then(|p| p.strip_suffix(')')).and_then(|p| p.split_once(',')) {
            Some((count, what)) if count.trim().starts_with("auto") => {
                let least = what.trim().strip_prefix("minmax(").unwrap_or(what).split([',', ')']).next().unwrap_or("");
                out.push(Track::Fill(units.length(least).and_then(|l| l.of(units.width)).unwrap_or(200).max(40)));
            }
            Some((count, what)) => {
                for _ in 0..count.trim().parse().unwrap_or(1).clamp(1, 24) {
                    out.extend(parts(what).map(one));
                }
            }
            None => out.push(one(part)),
        }
        if out.len() > 24 {
            break;
        }
    }
    out.truncate(24);
    out
}

/// Puts in the values of `var(--name)`, which `find` knows.
pub fn with_variables<'a>(value: &str, find: impl Fn(&str) -> Option<&'a str>) -> Option<String> {
    let mut text = String::from(value);
    for _ in 0..40 {
        let Some(at) = text.rfind("var(") else { return Some(text) };
        let mut depth = 0;
        let end = text[at..].bytes().position(|b| {
            depth += (b == b'(') as i32 - (b == b')') as i32;
            b == b')' && depth == 0
        })?;
        let inside = &text[at + 4..at + end];
        let (name, other) = inside.split_once(',').map_or((inside, None), |(n, o)| (n, Some(o)));
        let new = find(name.trim()).or(other)?.trim();
        text = [&text[..at], new, &text[at + end + 1..]].concat();
        if text.len() > 4000 {
            return None;
        }
    }
    None
}

/// The variables that elements have otherwise than what they are in.
struct Variables<'a> {
    /// Without a value: it was taken away.
    own: BTreeMap<Cow<'a, str>, Option<Cow<'a, str>>>,
    above: Option<Rc<Variables<'a>>>,
}

/// What the texts of all variables of a page may need.
const MAX_VARIABLES: usize = 8 << 20;

fn variable<'s>(mut here: Option<&'s Rc<Variables>>, sheet: &'s Sheet, name: &str) -> Option<&'s str> {
    while let Some(v) = here {
        if let Some(value) = v.own.get(name) {
            return value.as_deref();
        }
        here = v.above.as_ref();
    }
    sheet.variables.get(name).map(String::as_str)
}

/// Those of an element whose declarations are these, the strongest last.
fn variables<'a>(above: Option<Rc<Variables<'a>>>, sheet: &'a Sheet, declared: &[Said<'a>], left: &mut usize) -> Option<Rc<Variables<'a>>> {
    let mut raw: BTreeMap<&str, &Said> = BTreeMap::new();
    raw.extend(declared.iter().filter(|d| d.0.starts_with("--")).map(|d| (&*d.0, d)));
    let mut own = BTreeMap::new();
    for (name, said) in &raw {
        let find = |name: &str| match raw.get(name) {
            Some(said) => Some(&*said.1),
            None => variable(above.as_ref(), sheet, name),
        };
        let value = match &said.1 {
            v if v.contains("var(") => with_variables(v, find).map(Cow::Owned),
            v if matches!(&**v, "initial") => None,
            v if matches!(&**v, "inherit" | "unset") => continue,
            v => Some(v.clone()),
        };
        // Many pages set the same ones again on every element.
        if value.as_deref() == variable(above.as_ref(), sheet, name) {
            continue;
        }
        let size = 100 + name.len() + value.as_ref().map_or(0, |v| v.len());
        if size > *left {
            break;
        }
        *left -= size;
        own.insert(said.0.clone(), value);
    }
    if own.is_empty() { above } else { Some(Rc::new(Variables { own, above })) }
}

/// Name, value, and any `data:` picture address moved out of the value.
type Said<'a> = (Cow<'a, str>, Cow<'a, str>, Option<Rc<str>>);

/// What the page says about an element, the strongest last.
fn said<'a>(doc: &Document, n: usize, around: &Around, sheet: &'a Sheet, seen: &mut BTreeSet<Rc<str>>) -> Vec<Said<'a>> {
    let page = sheet.matching(doc, n, around);
    let inline = doc.attr(n, "style").map(css::declarations).unwrap_or_default();
    // Those of a sheet are shared already, and comparing long ones for each element takes time.
    let intern = |d: Option<Rc<str>>, seen: &mut BTreeSet<Rc<str>>| {
        d.map(|addr| match seen.get(&addr) {
            Some(kept) => Rc::clone(kept),
            None => {
                seen.insert(Rc::clone(&addr));
                addr
            }
        })
    };
    let mut out = Vec::with_capacity(page.len() + inline.len());
    for important in [false, true] {
        out.extend(page.iter().filter(|d| d.2 == important).map(|d| (Cow::Borrowed(d.0.as_str()), Cow::Borrowed(d.1.as_str()), d.3.clone())));
        out.extend(inline.iter().filter(|d| d.2 == important).map(|d| (Cow::Owned(d.0.clone()), Cow::Owned(d.1.clone()), intern(d.3.clone(), seen))));
    }
    out
}

/// The styles of all elements of a document.
pub struct Styles {
    styles: Vec<Option<Box<Style>>>,
    /// Text that rules add before and after what is in an element.
    texts: [BTreeMap<usize, String>; 2],
}

impl Styles {
    /// For a window of this size.
    pub fn new(doc: &Document, sheet: &Sheet, width: i32, height: i32) -> Self {
        let mut own = Sheet::default();
        own.add(OWN, width);
        let mut styles: Vec<Option<Box<Style>>> = Vec::with_capacity(doc.nodes.len());
        styles.push(Some(Box::new(Style { display: Display::Block, ..Style::first() })));
        let mut around = alloc::vec![Around::default(); doc.nodes.len()];
        let mut known: Vec<Option<Rc<Variables>>> = alloc::vec![None; doc.nodes.len()];
        let mut left = MAX_VARIABLES;
        let mut seen: BTreeSet<Rc<str>> = BTreeSet::new();
        // Parents come before what is in them.
        for n in 1..doc.nodes.len() {
            let parent = doc.nodes[n].parent;
            if !doc.is_text(n) {
                around[n] = if parent == 0 { Around::default() } else { around[parent] };
            }
            let here = around[n];
            if !doc.is_text(n) {
                // From here on for what is inside of it.
                around[n] = here.inside(doc, n);
            }
            let style = match &styles[parent] {
                Some(above) if !doc.is_text(n) => {
                    let said = said(doc, n, &here, sheet, &mut seen);
                    known[n] = variables(known[parent].clone(), sheet, &said, &mut left);
                    let find = |name: &str| variable(known[n].as_ref(), sheet, name);
                    let ready = said.iter().filter(|d| !d.0.starts_with("--"));
                    let ready: Vec<(&str, String, Option<&Rc<str>>)> = ready.filter_map(|(name, value, data)| Some((&**name, with_variables(value, find)?, data.as_ref()))).collect();
                    Some(Box::new(style(doc, n, above, &here, &own, &ready, (width, height))))
                }
                _ => None,
            };
            styles.push(style);
        }
        let texts = [false, true].map(|after| {
            let shown = |n: &usize| styles[*n].as_ref().is_some_and(|s| s.display != Display::None);
            let text = |n: usize| Some((n, sheet.text(doc, n, &around[doc.nodes[n].parent], after)?));
            (1..doc.nodes.len()).filter(shown).filter_map(text).collect()
        });
        for n in 1..doc.nodes.len() {
            if let Some(s) = &mut styles[n] {
                s.holds_floats = s.clips || sheet.clears_after(doc, n, &around[doc.nodes[n].parent]);
            }
        }
        Self { styles, texts }
    }

    pub fn text(&self, n: usize, after: bool) -> Option<&str> {
        self.texts[after as usize].get(&n).map(String::as_str)
    }

    /// Of an element; for text, that of what it is in.
    pub fn of<'a>(&'a self, doc: &Document, n: usize) -> &'a Style {
        let n = if doc.is_text(n) { doc.nodes[n].parent } else { n };
        self.styles[n].as_deref().or(self.styles[0].as_deref()).expect("node 0 has a style")
    }
}

/// `own`: the sheet of the browser; `ready`: what the page says.
fn style(doc: &Document, n: usize, parent: &Style, around: &Around, own: &Sheet, ready: &[(&str, String, Option<&Rc<str>>)], (width, height): (i32, i32)) -> Style {
    let mut s = parent.inherit();
    let tag = doc.tag(n);
    let mut units = Units { em: s.font.size as f32, width, height };
    let own = own.matching(doc, n, around);

    for (name, value, _, _) in &own {
        s.apply_first(name, value, parent, &units);
    }
    units.em = s.font.size as f32;
    for (name, value, _, data) in &own {
        s.apply(name, value, data.as_ref(), parent, &units);
    }
    s.apply_attributes(doc, n, &units);
    for (name, value, _) in ready {
        s.apply_first(name, value, parent, &units);
    }
    units.em = s.font.size as f32;
    s.border_color = s.border_color.map(|c| if c == 0 { s.color } else { c });
    for (name, value, data) in ready {
        s.apply(name, value, *data, parent, &units);
    }

    for i in 0..4 {
        if !s.border_drawn[i] {
            s.border[i] = 0;
        }
    }
    if s.masked {
        s.background = 0;
        s.ground = None;
    }
    s.padding = s.padding.map(|p| if p == Length::Auto { ZERO } else { p });
    let shut = |l: Length| l.of(0).is_some_and(|px| px <= 1) && !l.has_percent();
    // With a padding it is a place for a picture, as high as a part of the width.
    let empty = [0, 2].iter().all(|i| s.padding[*i] == ZERO);
    let closed = s.clips && empty && (shut(s.height) || shut(s.max_height)) && !doc.tag(n).starts_with("html");
    if s.ground.as_ref().is_some_and(|g| g.address.is_empty()) {
        s.ground = None;
    }
    let placed = s.is_placed();
    let lost = s.away || (s.transparent || s.shifted_out) && placed || closed;
    let shown = tag != "body" && tag != "html";
    if shown && (lost || doc.attr(n, "hidden").is_some() || doc.attr(n, "aria-hidden") == Some("true") && placed) {
        s.display = Display::None;
    }
    // A closed "more" shows only its title.
    let above = doc.nodes[n].parent;
    if doc.tag(above) == "details" && doc.attr(above, "open").is_none() && tag != "summary" {
        s.display = Display::None;
    }
    if s.display == Display::Inline && (s.float.is_some() || placed) {
        s.display = Display::Block;
    }
    let field = matches!(tag, "textarea" | "select") || tag == "input" && is_field(doc, n);
    if field {
        // The browser draws these itself.
        (s.padding, s.border, s.background, s.color) = ([ZERO; 4], [0; 4], 0, 0xFF1A1A1A);
        s.border_box = true;
    }
    s
}

/// An input that is not a button.
pub fn is_field(doc: &Document, n: usize) -> bool {
    !matches!(doc.field_kind(n).to_ascii_lowercase().as_str(), "submit" | "button" | "reset" | "image" | "hidden")
}
