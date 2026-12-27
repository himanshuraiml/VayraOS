//! The filesystem server: the only program with access to the disk. Everyone else sends
//! it messages (see `files.rs`).
#![no_std]
#![no_main]

use alloc::vec::Vec;
use new_os_hal::fs::{BlockDevice, Fs, FsError};
use vayra_user::files::{encode_entry, encode_stat, encode_usage, Op, Request, CHUNK};
use vayra_user::*;

entry!(main);

/// Changes reach the disk after at most this long without `sync`.
const COMMIT_AFTER_MS: u64 = 500;
/// Taken at the start, so the server keeps working when other programs use up memory.
const WORKING_MEMORY: usize = 5 << 20;

struct Disk {
    cap: Cap,
    blocks: u64,
}

impl BlockDevice for Disk {
    fn blocks(&self) -> u64 {
        self.blocks
    }

    fn read(&mut self, block: u64, out: &mut [u8]) -> Result<(), FsError> {
        self.cap.disk_read(block, out).map_err(|_| FsError::Io)
    }

    fn write(&mut self, block: u64, data: &[u8]) -> Result<(), FsError> {
        self.cap.disk_write(block, data).map_err(|_| FsError::Io)
    }

    fn flush(&mut self) -> Result<(), FsError> {
        self.cap.disk_flush().map_err(|_| FsError::Io)
    }
}

fn open(cap: Cap) -> Result<Fs<Disk>, FsError> {
    let blocks = cap.disk_blocks().map_err(|_| FsError::Io)?;
    let disk = || Disk { cap, blocks };
    match Fs::mount(disk()) {
        Err(FsError::Blank) => {
            println!("[fsd] new disk: creating a filesystem");
            Fs::format(disk())
        }
        result => result,
    }
}

fn main(_: u64) -> u32 {
    drop(Vec::<u8>::with_capacity(WORKING_MEMORY));
    let (Some(disk), Some(ready)) = (env::disk(), env::ready()) else { return 2 };
    let mut fs = match open(disk) {
        Ok(fs) => fs,
        Err(FsError::Foreign) => {
            eprintln!("The disk holds data VayraOS does not know. It was not changed.");
            return 1;
        }
        Err(e) => {
            eprintln!("Cannot open the disk ({e:?}). It was not changed.");
            return 1;
        }
    };
    let Ok(requests) = endpoint() else { return 2 };
    let announced = requests
        .restrict(Rights::WRITE)
        .and_then(|send| ready.send_with(&[], send).and_then(|_| send.close()));
    if announced.is_err() || ready.close().is_err() {
        return 2;
    }

    let mut buf = [0; MAX_MESSAGE];
    let mut commit_at = None;
    loop {
        let now = time_ms();
        if commit_at.is_some_and(|at| at <= now) {
            if let Err(e) = fs.commit() {
                eprintln!("[fsd] saving failed, will try again: {e:?}");
            }
            commit_at = None;
        }
        if commit_at.is_none() && fs.has_changes() {
            commit_at = Some(now + COMMIT_AFTER_MS);
        }
        let timeout = commit_at.map_or(0, |at| (at - now).max(1));
        let received = match requests.receive_within(&mut buf, timeout) {
            Ok(r) => r,
            Err(SysError::TimedOut) => continue,
            Err(e) => {
                eprintln!("[fsd] cannot receive requests: {e:?}");
                sleep_ms(100);
                continue;
            }
        };
        let Some(reply_to) = received.cap else { continue };
        let result = match Request::decode(&buf[..received.len]) {
            Some(request) => handle(&mut fs, request),
            None => Err(FsError::InvalidName),
        };
        let answer = result.unwrap_or_else(|e| Vec::from([e as u8]));
        // A client that does not wait for its answer loses it.
        let _ = reply_to.try_send(&answer);
        let _ = reply_to.close();
    }
}

/// Returns the answer, starting with a zero for success.
fn handle(fs: &mut Fs<Disk>, r: Request) -> Result<Vec<u8>, FsError> {
    let mut answer = Vec::from([0]);
    match r.op {
        Op::Stat => encode_stat(fs.stat(r.path)?, &mut answer),
        Op::MakeFolder => fs.mkdir(r.path)?,
        Op::Create => fs.create(r.path)?,
        Op::Read => {
            answer.resize(1 + r.b.min(CHUNK as u64) as usize, 0);
            let n = fs.read(r.path, r.a, &mut answer[1..])?;
            answer.truncate(1 + n);
        }
        Op::Write => fs.write(r.path, r.a, r.data)?,
        Op::Remove => fs.remove(r.path)?,
        Op::Rename => {
            let to = core::str::from_utf8(r.data).map_err(|_| FsError::InvalidName)?;
            fs.rename(r.path, to)?;
        }
        // An entry takes at most 141 bytes, so 32 always fit.
        Op::List => fs.list(r.path, r.a, 32)?.iter().for_each(|e| encode_entry(e, &mut answer)),
        Op::Usage => answer.extend(encode_usage(fs.usage()?)),
        Op::Sync => fs.commit()?,
        Op::Check => answer.extend(encode_usage(fs.check()?)),
    }
    Ok(answer)
}
