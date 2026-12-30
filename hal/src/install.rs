//! Puts VayraOS on a drive, a little at a time, so that a program can show how far it is.
//! The list of partitions comes last: until then the drive starts nothing, and an
//! installation that was interrupted is simply done again.

use alloc::string::String;
use alloc::vec;

use crate::fat::{self, File};
use crate::gpt::{self, Id, Partition, SECTOR};
use crate::system::{self, Copy, HEAD, MIB};

pub const BLOCK: usize = 4096;
const PER_BLOCK: u64 = (BLOCK / SECTOR) as u64;
/// Blocks at a time.
const RUN: usize = 16;
/// Bytes of the system in one step.
const PART: usize = 1 << 20;

/// A whole drive in blocks of [`BLOCK`] bytes. The last one may be shorter: then only that
/// much of the data counts. Each says whether it worked.
pub trait Drive {
    fn read(&mut self, block: u64, out: &mut [u8]) -> bool;
    fn write(&mut self, block: u64, data: &[u8]) -> bool;
    fn flush(&mut self) -> bool;
}

/// Why it could not be done.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Problem {
    Read,
    Write,
    /// It does not give back what was written.
    Different,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    Clear,
    Start,
    /// Copy A or B of the system, and how much of it is there.
    Copy(usize, usize),
    Heads,
    CheckStart,
    Check(usize, usize),
    List,
    Done,
}

pub struct Install<'a, D> {
    pub drive: D,
    sectors: u64,
    parts: [Partition; 4],
    id: Id,
    loader: &'a [u8],
    system: &'a [u8],
    /// Of the system, for the page about each copy.
    number: u64,
    options: String,
    stage: Stage,
}

impl<'a, D: Drive> Install<'a, D> {
    /// `None` if the drive is too small, or the system too large. `random`: different for
    /// every installation.
    pub fn new(drive: D, sectors: u64, mut random: [Id; 4], loader: &'a [u8], system: &'a [u8], number: u64) -> Option<Self> {
        for id in &mut random {
            // What marks a random number of this kind.
            id[7] = id[7] & 0x0F | 0x40;
            id[8] = id[8] & 0x3F | 0x80;
        }
        // The files have the number of the drive, so that the system finds its own.
        let id = random[3];
        let parts = system::divide(sectors, random)?;
        let room = (parts[1].last + 1 - parts[1].first) as usize * SECTOR;
        let options = alloc::format!("drive={} setup", system::drive_option(&id));
        (HEAD + system.len() <= room).then_some(Self { drive, sectors, parts, id, loader, system, number, options, stage: Stage::Clear })
    }

    pub fn stage(&self) -> Stage {
        self.stage
    }

    /// How much is done, in percent.
    pub fn percent(&self) -> i32 {
        let all = self.system.len().max(1) * 4;
        let done = match self.stage {
            Stage::Clear | Stage::Start => 0,
            Stage::Copy(n, at) => n * self.system.len() + at,
            Stage::Heads | Stage::CheckStart => all / 2,
            Stage::Check(n, at) => all / 2 + n * self.system.len() + at,
            Stage::List => all,
            Stage::Done => return 100,
        };
        1 + (done as u64 * 98 / all as u64) as i32
    }

    /// Does the next part. Not to be called again after a problem.
    pub fn step(&mut self) -> Result<Stage, Problem> {
        self.stage = match self.stage {
            Stage::Clear => {
                let none = vec![0; MIB as usize * SECTOR];
                self.put(0, &none)?;
                let end = (self.sectors - MIB) / PER_BLOCK * PER_BLOCK;
                self.put(end, &none[..(self.sectors - end).min(MIB) as usize * SECTOR])?;
                for i in 1..4 {
                    // The head of a copy, or where the files begin.
                    self.put(self.parts[i].first, if i == 3 { &none } else { &none[..HEAD] })?;
                }
                self.flush()?;
                Stage::Start
            }
            Stage::Start => {
                self.start(false)?;
                Stage::Copy(0, 0)
            }
            Stage::Copy(n, at) => {
                let part = &self.system[at..self.system.len().min(at + PART)];
                self.put(self.place(n, at), part)?;
                self.after(n, at + part.len(), Stage::Copy, Stage::Heads)
            }
            Stage::Heads => {
                // It works: this is the system that is running now.
                let head = Copy { works: true, ..Copy::new(self.id, self.number, self.system) }.encode();
                self.flush()?;
                for i in 1..3 {
                    self.put(self.parts[i].first, &head)?;
                }
                self.flush()?;
                Stage::CheckStart
            }
            Stage::CheckStart => {
                self.start(true)?;
                Stage::Check(0, 0)
            }
            Stage::Check(n, at) => {
                let part = &self.system[at..self.system.len().min(at + PART)];
                self.compare(self.place(n, at), part)?;
                self.after(n, at + part.len(), Stage::Check, Stage::List)
            }
            Stage::List => {
                let (start, end_at, end) = gpt::write(self.sectors, self.id, &self.parts);
                self.put(end_at, &end)?;
                self.flush()?;
                self.put(0, &start)?;
                self.flush()?;
                self.compare(0, &start)?;
                Stage::Done
            }
            Stage::Done => Stage::Done,
        };
        Ok(self.stage)
    }

    fn after(&self, n: usize, at: usize, same: fn(usize, usize) -> Stage, next: Stage) -> Stage {
        match (at < self.system.len(), n) {
            (true, _) => same(n, at),
            (_, 0) => same(1, 0),
            _ => next,
        }
    }

    /// Where a part of a copy is.
    fn place(&self, copy: usize, at: usize) -> u64 {
        self.parts[1 + copy].first + ((HEAD + at) / SECTOR) as u64
    }

    /// Makes the partition that the firmware starts from, or looks whether it is right.
    fn start(&mut self, check: bool) -> Result<(), Problem> {
        let options = core::mem::take(&mut self.options);
        let files = [
            File { path: "EFI/BOOT/BOOTX64.EFI", data: self.loader },
            File { path: "VayraOS/options", data: options.as_bytes() },
        ];
        let part = self.parts[0].clone();
        let serial = u32::from_le_bytes([self.id[0], self.id[1], self.id[2], self.id[3]]);
        let mut problem = None;
        let made = fat::format(part.last + 1 - part.first, part.first, serial, &files, |at, data| {
            let at = part.first + at;
            let result = if check { self.compare(at, data) } else { self.put(at, data) };
            problem = result.err();
            problem.is_none()
        });
        self.options = options;
        made.map_err(|_| problem.unwrap_or(Problem::Write))
    }

    fn flush(&mut self) -> Result<(), Problem> {
        if self.drive.flush() { Ok(()) } else { Err(Problem::Write) }
    }

    /// Writes from any sector on. What is around it in the same block stays.
    fn put(&mut self, sector: u64, data: &[u8]) -> Result<(), Problem> {
        self.runs(sector, data, |drive, block, buffer, inside, data| {
            let is_whole = inside.start == 0 && inside.end == buffer.len();
            if !is_whole && !drive.read(block, buffer) {
                return Err(Problem::Read);
            }
            let (from, len) = (inside.start, data.len());
            // A last sector that is not full ends with zeros.
            buffer[inside].fill(0);
            buffer[from..from + len].copy_from_slice(data);
            if drive.write(block, buffer) { Ok(()) } else { Err(Problem::Write) }
        })
    }

    fn compare(&mut self, sector: u64, data: &[u8]) -> Result<(), Problem> {
        self.runs(sector, data, |drive, block, buffer, inside, data| {
            if !drive.read(block, buffer) {
                return Err(Problem::Read);
            }
            if buffer[inside.start..].starts_with(data) { Ok(()) } else { Err(Problem::Different) }
        })
    }

    /// Calls `act` with a block, a buffer from there on, the place of whole sectors in it,
    /// and the data for that place.
    fn runs(
        &mut self,
        sector: u64,
        data: &[u8],
        mut act: impl FnMut(&mut D, u64, &mut [u8], core::ops::Range<usize>, &[u8]) -> Result<(), Problem>,
    ) -> Result<(), Problem> {
        let mut buffer = vec![0; RUN * BLOCK];
        let (mut block, mut from) = (sector / PER_BLOCK, (sector % PER_BLOCK) as usize * SECTOR);
        let mut rest = data;
        while !rest.is_empty() {
            let (part, after) = rest.split_at(rest.len().min(buffer.len() - from));
            let end = from + part.len().next_multiple_of(SECTOR);
            let len = end.next_multiple_of(BLOCK);
            act(&mut self.drive, block, &mut buffer[..len], from..end, part)?;
            block += (len / BLOCK) as u64;
            (rest, from) = (after, 0);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::collections::BTreeMap;
    use alloc::vec::Vec;

    /// Keeps what was written. Everything else reads as old data.
    struct Memory {
        sectors: u64,
        blocks: BTreeMap<u64, Vec<u8>>,
        /// Writes until it fails.
        left: usize,
        /// This block forgets what it gets.
        bad: Option<u64>,
    }

    impl Memory {
        fn new(sectors: u64) -> Self {
            Self { sectors, blocks: BTreeMap::new(), left: usize::MAX, bad: None }
        }

        fn fits(&self, block: u64, len: usize) -> bool {
            assert!(len % BLOCK == 0 && len <= RUN * BLOCK && len > 0);
            block + (len / BLOCK) as u64 <= self.sectors.div_ceil(PER_BLOCK)
        }

        fn sector(&mut self, at: u64, out: &mut [u8]) -> bool {
            let mut all = vec![0; (at % PER_BLOCK) as usize * SECTOR + out.len()];
            all.resize(all.len().next_multiple_of(BLOCK), 0);
            for (i, b) in all.chunks_mut(BLOCK).enumerate() {
                assert!(self.read(at / PER_BLOCK + i as u64, b));
            }
            out.copy_from_slice(&all[(at % PER_BLOCK) as usize * SECTOR..][..out.len()]);
            true
        }

        fn list(&mut self) -> Option<Vec<Partition>> {
            gpt::read(self.sectors, |at, out| self.sector(at, out))
        }
    }

    impl Drive for &mut Memory {
        fn read(&mut self, block: u64, out: &mut [u8]) -> bool {
            assert!(self.fits(block, out.len()));
            for (i, b) in out.chunks_mut(BLOCK).enumerate() {
                match self.blocks.get(&(block + i as u64)) {
                    Some(d) => b.copy_from_slice(d),
                    None => b.fill(0xA5),
                }
            }
            true
        }

        fn write(&mut self, block: u64, data: &[u8]) -> bool {
            assert!(self.fits(block, data.len()));
            if self.left == 0 {
                return false;
            }
            self.left -= 1;
            for (i, b) in data.chunks(BLOCK).enumerate() {
                if self.bad != Some(block + i as u64) {
                    self.blocks.insert(block + i as u64, b.to_vec());
                }
            }
            true
        }

        fn flush(&mut self) -> bool {
            self.left > 0
        }
    }

    impl Memory {
        fn read(&mut self, block: u64, out: &mut [u8]) -> bool {
            Drive::read(&mut &mut *self, block, out)
        }

        /// Installs, and returns how often it wrote.
        fn install(&mut self, system: &[u8]) -> Result<usize, Problem> {
            let (sectors, left) = (self.sectors, self.left);
            let ids = [[1; 16], [2; 16], [3; 16], [4; 16]];
            let mut job = Install::new(&mut *self, sectors, ids, &[7; 100_000], system, 5).unwrap();
            let mut last = 0;
            while job.step()? != Stage::Done {
                assert!((last..100).contains(&job.percent()));
                last = job.percent();
            }
            Ok(left - self.left)
        }
    }

    fn system() -> Vec<u8> {
        (0..PART * 2 + 12_345).map(|i| (i / 1000) as u8).collect()
    }

    #[test]
    fn everything_is_on_the_drive() {
        // Also with a last block that is not a whole one.
        for sectors in [1024 * MIB, 1500 * MIB + 3] {
            let (mut m, system) = (Memory::new(sectors), system());
            m.install(&system).unwrap();
            let parts = m.list().unwrap();
            assert_eq!(parts.iter().map(|p| p.kind).collect::<Vec<_>>(), [gpt::BOOT, gpt::SYSTEM, gpt::SYSTEM, gpt::FILES]);
            for p in &parts[1..3] {
                let mut head = vec![0; HEAD];
                m.sector(p.first, &mut head);
                let copy = Copy::decode(&head).unwrap();
                assert!(copy.works && copy.drive == parts[3].unique);
                let mut found = vec![0; system.len()];
                m.sector(p.first + (HEAD / SECTOR) as u64, &mut found);
                assert!(copy.is(&found));
            }
            let mut files = vec![1; 1 << 20];
            m.sector(parts[3].first, &mut files);
            assert!(files.iter().all(|b| *b == 0));
            let mut first = [0; SECTOR];
            m.sector(parts[0].first, &mut first);
            assert_eq!(first[510..], [0x55, 0xAA]);
        }
    }

    #[test]
    fn an_interrupted_one_starts_nothing() {
        let (mut m, system) = (Memory::new(1024 * MIB), system());
        // There is one already: its list must be gone first.
        let writes = m.install(&system).unwrap();
        for left in (1..writes - 1).step_by(7).chain([writes - 2]) {
            m.left = left;
            assert_eq!(m.install(&system), Err(Problem::Write));
            m.left = usize::MAX;
            let mut first = [0; SECTOR * 2];
            m.sector(0, &mut first);
            assert_ne!(first[SECTOR..][..8], *b"EFI PART", "after {left} of {writes}");
        }
        m.install(&system).unwrap();
        assert!(m.list().is_some());
    }

    #[test]
    fn a_broken_drive_is_noticed() {
        let system = system();
        let mut m = Memory::new(1024 * MIB);
        // In copy B.
        m.bad = Some((1 + 64 + 256) * 256 + 200);
        assert_eq!(m.install(&system), Err(Problem::Different));
        assert_eq!(m.list(), None);
    }

    #[test]
    fn what_does_not_fit() {
        let new = |sectors, len| {
            let mut m = Memory::new(sectors);
            Install::new(&mut m, sectors, [[0; 16]; 4], &[1], &vec![0; len], 1).is_some()
        };
        assert!(new(1024 * MIB, 1000));
        assert!(!new(1023 * MIB, 1000));
        assert!(!new(1024 * MIB, 256 << 20));
    }
}
