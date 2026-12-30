//! The drives that VayraOS can be put on, and doing it.

use alloc::string::String;
use alloc::vec::Vec;

use new_os_hal::gpt;
use new_os_hal::install::{Drive, Install, Problem, Stage, BLOCK};
use new_os_hal::system::{self, LEAST_MIB, MIB};
use vayra_user::*;

/// How long to work until the window is drawn again.
const WORK_MS: u64 = 60;

/// A drive, and what the user has to know before erasing it.
pub struct Target {
    pub name: String,
    pub contents: &'static str,
    drive: Cap,
    sectors: u64,
}

impl Target {
    pub fn fits(&self) -> bool {
        self.sectors >= LEAST_MIB * MIB
    }

    /// As it is printed on drives: in powers of 1000.
    pub fn size(&self) -> String {
        let tenths = self.sectors * 512 / 100_000_000;
        match tenths {
            10_000.. => alloc::format!("{}.{} TB", tenths / 10_000, tenths / 1000 % 10),
            1_000.. => alloc::format!("{} GB", tenths / 10),
            _ => alloc::format!("{}.{} GB", tenths / 10, tenths % 10),
        }
    }
}

pub fn targets() -> Vec<Target> {
    let all = env::drives().iter().filter_map(|(name, drive)| {
        let sectors = drive.disk_sectors().ok().filter(|s| *s > 0)?;
        Some(Target { name: name.trim().into(), contents: contents(*drive, sectors), drive: *drive, sectors })
    });
    all.collect()
}

fn contents(drive: Cap, sectors: u64) -> &'static str {
    let mut block = alloc::vec![0; BLOCK];
    let mut read = |sector: u64, out: &mut [u8]| {
        let at = (sector % 8) as usize * 512;
        let ok = drive.disk_read(sector / 8, &mut block).is_ok();
        // One sector at a time.
        ok && block.get(at..at + out.len()).map(|b| out.copy_from_slice(b)).is_some()
    };
    let mut first = [0; 512];
    if !read(0, &mut first) {
        return "Cannot be read";
    }
    if let Some(parts) = gpt::read(sectors, &mut read) {
        return gpt::owner(&parts).unwrap_or(if parts.is_empty() { "Empty" } else { "Unknown files" });
    }
    if first.iter().all(|b| *b == 0) { "Empty" } else { "Unknown files" }
}

struct Whole(Cap);

impl Drive for Whole {
    fn read(&mut self, block: u64, out: &mut [u8]) -> bool {
        self.0.disk_read(block, out).is_ok()
    }

    fn write(&mut self, block: u64, data: &[u8]) -> bool {
        self.0.disk_write(block, data).is_ok()
    }

    fn flush(&mut self) -> bool {
        self.0.disk_flush().is_ok()
    }
}

pub struct Job(Install<'static, Whole>);

impl Job {
    /// `None` if something is missing for it.
    pub fn new(target: &Target) -> Option<Self> {
        let (at, len) = env::package()?.map_raw(false).ok()?;
        // Stays there until this program ends.
        let all: &'static [u8] = unsafe { core::slice::from_raw_parts(at, len) };
        let [loader, system] = system::package(all)?;
        let mut ids = [[0; 16]; 4];
        for id in &mut ids {
            random(id).ok()?;
        }
        Install::new(Whole(target.drive), target.sectors, ids, &all[loader], &all[system], vayra_user::system::number()).map(Self)
    }

    pub fn percent(&self) -> i32 {
        self.0.percent()
    }

    pub fn about(&self) -> &'static str {
        match self.0.stage() {
            Stage::Clear => "Erasing",
            Stage::Start | Stage::Copy(..) | Stage::Heads => "Copying VayraOS",
            Stage::CheckStart | Stage::Check(..) => "Checking the drive",
            Stage::List | Stage::Done => "Almost done",
        }
    }

    /// Goes on for a moment. Returns whether it is done.
    pub fn work(&mut self) -> Result<bool, &'static str> {
        let end = time_ms() + WORK_MS;
        while time_ms() < end {
            match self.0.step() {
                Ok(Stage::Done) => return Ok(true),
                Ok(_) => {}
                Err(Problem::Read) => return Err("The drive cannot be read. It may be broken."),
                Err(Problem::Write) => return Err("The drive cannot be written. It may be broken."),
                Err(Problem::Different) => return Err("The drive does not keep what is written to it. It is broken."),
            }
        }
        Ok(false)
    }
}
