//! Colors. The number of a theme is its position in [`THEMES`].

pub struct Theme {
    pub name: &'static str,
    /// Behind the windows if there is no memory for a wallpaper.
    pub ground: u32,
    pub bar: u32,
    pub window: u32,
    pub sidebar: u32,
    pub card: u32,
    /// Menus, dialogs and raised surfaces.
    pub raised: u32,
    pub border: u32,
    /// Hairline dividers between groups and rows.
    pub line: u32,
    pub hover: u32,
    pub pressed: u32,
    pub selection: u32,
    pub accent: u32,
    pub accent_soft: u32,
    /// Fill of the main action button, readable with white text.
    pub button: u32,
    pub text: u32,
    pub muted: u32,
    pub green: u32,
    pub amber: u32,
}

pub static THEMES: [Theme; 4] = [
    Theme {
        name: "Midnight",
        ground: 0x060B1A,
        bar: 0x0A0E1C,
        window: 0x121624,
        sidebar: 0x0E1220,
        card: 0x1B2234,
        raised: 0x222A40,
        border: 0x313D54,
        line: 0x263044,
        hover: 0x242E44,
        pressed: 0x2E3B56,
        selection: 0x1B3B59,
        accent: 0x38BDF8,
        accent_soft: 0x16354E,
        button: 0x2563EB,
        text: 0xF3F6FC,
        muted: 0x9AA6BE,
        green: 0x34D399,
        amber: 0xFBBF24,
    },
    Theme {
        name: "Daylight",
        ground: 0xDBEAFE,
        bar: 0xFFFFFF,
        window: 0xFFFFFF,
        sidebar: 0xF5F7FA,
        card: 0xECEFF5,
        raised: 0xFFFFFF,
        border: 0xCFD7E3,
        line: 0xE2E7EF,
        hover: 0xE1E6EE,
        pressed: 0xD4DBE6,
        selection: 0xDCEAFF,
        accent: 0x2563EB,
        accent_soft: 0xDBEAFE,
        button: 0x2563EB,
        text: 0x0F172A,
        muted: 0x5B6779,
        green: 0x059669,
        amber: 0xD97706,
    },
    Theme {
        name: "Nord",
        ground: 0x1D2129,
        bar: 0x20252E,
        window: 0x2E3440,
        sidebar: 0x262B35,
        card: 0x383F4E,
        raised: 0x3E4657,
        border: 0x4F5A6E,
        line: 0x434C5E,
        hover: 0x414A5C,
        pressed: 0x4B566B,
        selection: 0x374A5E,
        accent: 0x88C0D0,
        accent_soft: 0x374A5B,
        button: 0x43688A,
        text: 0xECEFF4,
        muted: 0xB0BAC9,
        green: 0xA3BE8C,
        amber: 0xEBCB8B,
    },
    Theme {
        name: "Solar",
        ground: 0x120D0A,
        bar: 0x140F0C,
        window: 0x1D1713,
        sidebar: 0x18120E,
        card: 0x2A211B,
        raised: 0x332821,
        border: 0x47382D,
        line: 0x382D25,
        hover: 0x362B24,
        pressed: 0x43362D,
        selection: 0x463018,
        accent: 0xF59E0B,
        accent_soft: 0x422A10,
        button: 0xB45309,
        text: 0xFAF5F0,
        muted: 0xB4A79C,
        green: 0x4ADE80,
        amber: 0xFB923C,
    },
];

impl Theme {
    pub fn is_light(&self) -> bool {
        self.window >> 8 & 0xFF > 0x80
    }
}

pub fn theme(number: usize) -> &'static Theme {
    THEMES.get(number).unwrap_or(&THEMES[0])
}

#[cfg(test)]
mod tests {
    use super::THEMES;

    fn linear(channel: u32) -> f64 {
        let c = channel as f64 / 255.0;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    }

    fn luminance(color: u32) -> f64 {
        0.2126 * linear((color >> 16) & 0xFF)
            + 0.7152 * linear((color >> 8) & 0xFF)
            + 0.0722 * linear(color & 0xFF)
    }

    fn contrast(a: u32, b: u32) -> f64 {
        let (la, lb) = (luminance(a), luminance(b));
        let (hi, lo) = if la > lb { (la, lb) } else { (lb, la) };
        (hi + 0.05) / (lo + 0.05)
    }

    #[test]
    fn readable_contrasts() {
        for t in &THEMES {
            let grounds = [
                ("bar", t.bar),
                ("window", t.window),
                ("sidebar", t.sidebar),
                ("card", t.card),
                ("raised", t.raised),
                ("hover", t.hover),
                ("pressed", t.pressed),
                ("selection", t.selection),
                ("accent_soft", t.accent_soft),
            ];
            for (name, bg) in grounds {
                let text_cr = contrast(t.text, bg);
                assert!(text_cr >= 4.5, "{} text on {name}: {text_cr:.2}", t.name);
                let muted_cr = contrast(t.muted, bg);
                assert!(muted_cr >= 3.0, "{} muted on {name}: {muted_cr:.2}", t.name);
            }
            let button_cr = contrast(0xFFFFFF, t.button);
            assert!(button_cr >= 4.5, "{} white on button: {button_cr:.2}", t.name);
        }
    }
}
