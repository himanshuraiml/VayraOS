//! The tables in which the firmware of a PC describes it (ACPI): processors, interrupt
//! controllers and the clock. All of it is checked, for firmware has mistakes too.

pub const MAX_CPUS: usize = 64;
const MAX_CONTROLLERS: usize = 8;
const MAX_OVERRIDES: usize = 24;

/// Where one group of interrupts arrives (an "I/O APIC").
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Controller {
    pub address: u32,
    /// Number of its first interrupt.
    pub first: u32,
}

/// An old interrupt number that arrives elsewhere, or in another way.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Override {
    pub irq: u8,
    pub to: u32,
    pub active_low: bool,
    pub level: bool,
}

#[derive(Debug, Default)]
pub struct Machine {
    pub cpus: List<u32, MAX_CPUS>,
    pub controllers: List<Controller, MAX_CONTROLLERS>,
    pub overrides: List<Override, MAX_OVERRIDES>,
    /// Port of a counter that runs at [`TIMER_HZ`], and whether it has 32 instead of 24 bits.
    pub timer: Option<(u16, bool)>,
    pub power: Option<Power>,
    pub reset: Option<Reset>,
}

/// How to turn the computer off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Power {
    /// What to write where, so that the firmware lets go of the ports below.
    pub enable: Option<(u16, u8)>,
    /// Ports, and the number for "off" in each.
    pub control: [Option<(u16, u8)>; 2],
}

/// Where to write what to start the computer anew.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reset {
    Port(u16, u8),
    Memory(u64, u8),
}

pub const TIMER_HZ: u64 = 3_579_545;

#[derive(Debug, Clone, Copy)]
pub struct List<T, const N: usize> {
    items: [T; N],
    len: usize,
}

impl<T: Copy + Default, const N: usize> Default for List<T, N> {
    fn default() -> Self {
        Self { items: [T::default(); N], len: 0 }
    }
}

impl<T, const N: usize> List<T, N> {
    fn push(&mut self, item: T) {
        if self.len < N {
            self.items[self.len] = item;
            self.len += 1;
        }
    }
}

impl<T, const N: usize> core::ops::Deref for List<T, N> {
    type Target = [T];
    fn deref(&self) -> &[T] {
        &self.items[..self.len]
    }
}

fn number(data: &[u8], at: usize, len: usize) -> Option<u64> {
    Some(data.get(at..at + len)?.iter().rev().fold(0, |n, b| n << 8 | *b as u64))
}

fn is_whole(data: &[u8]) -> bool {
    data.iter().fold(0u8, |sum, b| sum.wrapping_add(*b)) == 0
}

/// `read(address, length)` gives memory of the firmware, if it may be read. `root`: where
/// the tables begin.
pub fn parse<'a>(root: u64, read: impl Fn(u64, usize) -> Option<&'a [u8]>) -> Option<Machine> {
    let head = read(root, 20)?;
    if head[..8] != *b"RSD PTR " || !is_whole(head) {
        return None;
    }
    // Version 2 has a list with wider addresses.
    let wide = if head[15] >= 2 { number(read(root, 36)?, 24, 8).filter(|a| *a != 0) } else { None };
    let (list_at, width) = wide.map_or((number(head, 16, 4)?, 4), |a| (a, 8));
    let table = |at: u64| {
        let len = number(read(at, 36)?, 4, 4)? as usize;
        let data = read(at, len).filter(|d| (36..1 << 20).contains(&d.len()))?;
        is_whole(data).then_some(data)
    };
    let list = table(list_at)?;
    let mut machine = Machine::default();
    for entry in list[36..].chunks_exact(width) {
        let Some(t) = number(entry, 0, width).and_then(table) else { continue };
        match &t[..4] {
            b"APIC" => processors(t, &mut machine),
            b"FACP" => {
                machine.timer = timer(t);
                machine.reset = reset(t);
                let program = [number(t, 140, 8), number(t, 40, 4)].into_iter().flatten().find(|a| *a != 0);
                // Some have a wrong sum here, which does no harm: only one line is looked for.
                machine.power = program.and_then(|at| {
                    let len = number(read(at, 36)?, 4, 4)? as usize;
                    power(t, read(at, len).filter(|_| len < 4 << 20)?)
                });
            }
            _ => {}
        }
    }
    Some(machine)
}

fn processors(t: &[u8], machine: &mut Machine) {
    let mut at = 44;
    while let Some([kind, len]) = t.get(at..at + 2) {
        let Some(e) = t.get(at..at + *len as usize).filter(|e| e.len() >= 2) else { return };
        at += e.len();
        let n = |at, len| number(e, at, len).unwrap_or(0) as u32;
        // Bit 0: it can be used now.
        match (kind, e.len()) {
            (0, 8..) if n(4, 4) & 1 != 0 => machine.cpus.push(n(3, 1)),
            (9, 16..) if n(8, 4) & 1 != 0 => machine.cpus.push(n(4, 4)),
            (1, 12..) => machine.controllers.push(Controller { address: n(4, 4), first: n(8, 4) }),
            (2, 10..) => machine.overrides.push(Override {
                irq: e[3],
                to: n(4, 4),
                active_low: n(8, 2) & 3 == 3,
                level: n(8, 2) >> 2 & 3 == 3,
            }),
            _ => {}
        }
    }
}

fn timer(t: &[u8]) -> Option<(u16, bool)> {
    let port = number(t, 76, 4).filter(|p| (1..0x1_0000).contains(p))?;
    Some((port as u16, number(t, 112, 4)? & 1 << 8 != 0))
}

fn reset(t: &[u8]) -> Option<Reset> {
    if number(t, 112, 4)? & 1 << 10 == 0 {
        return None;
    }
    let (address, value) = (number(t, 120, 8)?, *t.get(128)?);
    match t[116] {
        0 if address != 0 => Some(Reset::Memory(address, value)),
        1 => Some(Reset::Port(u16::try_from(address).ok().filter(|p| *p != 0)?, value)),
        _ => None,
    }
}

/// `program`: code for the firmware's own machine. Of it only the line is needed that says
/// which numbers mean "off": the name `_S5_` and a list of numbers.
fn power(t: &[u8], program: &[u8]) -> Option<Power> {
    const NAME: u8 = 0x08;
    const LIST: u8 = 0x12;
    let is_name = |at: usize| program[at - 1] == NAME || at > 1 && program[at - 2..at] == [NAME, b'\\'];
    let at = (1..program.len()).find(|at| program[*at..].starts_with(b"_S5_") && is_name(*at))?;
    let (kind, rest) = program[at + 4..].split_first()?;
    if *kind != LIST {
        return None;
    }
    // The length takes one byte, and up to three more; then follows the count.
    let mut rest = rest.get(2 + (rest.first()? >> 6) as usize..)?;
    let mut next = || {
        let (value, used) = match rest {
            [0x0A, v, ..] => (*v, 2),
            [v @ (0 | 1), ..] => (*v, 1),
            _ => return None,
        };
        rest = &rest[used..];
        Some(value & 7)
    };
    let kinds = [next()?, next().unwrap_or(0)];
    let port = |at| number(t, at, 4).filter(|p| (1..0x1_0000).contains(p)).map(|p| p as u16);
    let control = [port(64)?, port(68).unwrap_or(0)];
    Some(Power {
        enable: port(48).zip(t.get(52).copied()).filter(|e| e.1 != 0),
        control: [0, 1].map(|i| (control[i] != 0).then_some((control[i], kinds[i]))),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sealed(mut t: Vec<u8>) -> Vec<u8> {
        let len = t.len() as u32;
        t[4..8].copy_from_slice(&len.to_le_bytes());
        seal(&mut t, 9);
        t
    }

    fn seal(t: &mut [u8], at: usize) {
        t[at] = 0;
        t[at] = t.iter().fold(0u8, |s, b| s.wrapping_sub(*b));
    }

    fn named(name: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut t = vec![0u8; 36];
        t[..4].copy_from_slice(name);
        t.extend(body);
        sealed(t)
    }

    /// A PC with two processors that can be used and one that cannot.
    fn memory() -> Vec<u8> {
        let mut madt = vec![0u8; 8];
        madt.extend([0, 8, 0, 0, 1, 0, 0, 0]);
        madt.extend([0, 8, 1, 2, 1, 0, 0, 0]);
        madt.extend([0, 8, 2, 4, 0, 0, 0, 0]);
        madt.extend([1, 12, 0, 0, 0, 0, 0xC0, 0xFE, 0, 0, 0, 0]);
        madt.extend([2, 10, 0, 9, 20, 0, 0, 0, 0x0F, 0]);
        let mut fadt = vec![0u8; 112];
        fadt[4..8].copy_from_slice(&0x600u32.to_le_bytes());
        fadt[12..14].copy_from_slice(&0xB2u16.to_le_bytes());
        fadt[16] = 0xA1;
        fadt[28..30].copy_from_slice(&0x604u16.to_le_bytes());
        fadt[80] = 1;
        fadt[84..86].copy_from_slice(&0xCF9u16.to_le_bytes());
        fadt[92] = 6;
        fadt[40..42].copy_from_slice(&0x608u16.to_le_bytes());
        fadt[77] = 1 | 1 << 2;
        let mut m = vec![0u8; 0x1000];
        let program = b"\x10\x20_S5_ is only text\x08_S5_\x12\x06\x04\x0A\x05\x01\0\0";
        for (at, t) in [(0x600, named(b"DSDT", program)), (0x200, named(b"APIC", &madt)), (0x400, named(b"FACP", &fadt)),
            (0x100, named(b"XSDT", &[0x200u64, 0x400, 0xFFFF_0000].map(u64::to_le_bytes).concat()))] {
            m[at..at + t.len()].copy_from_slice(&t);
        }
        m[..8].copy_from_slice(b"RSD PTR ");
        m[15] = 2;
        m[24..28].copy_from_slice(&0x100u32.to_le_bytes());
        seal(&mut m[..20], 8);
        m
    }

    fn read(m: &[u8]) -> Option<Machine> {
        parse(0, |at, len| m.get(at as usize..(at as usize).checked_add(len)?))
    }

    #[test]
    fn reads_the_tables() {
        let m = read(&memory()).unwrap();
        assert_eq!(*m.cpus, [0, 2]);
        assert_eq!(*m.controllers, [Controller { address: 0xFEC0_0000, first: 0 }]);
        assert_eq!(*m.overrides, [Override { irq: 9, to: 20, active_low: true, level: true }]);
        assert_eq!(m.timer, Some((0x608, true)));
        assert_eq!(m.power, Some(Power { enable: Some((0xB2, 0xA1)), control: [Some((0x604, 5)), None] }));
        assert_eq!(m.reset, Some(Reset::Port(0xCF9, 6)));
    }

    #[test]
    fn mistakes_do_no_harm() {
        let good = memory();
        for i in 0..0x640 {
            for v in [0, 1, 0x7F, 0xFF] {
                let mut bad = good.clone();
                bad[i] = v;
                let _ = read(&bad);
                // With a right sum, everything behind it is looked at.
                for at in [0x100, 0x200, 0x400] {
                    let len = u32::from_le_bytes(bad[at + 4..at + 8].try_into().unwrap()) as usize;
                    if let Some(t) = bad.get_mut(at..at + len.min(0x2000)).filter(|t| t.len() > 9) {
                        seal(t, 9);
                    }
                }
                let _ = read(&bad);
            }
        }
    }
}
