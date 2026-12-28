//! Colors. The number of a theme is its position in [`THEMES`].

pub struct Theme {
    pub name: &'static str,
    /// Behind the windows if there is no memory for a wallpaper.
    pub ground: u32,
    pub bar: u32,
    pub window: u32,
    pub sidebar: u32,
    pub card: u32,
    pub border: u32,
    pub accent: u32,
    pub accent_soft: u32,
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
        sidebar: 0x0C101C,
        card: 0x1C2438,
        border: 0x334155,
        accent: 0x38BDF8,
        accent_soft: 0x16354E,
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
        sidebar: 0xF3F6FA,
        card: 0xF1F5F9,
        border: 0xCBD5E1,
        accent: 0x2563EB,
        accent_soft: 0xDBEAFE,
        text: 0x0F172A,
        muted: 0x64748B,
        green: 0x059669,
        amber: 0xD97706,
    },
    Theme {
        name: "Nord",
        ground: 0x1D2129,
        bar: 0x20252E,
        window: 0x2E3440,
        sidebar: 0x242933,
        card: 0x3B4252,
        border: 0x4C566A,
        accent: 0x88C0D0,
        accent_soft: 0x374A5B,
        text: 0xECEFF4,
        muted: 0xAEB8C8,
        green: 0xA3BE8C,
        amber: 0xEBCB8B,
    },
    Theme {
        name: "Solar",
        ground: 0x120D0A,
        bar: 0x140F0C,
        window: 0x1D1713,
        sidebar: 0x16110E,
        card: 0x2C231D,
        border: 0x4B3A2E,
        accent: 0xF59E0B,
        accent_soft: 0x422A10,
        text: 0xFAF5F0,
        muted: 0xB0A399,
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
