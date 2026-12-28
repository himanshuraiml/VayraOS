//! Finds the devices of a PC that are connected by PCI, and starts them.

use alloc::vec::Vec;

use super::cpu::{in32, out32};
use super::{apic, mmu};

const ADDRESS: u16 = 0xCF8;
const DATA: u16 = 0xCFC;

const COMMAND: u8 = 0x04;
const MEMORY: u32 = 1 << 1;
/// May read and write memory by itself.
const MASTER: u32 = 1 << 2;
const NO_OLD_INTERRUPT: u32 = 1 << 10;
const MESSAGES: u8 = 0x05;
const MANY_MESSAGES: u8 = 0x11;

#[derive(Debug, Clone, Copy)]
pub struct Device {
    /// Bus, device and function, as the hardware wants them.
    at: u32,
    pub vendor: u16,
    pub id: u16,
    /// Class, subclass and interface.
    pub class: u32,
}

impl Device {
    pub fn read(&self, register: u8) -> u32 {
        unsafe {
            out32(ADDRESS, 1 << 31 | self.at | register as u32 & 0xFC);
            in32(DATA)
        }
    }

    pub fn write(&self, register: u8, value: u32) {
        unsafe {
            out32(ADDRESS, 1 << 31 | self.at | register as u32 & 0xFC);
            out32(DATA, value);
        }
    }

    /// Makes the registers in area `n` reachable. Returns where they are.
    pub fn registers(&self, n: u8, len: usize) -> Option<usize> {
        self.registers_from(n, 0, len)
    }

    fn registers_from(&self, n: u8, from: usize, len: usize) -> Option<usize> {
        if n > 5 {
            return None;
        }
        let place = 0x10 + 4 * n;
        let low = self.read(place);
        if low & 1 != 0 {
            return None; // Ports instead of memory.
        }
        let high = if low & 0b110 == 0b100 { self.read(place + 4) as usize } else { 0 };
        let start = high << 32 | (low & !15) as usize;
        let at = start + from;
        (start != 0 && mmu::map_device(at, len)).then_some(at)
    }

    /// Turns the device on, so that it can use memory.
    pub fn enable(&self) {
        // The upper half has errors that are cleared by writing them.
        self.write(COMMAND, self.read(COMMAND) & 0xFFFF | MEMORY | MASTER | NO_OLD_INTERRUPT);
    }

    /// Lets it interrupt this CPU as event 16 + `n`. `false` if it cannot.
    pub fn enable_messages(&self, n: u8) -> bool {
        if self.read(COMMAND) & 1 << 20 == 0 {
            return false;
        }
        let mut at = self.read(0x34) as u8 & 0xFC;
        for _ in 0..48 {
            if at < 0x40 {
                break;
            }
            let head = self.read(at);
            if head as u8 == MESSAGES {
                let (address, data) = apic::message(n);
                self.write(at + 4, address);
                let wide = head & 1 << 23 != 0;
                if wide {
                    self.write(at + 8, 0);
                }
                let data_at = at + if wide { 12 } else { 8 };
                self.write(data_at, self.read(data_at) & 0xFFFF_0000 | data);
                // On, with a single message.
                self.write(at, head & !(0b111 << 20) | 1 << 16);
                return true;
            }
            if head as u8 == MANY_MESSAGES {
                // A table in the memory of the device, of which the first line is enough.
                const HIDDEN: u32 = 1 << 30;
                let place = self.read(at + 4);
                let count = (head >> 16 & 0x7FF) as usize + 1;
                let Some(table) = self.registers_from(place as u8 & 7, (place & !7) as usize, count * 16) else {
                    return false;
                };
                let (address, data) = apic::message(n);
                self.write(at, head | 1 << 31 | HIDDEN);
                for (i, value) in [address, 0, data, 0].into_iter().enumerate() {
                    unsafe { ((table + 4 * i) as *mut u32).write_volatile(value) };
                }
                self.write(at, head & !HIDDEN | 1 << 31);
                return true;
            }
            at = (head >> 8) as u8 & 0xFC;
        }
        false
    }
}

fn device(bus: u32, slot: u32, function: u32) -> Option<Device> {
    let mut d = Device { at: bus << 16 | slot << 11 | function << 8, vendor: 0, id: 0, class: 0 };
    let name = d.read(0);
    if name as u16 == 0xFFFF {
        return None;
    }
    (d.vendor, d.id, d.class) = (name as u16, (name >> 16) as u16, d.read(8) >> 8);
    Some(d)
}

pub fn scan() -> Vec<Device> {
    let mut all = Vec::new();
    for bus in 0..256 {
        for slot in 0..32 {
            let Some(first) = device(bus, slot, 0) else { continue };
            all.push(first);
            let several = first.read(0x0C) & 1 << 23 != 0;
            all.extend((1..8).filter(|_| several).filter_map(|f| device(bus, slot, f)));
        }
    }
    all
}
