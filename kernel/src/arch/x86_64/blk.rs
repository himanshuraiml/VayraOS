//! The disk for files on a PC: a part of a drive, or memory if there is no such part.

use alloc::vec;
use alloc::vec::Vec;

use new_os_abi::syscall::{DISK_BLOCK, MAX_DISK_RUN};
use new_os_hal::gpt::{self, Partition};

use super::ahci::{self, Port};
use crate::kalloc::FRAMES;

pub const SECTOR_SIZE: usize = 512;
pub const SECTORS_PER_BLOCK: u64 = (DISK_BLOCK / SECTOR_SIZE) as u64;

/// For `proc::wait_devices`; the first of the PCI devices.
pub const EVENT: u8 = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    Read,
    Write,
    Flush,
}

enum Place {
    Drive(Port),
    /// Address of each block; 0 if nothing was written there.
    Memory(Vec<usize>),
}

pub struct Disk {
    place: Place,
    /// Where it begins on the drive.
    first: u64,
    pub sectors: u64,
    /// The answer to the last request, for memory.
    done: Option<bool>,
    /// Data of the current request.
    pub buffer: Vec<u8>,
}

impl Disk {
    fn new(place: Place, first: u64, sectors: u64) -> Self {
        Self { place, first, sectors, done: None, buffer: vec![0; MAX_DISK_RUN * DISK_BLOCK] }
    }

    /// The whole drive.
    pub fn drive(port: Port) -> Self {
        let sectors = port.sectors;
        Self::new(Place::Drive(port), 0, sectors)
    }

    /// Its content is gone when the computer is turned off. Takes memory only for what is
    /// written.
    pub fn memory(bytes: usize) -> Self {
        let blocks = bytes / DISK_BLOCK;
        Self::new(Place::Memory(vec![0; blocks]), 0, blocks as u64 * SECTORS_PER_BLOCK)
    }

    pub fn partitions(&mut self) -> Option<Vec<Partition>> {
        gpt::read(self.sectors, |sector, out| {
            let ok = sector < self.sectors && self.run(Op::Read, sector, out.len());
            out.copy_from_slice(&self.buffer[..out.len()]);
            ok
        })
    }

    /// Only this part of the drive from now on: nothing else on it can be reached.
    pub fn limit(mut self, part: &Partition) -> Self {
        (self.first, self.sectors) = (part.first, part.last + 1 - part.first);
        self
    }

    /// Whether every request is done at once.
    pub fn is_memory(&self) -> bool {
        matches!(self.place, Place::Memory(_))
    }

    /// Hands over a request for `len` bytes of `buffer`. The previous request must have
    /// finished.
    pub fn start(&mut self, op: Op, sector: u64, len: usize) {
        assert!(len <= self.buffer.len());
        let inside = op == Op::Flush || sector + (len / SECTOR_SIZE) as u64 <= self.sectors;
        assert!(inside, "beyond the end of the disk");
        match &mut self.place {
            Place::Drive(port) => port.start(op, self.first + sector, self.buffer.as_ptr() as usize, len),
            Place::Memory(blocks) => {
                let first = (sector / SECTORS_PER_BLOCK) as usize;
                let mut parts = blocks[first..].iter_mut().zip(self.buffer[..len].chunks_mut(DISK_BLOCK));
                self.done = Some(op == Op::Flush || parts.all(|(block, data)| copy(block, data, op)));
            }
        }
    }

    /// `None` while the request is running, then once whether it succeeded.
    pub fn finished(&mut self) -> Option<bool> {
        match &mut self.place {
            Place::Drive(port) => port.finished(),
            Place::Memory(_) => self.done.take(),
        }
    }

    /// Runs one request and sleeps until it is done. Only for kernel tasks.
    fn run(&mut self, op: Op, sector: u64, len: usize) -> bool {
        self.start(op, sector, len);
        match &mut self.place {
            Place::Drive(port) => port.wait_until_done(),
            Place::Memory(_) => self.done.take() == Some(true),
        }
    }

    /// Lets a drive finish and stop its disks gently.
    pub fn prepare_power_off(&mut self) {
        if let Place::Drive(port) = &mut self.place {
            port.stand_still();
        }
    }

    pub fn read_sector(&mut self, sector: u64, out: &mut [u8; SECTOR_SIZE]) -> bool {
        let ok = self.run(Op::Read, sector, SECTOR_SIZE);
        out.copy_from_slice(&self.buffer[..SECTOR_SIZE]);
        ok
    }
}

fn copy(block: &mut usize, data: &mut [u8], op: Op) -> bool {
    if op == Op::Read {
        match *block {
            0 => data.fill(0),
            at => data.copy_from_slice(unsafe { core::slice::from_raw_parts(at as *const u8, data.len()) }),
        }
        return true;
    }
    if *block == 0 {
        let Some(new) = super::mmu::alloc_zeroed(&mut FRAMES.lock()) else { return false };
        *block = new;
    }
    unsafe { core::slice::from_raw_parts_mut(*block as *mut u8, data.len()) }.copy_from_slice(data);
    true
}

/// Interrupt handler.
pub fn acknowledge() {
    ahci::acknowledge();
}
