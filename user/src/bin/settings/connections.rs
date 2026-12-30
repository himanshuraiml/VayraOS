//! Connection pages: Sutra Link, Network (Ethernet), Wi-Fi and Bluetooth.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use vayra_user::form::{self, Page};
use vayra_user::gfx::{Font, Rect};
use vayra_user::ui::{key, Event, Ui};
use vayra_user::*;

use crate::{NetInfo, Place, Settings, LOOK_MS, NET_TIMEOUT_MS};

const CODE_DIGITS: usize = 6;
const MAX_NET_ITEMS: usize = 8;
const MAX_NET_LEN: usize = 64;

fn clean_value(raw: &str) -> String {
    raw.trim().chars().filter(|c| !c.is_control()).take(MAX_NET_LEN).collect()
}

/// Parses the plain text answer from `netd` (`request::STATUS`).
pub(crate) fn parse_net_status(bytes: &[u8]) -> NetInfo {
    let text = String::from_utf8_lossy(bytes);
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return NetInfo::NoReply;
    }
    if trimmed.eq_ignore_ascii_case("unavailable") {
        return NetInfo::Unavailable;
    }
    let mut addresses = Vec::new();
    let mut routers = Vec::new();
    let mut dns = Vec::new();
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("Address") {
            let v = clean_value(rest);
            if !v.is_empty() && addresses.len() < MAX_NET_ITEMS {
                addresses.push(v);
            }
        } else if let Some(rest) = line.strip_prefix("Router") {
            let v = clean_value(rest);
            if !v.is_empty() && routers.len() < MAX_NET_ITEMS {
                routers.push(v);
            }
        } else if let Some(rest) = line.strip_prefix("Names") {
            let v = clean_value(rest);
            if !v.is_empty() && dns.len() < MAX_NET_ITEMS {
                dns.push(v);
            }
        }
    }
    if addresses.is_empty() && routers.is_empty() && dns.is_empty() {
        NetInfo::Disconnected
    } else {
        NetInfo::Connected { addresses, routers, dns }
    }
}

impl Settings {
    pub(crate) fn network(&mut self, p: &mut Page) {
        if self.net == NetInfo::Checking {
            if let Some(at) = self.net_asked_at {
                let left = NET_TIMEOUT_MS.saturating_sub(time_ms().saturating_sub(at));
                if left == 0 {
                    self.net = NetInfo::NoReply;
                    self.net_asked_at = None;
                } else if p.ui.event == Event::None {
                    p.ui.wake_in(left.max(50));
                }
            }
        }
        let t = p.theme();
        let (dot, state_text, tile_colors) = match &self.net {
            NetInfo::Connected { .. } => (t.green, "Connected", (0x60_A5FA, 0x25_63EB)),
            NetInfo::Disconnected => (t.muted, "Not connected", (0x94_A3B8, 0x47_5569)),
            NetInfo::Unavailable => (t.muted, "Not available", (0x94_A3B8, 0x47_5569)),
            NetInfo::NoReply => (t.muted, "No reply from network service", (0x94_A3B8, 0x47_5569)),
            NetInfo::Checking => (t.muted, "Checking ...", (0x94_A3B8, 0x47_5569)),
        };
        let r = p.card(68);
        p.ui.canvas.tile(Rect::new(r.x, r.y, 40, 40), "ethernet", tile_colors);
        p.ui.canvas.label(Rect::new(r.x + 54, r.y, (r.w - 54).max(0), 20), "Ethernet", Font::Strong, t.text);
        p.ui.canvas.circle(r.x + 59, r.y + 30, 4, dot);
        p.ui.canvas.label(Rect::new(r.x + 69, r.y + 20, (r.w - 69).max(0), 20), state_text, Font::Small, t.muted);

        match self.net.clone() {
            NetInfo::Connected { addresses, routers, dns } => {
                let rows = addresses.len() + routers.len() + dns.len();
                if rows > 0 {
                    p.caption("Details");
                    p.group(rows);
                    for addr in &addresses {
                        let label = if addr.contains(':') { "IPv6 address" } else { "IP address" };
                        p.value(label, addr);
                    }
                    for router in &routers {
                        p.value("Router", router);
                    }
                    for server in &dns {
                        p.value("DNS server", server);
                    }
                }
            }
            NetInfo::Disconnected => {
                p.note("Connect an Ethernet cable to use the network.");
            }
            NetInfo::Unavailable => {
                p.note("No supported Ethernet card is available on this computer.");
            }
            NetInfo::NoReply => {
                p.note("Could not read Ethernet details right now. Choose Refresh to try again.");
            }
            NetInfo::Checking => {
                p.note("Asking the network service for the current address.");
            }
        }

        let row = p.button_row();
        let w = (Font::Ui.width("Refresh") + 32).min(row.w);
        if p.ui.button(Rect::new(row.x, row.y, w, 32), "Refresh", true) {
            self.net = NetInfo::Checking;
            self.ask_net_status();
        }
    }

    pub(crate) fn wifi(&mut self, p: &mut Page) {
        let r = p.card(260);
        if p.ui.empty(
            r,
            "wifi-off",
            "Wi-Fi is not available",
            "VayraOS has no driver for wireless hardware yet. Use an Ethernet cable.",
            Some("Open Network"),
        ) {
            self.go(Place::Network);
        }
    }

    pub(crate) fn bluetooth(&mut self, p: &mut Page) {
        let r = p.card(260);
        p.ui.empty(
            r,
            "bluetooth",
            "Bluetooth is not available",
            "VayraOS has no driver for wireless hardware yet. Bluetooth devices cannot connect yet.",
            None,
        );
    }

    // --- Sutra Link ---

    pub(crate) fn look_at_link(&mut self) {
        match link::state() {
            Ok(state) => self.link = state,
            Err(e) => self.link.trouble = e,
        }
    }

    pub(crate) fn tell_link(&mut self, op: u8, data: &[u8]) {
        self.message = link::tell(op, data).err().unwrap_or_default();
        self.look_at_link();
    }

    pub(crate) fn devices(&mut self, p: &mut Page) {
        match p.ui.event {
            Event::Tick => self.look_at_link(),
            Event::None => p.ui.wake_in(LOOK_MS),
            _ => {}
        }
        if !self.link.partner.is_empty() || !self.link.code.is_empty() {
            self.entering = None;
        }
        if !self.link.trouble.is_empty() {
            let r = p.card(240);
            p.ui.empty(r, "phone-link", "Not available", &self.link.trouble, None);
        } else if !self.link.partner.is_empty() {
            self.partner(p);
        } else if !self.link.code.is_empty() {
            self.show_code(p);
        } else if self.entering.is_some() {
            self.enter_code(p);
        } else {
            self.find_device(p);
        }
        let known = format!("Paired with {}", self.link.partner);
        if !self.link.message.is_empty() && self.link.message != known {
            let (t, r) = (p.theme(), p.button_row());
            p.ui.canvas.label(r, &self.link.message, Font::Ui, t.amber);
        }
    }

    fn partner(&mut self, p: &mut Page) {
        let t = p.theme();
        let state = if self.link.connected { "Connected" } else { "Looking for it ..." };
        let r = p.card(68);
        p.ui.canvas.tile(Rect::new(r.x, r.y, 40, 40), "phone-link", Place::Link.info().2);
        p.ui.canvas.label(Rect::new(r.x + 54, r.y, (r.w - 54).max(0), 20), &self.link.partner, Font::Strong, t.text);
        let dot = if self.link.connected { t.green } else { t.muted };
        p.ui.canvas.circle(r.x + 59, r.y + 30, 4, dot);
        p.ui.canvas.label(Rect::new(r.x + 69, r.y + 20, (r.w - 69).max(0), 20), state, Font::Small, t.muted);

        p.group(1);
        let on = self.link.clipboard;
        if p.toggle("Shared clipboard", on) {
            self.tell_link(link::request::SHARE_CLIPBOARD, &[!on as u8]);
        }
        p.note("What you copy on one device can be pasted on the other.");
        p.group(1);
        if p.action("Forget this device", true) {
            self.forgetting = true;
        }
        p.note("Files: \"Send\" copies a file to the other device, into Documents/Received.");
        p.note("Editor, Calculator: \"Continue\" at the top goes on there with what is open here.");
    }

    fn show_code(&mut self, p: &mut Page) {
        let t = p.theme();
        let inside = p.card(156);
        p.ui.canvas.centered(Rect { h: 24, ..inside }, "Enter this code on the other device", Font::Strong, t.text);
        draw_code(p.ui, Rect::new(inside.x, inside.y + 30, inside.w, 56), &self.link.code);
        let button = Rect::new(inside.x + inside.w / 2 - 52, inside.bottom() - 32, 104, 32);
        if p.ui.button(button, "Cancel", true) {
            self.tell_link(link::request::STOP, &[]);
        }
        p.note("There: Settings, Sutra Link. Both must be in the same network.");
    }

    fn find_device(&mut self, p: &mut Page) {
        let t = p.theme();
        let r = p.card(68);
        p.ui.canvas.tile(Rect::new(r.x, r.y, 40, 40), "phone-link", Place::Link.info().2);
        p.ui.canvas.label(Rect::new(r.x + 54, r.y, (r.w - 54).max(0), 20), "Connect your devices", Font::Strong, t.text);
        p.ui.canvas.label(
            Rect::new(r.x + 54, r.y + 20, (r.w - 54).max(0), 20),
            "One shows a code, the other enters it.",
            Font::Small,
            t.muted,
        );
        p.group(1);
        if p.action("Show a code", false) {
            self.tell_link(link::request::SHOW, &[]);
        }
        p.caption("Nearby");
        if self.link.found.is_empty() {
            p.group(1);
            let (r, _) = p.row();
            let color = p.theme().muted;
            return p.ui.canvas.label(r, "Devices that show a code appear here", Font::Ui, color);
        }
        let found = self.link.found.iter().take(4);
        p.group(found.len());
        for (address, name) in found {
            let [.., last] = address;
            let is_same = self.link.found.iter().filter(|f| f.1 == *name).count() > 1;
            let label = if is_same { format!("{name}  ({last})") } else { name.clone() };
            let colors = Place::Link.info().2;
            if p.link(|ui, r| ui.canvas.tile(r, "laptop", colors), &label, "Enter its code") {
                self.entering = Some((*address, name.clone(), String::new()));
            }
        }
    }

    fn enter_code(&mut self, p: &mut Page) {
        let Some((address, name, digits)) = &mut self.entering else { return };
        let t = p.theme();
        let inside = p.card(280);
        p.ui.canvas.centered(Rect { h: 24, ..inside }, &format!("The code that {name} shows"), Font::Strong, t.text);
        draw_code(p.ui, Rect::new(inside.x, inside.y + 28, inside.w, 56), digits);
        let mut typed = p.ui.key().filter(|_| !self.search_focused).and_then(|k| match k.code {
            key::BACKSPACE => Some('<'),
            key::ESC => Some('x'),
            _ => k.typed().filter(char::is_ascii_digit),
        });
        // For devices without a keyboard.
        let left = inside.x + (inside.w - 246) / 2;
        for (line, row) in ["123", "456", "789", "x0<"].iter().enumerate() {
            for (i, k) in row.chars().enumerate() {
                let label = match k {
                    'x' => "Cancel".into(),
                    '<' => "Delete".into(),
                    k => String::from(k),
                };
                let r = Rect::new(left + i as i32 * 84, inside.y + 90 + line as i32 * 42, 78, 36);
                if p.ui.button(r, &label, true) {
                    typed = Some(k);
                }
            }
        }
        match typed {
            Some('x') => self.entering = None,
            Some('<') => drop(digits.pop()),
            Some(digit) if digits.len() < CODE_DIGITS => {
                digits.push(digit);
                if digits.len() == CODE_DIGITS {
                    let data = [&address[..], digits.as_bytes()].concat();
                    self.entering = None;
                    self.tell_link(link::request::ENTER, &data);
                }
            }
            _ => {}
        }
    }
}

/// Six rounded digit boxes, centered in `area`.
fn draw_code(ui: &mut Ui, area: Rect, code: &str) {
    let t = ui.theme;
    let mut digits = code.chars();
    let left = area.x + (area.w - 282) / 2;
    for i in 0..CODE_DIGITS as i32 {
        let r = Rect::new(left + i * 46 + i / 3 * 12, area.y + 4, 40, 48);
        ui.canvas.round(r, 8, form::grounds(t).0);
        ui.canvas.outline(r, 8, t.border);
        if let Some(d) = digits.next() {
            ui.canvas.centered(r, d.encode_utf8(&mut [0; 4]), Font::Title, t.text);
        }
    }
}
