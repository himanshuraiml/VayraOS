//! The filesystem server: the only program with access to the disk. Everyone else sends
//! it messages (see `files.rs`).
//!
//! If it stops, `init` starts another one, which takes over the requests that wait and what
//! this one left in memory (see `new_os_hal::journal`): who may do what, the key, and the
//! changes that are not on the disk yet. So programs do not notice.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;
use new_os_hal::access::{self, allowed, Grant};
use new_os_hal::fs::{BlockDevice, Fs, FsError, Tag, Tagged};
use new_os_hal::crc::crc32;
use new_os_hal::journal::{Kept, Left};
use vayra_user::env::Command;
use vayra_user::files::{
    encode_entry, encode_stat, encode_usage, DiskState, Op, Request, AT_END, CHUNK, SYSTEM,
};
use vayra_user::*;
use vayra_vault::{Encrypted, Header, Key, HEADER, KEY, MAX_PASSWORD, SALT};

entry!(main);

/// Changes reach the disk after at most this long without `sync`.
const COMMIT_AFTER_MS: u64 = 500;
/// Taken at the start, so the server keeps working when other programs use up memory.
const WORKING_MEMORY: usize = 5 << 20;
/// Different sets of grants in use at a time. The one not used for longest is forgotten.
const MAX_GRANTS: usize = 128;

#[derive(Clone, Copy)]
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

/// Disks from before there was encryption stay as they are.
enum Volume {
    Plain(Disk),
    Encrypted(Encrypted<Disk>),
}

impl BlockDevice for Volume {
    fn blocks(&self) -> u64 {
        match self {
            Self::Plain(d) => d.blocks(),
            Self::Encrypted(d) => d.blocks(),
        }
    }

    fn read(&mut self, block: u64, out: &mut [u8]) -> Result<(), FsError> {
        match self {
            Self::Plain(d) => d.read(block, out),
            Self::Encrypted(d) => d.read(block, out),
        }
    }

    fn write(&mut self, block: u64, data: &[u8]) -> Result<(), FsError> {
        match self {
            Self::Plain(d) => d.write(block, data),
            Self::Encrypted(d) => d.write(block, data),
        }
    }

    fn flush(&mut self) -> Result<(), FsError> {
        match self {
            Self::Plain(d) => d.flush(),
            Self::Encrypted(d) => d.flush(),
        }
    }

    fn tag(&self, what: Tagged, data: &[u8]) -> Option<Tag> {
        match self {
            Self::Plain(_) => None,
            Self::Encrypted(d) => d.tag(what, data),
        }
    }
}

/// A change that was done: sender, label, number and checksum of the request. The first two are
/// from the kernel, so no program can pass for another.
type Done = (u32, u32, u64, u32);

/// What a capability allows. Labels are never used again.
struct Label {
    number: u32,
    allows: Vec<Grant>,
    /// When it was used last; `u64::MAX`: it never ends.
    used: u64,
    /// Only one app has it, so what it allows can change.
    of_app: bool,
}

struct Server {
    disk: Disk,
    /// How the key is kept, if the disk is encrypted.
    header: Option<Header>,
    /// `None` until the password was entered.
    fs: Option<Fs<Volume>>,
    wrong_passwords: u64,
    grants: Vec<Label>,
    last_label: u32,
    /// Kept for the next one, if the disk is encrypted.
    key: Option<Key>,
    kept: Option<Kept<'static>>,
    /// Requests that the last one did, but perhaps could not answer. They may come again.
    repeated: Vec<Done>,
    /// Labels up to this one may be given out.
    max_label: u64,
}

/// Opens an encrypted disk. One from before there were tags gets them now, if it can. Then
/// the header must be changed too: from then on a filesystem without tags is refused. Not
/// if `!may_change`, because the caller cannot do that.
fn mount(disk: Disk, header: &Header, key: &Key, may_change: bool) -> Result<Fs<Volume>, FsError> {
    let mut fs = Fs::mount(Volume::Encrypted(Encrypted::new(disk, key)))?;
    if header.has_tags() && !fs.is_protected() {
        return Err(FsError::Corrupt);
    }
    if !fs.is_protected() && may_change {
        println!("[fsd] protecting an older disk against changes");
        match fs.protect() {
            // Settings shows it, and it is tried again at every start.
            Err(FsError::NoSpace) => eprintln!("[fsd] the disk is too full for that"),
            result => result?,
        }
    }
    Ok(fs)
}

fn open(cap: Cap, kept: Option<Kept<'static>>) -> Result<Server, FsError> {
    let (known, grants, last_label) = kept.as_ref().and_then(|k| decode_state(k.state()?)).unwrap_or_default();
    let last_label = (last_label as u64).max(services::labels().start) as u32;
    let mut key = None;
    let mut disk = Disk {
        cap,
        blocks: cap.disk_blocks().map_err(|_| FsError::Io)?,
    };
    let mut header = Header::load(&mut disk)?;
    let fs = match &header {
        Some(h) if h.has_password() => match known {
            // It was entered before the last one stopped.
            Some(k) => {
                let fs = mount(disk, h, &k, false)?;
                key = Some(k);
                Some(fs)
            }
            None => None,
        },
        // Opening one without password takes neither time nor memory.
        Some(h) => {
            let open = h.unlock(&[], &mut []).ok_or(FsError::Corrupt)?;
            let fs = mount(disk, h, &open, true)?;
            key = Some(open);
            if fs.is_protected() && !h.has_tags() {
                let new = h.with_tags();
                new.store(&mut disk)?;
                header = Some(new);
            }
            Some(fs)
        }
        None => match Fs::mount(Volume::Plain(disk)) {
            Err(FsError::Blank) => {
                println!("[fsd] new disk: creating a filesystem");
                let (fs, new) = create(disk)?;
                key = new.as_ref().and_then(|h| h.unlock(&[], &mut []));
                header = new;
                Some(fs)
            }
            result => Some(result?),
        },
    };
    let mut server = Server { disk, header, fs, wrong_passwords: 0, grants, last_label, key, kept, repeated: Vec::new(), max_label: 0 };
    server.max_label = services::labels().end;
    server.save_state();
    server.repeat_changes()?;
    Ok(server)
}

/// The key, if there is one, and the grants with their labels; see [`Server::save_state`].
type State = (Option<Key>, Vec<Label>, u32);

fn decode_state(b: &[u8]) -> Option<State> {
    let (has_key, b) = b.split_first()?;
    let (key, b) = b.split_first_chunk::<KEY>()?;
    let (last, mut b) = b.split_first_chunk::<4>()?;
    let mut grants = Vec::new();
    while let Some((head, rest)) = b.split_first_chunk::<7>() {
        let (data, rest) = rest.split_at_checked(u16::from_le_bytes([head[5], head[6]]) as usize)?;
        grants.push(Label {
            number: u32::from_le_bytes(head[..4].try_into().ok()?),
            allows: access::decode(data)?,
            used: if head[4] & 1 != 0 { u64::MAX } else { 0 },
            of_app: head[4] & 2 != 0,
        });
        b = rest;
    }
    Some(((*has_key != 0).then(|| Key::new(*key)), grants, u32::from_le_bytes(*last)))
}

fn text(b: &[u8]) -> Result<&str, FsError> {
    core::str::from_utf8(b).map_err(|_| FsError::InvalidName)
}

/// The operations that change files.
fn change(fs: &mut Fs<Volume>, r: &Request) -> Result<(), FsError> {
    match r.op {
        Op::MakeFolder => fs.mkdir(r.path),
        Op::Create => fs.create(r.path),
        Op::Write if r.a == AT_END => {
            let end = fs.stat(r.path)?.size;
            fs.write(r.path, end, r.data)
        }
        Op::Write => fs.write(r.path, r.a, r.data),
        Op::Remove => fs.remove(r.path),
        Op::Rename => fs.rename(r.path, text(r.data)?),
        _ => Err(FsError::Denied),
    }
}

fn create(mut disk: Disk) -> Result<(Fs<Volume>, Option<Header>), FsError> {
    let mut key = Key::new([0; KEY]);
    if random(&mut key[..]).is_err() {
        eprintln!("No source of random numbers: the disk will not be encrypted.");
        return Ok((Fs::format(Volume::Plain(disk))?, None));
    }
    // The header comes last: until then the disk counts as new.
    let fs = Fs::format(Volume::Encrypted(Encrypted::new(disk, &key)))?;
    let header = Header::new(&key);
    header.store(&mut disk)?;
    Ok((fs, Some(header)))
}

fn main(_: u64) -> u32 {
    if env::args().get(1).is_some_and(|a| a == PASSWORD_HELPER) {
        return password_helper().is_none() as u32;
    }
    drop(Vec::<u8>::with_capacity(WORKING_MEMORY));
    let (Some(disk), Some(ready), Some(requests)) = (env::disk(), env::ready(), env::inbox()) else { return 2 };
    let kept = env::kept().and_then(|cap| cap.map_raw(true).ok());
    // Only this program uses it now, and it is never unmapped.
    let kept = kept.and_then(|(at, len)| Kept::open(unsafe { core::slice::from_raw_parts_mut(at, len) }));
    let mut server = match open(disk, kept) {
        Ok(s) => s,
        Err(FsError::Foreign) => {
            eprintln!("The disk holds data VayraOS does not know. It was not changed.");
            return 1;
        }
        Err(e) => {
            eprintln!("Cannot open the disk ({e:?}). It was not changed.");
            return 1;
        }
    };
    if ready.send(&[]).is_err() || ready.close().is_err() {
        return 2;
    }

    let mut buf = [0; MAX_MESSAGE];
    let mut commit_at = None;
    loop {
        let now = time_ms();
        if let Some(fs) = &mut server.fs {
            if commit_at.is_some_and(|at| at <= now) {
                if let Err(e) = fs.commit() {
                    eprintln!("[fsd] saving failed, will try again: {e:?}");
                }
                commit_at = None;
            }
            if commit_at.is_none() && fs.has_changes() {
                commit_at = Some(now + COMMIT_AFTER_MS);
            }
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
        let mut carried = None;
        let result = match Request::decode(&buf[..received.len]) {
            Some(r) if r.op == Op::Grant && received.label == 0 => {
                server.grant(r.data, r.a == 1, r.a == 2).and_then(|label| {
                    carried = Some(requests.label(label).map_err(|_| FsError::NoMemory)?);
                    Ok([&[0], &label.to_le_bytes()[..]].concat())
                })
            }
            Some(request) => server.handle(request, &buf[..received.len], received.label, received.sender as u32),
            None => Err(FsError::InvalidName),
        };
        let answer = result.unwrap_or_else(|e| Vec::from([e as u8]));
        // A client that does not wait for its answer loses it.
        let _ = match carried {
            Some(cap) => reply_to.try_send_with(&answer, cap).and(cap.close()),
            None => reply_to.try_send(&answer),
        };
        let _ = reply_to.close();
    }
}

impl Server {
    /// Leaves the key and the grants for the next one.
    fn save_state(&mut self) {
        loop {
            let mut b = Vec::from([self.key.is_some() as u8]);
            b.extend_from_slice(self.key.as_ref().map_or(&[0; KEY][..], |k| &k[..]));
            b.extend_from_slice(&self.last_label.to_le_bytes());
            for l in &self.grants {
                let data = access::encode(&l.allows);
                b.extend_from_slice(&l.number.to_le_bytes());
                b.push((l.used == u64::MAX) as u8 | (l.of_app as u8) << 1);
                b.extend_from_slice(&(data.len() as u16).to_le_bytes());
                b.extend_from_slice(&data);
            }
            // If there is too much, those not used for long end.
            let Some(kept) = &mut self.kept else { return };
            if kept.set_state(&b) || self.grants.is_empty() {
                return;
            }
            self.forget_oldest();
        }
    }

    fn forget_oldest(&mut self) {
        if let Some(oldest) = (0..self.grants.len()).min_by_key(|i| self.grants[*i].used) {
            self.grants.swap_remove(oldest);
        }
    }

    /// Does again what the last one had confirmed, but not yet written to the disk.
    fn repeat_changes(&mut self) -> Result<(), FsError> {
        let (Some(fs), Some(kept)) = (&mut self.fs, &mut self.kept) else { return Ok(()) };
        let (entries, missing) = match kept.start_repeating(fs.generation()) {
            Left::Missing(all) => (all, true),
            Left::Written(all) => (all, false),
            Left::GivenUp(n) => {
                eprintln!("[fsd] the last {n} changes are lost: they made the file storage stop");
                return Ok(());
            }
        };
        for entry in &entries {
            let Some((from, message)) = entry.split_first_chunk::<8>() else { continue };
            let Some(r) = Request::decode(message) else { continue };
            let number = |at: usize| u32::from_le_bytes(from[at..at + 4].try_into().expect("4 bytes"));
            match if missing { change(fs, &r) } else { Ok(()) } {
                Ok(()) => self.repeated.push((number(0), number(4), r.id, crc32(message))),
                Err(e) => eprintln!("[fsd] a change could not be repeated: {e:?}"),
            }
        }
        if missing {
            fs.commit()?;
            kept.repeated(fs.generation());
        }
        Ok(())
    }

    /// Does a change, and remembers it until it is on the disk.
    fn change(&mut self, r: &Request, message: &[u8], sender: u32, label: u32) -> Result<(), FsError> {
        let fs = self.fs.as_mut().ok_or(FsError::Locked)?;
        if !self.repeated.is_empty() {
            let this = (sender, label, r.id, crc32(message));
            if let Some(i) = self.repeated.iter().position(|d| *d == this) {
                self.repeated.swap_remove(i);
                return Ok(());
            }
        }
        let done = change(fs, r);
        let Some(kept) = &mut self.kept else { return done };
        if done.is_ok() {
            let entry = [&sender.to_le_bytes()[..], &label.to_le_bytes(), message].concat();
            if !kept.add(fs.generation(), &entry) {
                // If this fails, it is tried again soon.
                let _ = fs.commit();
            }
        } else if !fs.has_changes() {
            // It went back to what is on the disk.
            kept.clear();
        }
        done
    }

    /// Remembers what a label allows. The same grants get the same label, except for apps.
    /// If there are too many, those not used for long end, unless they are to be `kept`.
    fn grant(&mut self, data: &[u8], kept: bool, of_app: bool) -> Result<u32, FsError> {
        let grants = access::decode(data).ok_or(FsError::InvalidName)?;
        let now = if kept { u64::MAX } else { time_ms() };
        if let Some(known) = self.grants.iter_mut().find(|l| !of_app && !l.of_app && l.allows == grants) {
            let (label, newly_kept) = (known.number, kept && known.used != u64::MAX);
            known.used = known.used.max(now);
            if newly_kept {
                self.save_state();
            }
            return Ok(label);
        }
        if self.last_label as u64 >= self.max_label {
            return Err(FsError::NoMemory);
        }
        if self.grants.len() == MAX_GRANTS {
            self.forget_oldest();
        }
        self.last_label += 1;
        self.grants.push(Label { number: self.last_label, allows: grants, used: now, of_app });
        self.save_state();
        Ok(self.last_label)
    }

    fn change_grant(&mut self, label: u64, data: &[u8]) -> Result<(), FsError> {
        let grants = access::decode(data).ok_or(FsError::InvalidName)?;
        if label == 0 {
            self.grants.retain(|l| l.used == u64::MAX);
            self.save_state();
            return Ok(());
        }
        let known = self.grants.iter_mut().find(|l| l.of_app && l.number as u64 == label);
        known.ok_or(FsError::NotFound)?.allows = grants;
        self.save_state();
        Ok(())
    }

    /// Checks what the sender may do with a path. Label 0 has full access.
    fn check(&mut self, label: u32, path: &str, write: bool) -> Result<(), FsError> {
        if label == 0 {
            return Ok(());
        }
        let known = self.grants.iter_mut().find(|l| l.number == label).ok_or(FsError::Denied)?;
        known.used = known.used.max(time_ms());
        match allowed(&known.allows, path) {
            Some(may_write) if may_write || !write => Ok(()),
            _ => Err(FsError::Denied),
        }
    }

    /// Returns the answer, starting with a zero for success.
    /// `message` is what `r` was made from.
    fn handle(&mut self, r: Request, message: &[u8], label: u32, sender: u32) -> Result<Vec<u8>, FsError> {
        let mut answer = Vec::from([0]);
        match r.op {
            Op::State => {
                let has_password = self.header.as_ref().is_some_and(Header::has_password);
                let state = DiskState {
                    encrypted: self.header.is_some(),
                    has_password,
                    locked: self.fs.is_none(),
                    open_to_changes: self.fs.is_some() && self.header.as_ref().is_some_and(|h| !h.has_tags()),
                };
                answer.push(state.encode());
                return Ok(answer);
            }
            Op::Unlock if label == 0 => return self.unlock(r.data).map(|_| answer),
            Op::SetPassword => {
                self.check(label, SYSTEM, true)?;
                return self.set_password(r.data).map(|_| answer);
            }
            Op::ChangeGrant if label == 0 => return self.change_grant(r.a, r.data).map(|_| answer),
            Op::Grant | Op::ChangeGrant | Op::Unlock => return Err(FsError::Denied),
            Op::Stat | Op::Read | Op::List => self.check(label, r.path, false)?,
            Op::MakeFolder | Op::Create | Op::Write | Op::Remove | Op::Rename => {
                self.check(label, r.path, true)?
            }
            Op::Check => self.check(label, "/", false)?,
            Op::Usage | Op::Sync => {}
        }
        if r.op == Op::Rename {
            self.check(label, text(r.data)?, true)?;
        }
        if matches!(r.op, Op::MakeFolder | Op::Create | Op::Write | Op::Remove | Op::Rename) {
            return self.change(&r, message, sender, label).map(|_| answer);
        }
        let fs = self.fs.as_mut().ok_or(FsError::Locked)?;
        match r.op {
            Op::Stat => encode_stat(fs.stat(r.path)?, &mut answer),
            Op::Read => {
                answer.resize(1 + r.b.min(CHUNK as u64) as usize, 0);
                let n = fs.read(r.path, r.a, &mut answer[1..])?;
                answer.truncate(1 + n);
            }
            // An entry takes at most 141 bytes, so 32 always fit.
            Op::List => {
                fs.list(r.path, r.a, 32)?.iter().for_each(|e| encode_entry(e, &mut answer))
            }
            Op::Usage => answer.extend(encode_usage(fs.usage()?)),
            Op::Sync => fs.commit()?,
            Op::Check => answer.extend(encode_usage(fs.check()?)),
            _ => return Err(FsError::Denied),
        }
        Ok(answer)
    }

    /// Slows down whoever tries many passwords.
    fn count_password(&mut self, right: bool) {
        self.wrong_passwords = if right { 0 } else { self.wrong_passwords + 1 };
        if self.wrong_passwords > 3 {
            sleep_ms(1000);
        }
    }

    fn unlock(&mut self, password: &[u8]) -> Result<(), FsError> {
        let Some(header) = self.header.clone().filter(|h| h.has_password()) else {
            return Ok(());
        };
        let result = ask_helper(&header, password, None, false);
        self.count_password(result.is_ok());
        let (key, _) = result?;
        if self.fs.is_none() {
            self.fs = Some(mount(self.disk, &header, &key, true)?);
            self.key = Some(key);
            self.save_state();
        }
        if !header.has_tags() && self.fs.as_ref().is_some_and(Fs::is_protected) {
            // If this fails, it is done the next time.
            if let Ok((_, Some(new))) = ask_helper(&header, password, Some(password), true) {
                new.store(&mut self.disk)?;
                self.header = Some(new);
            }
        }
        Ok(())
    }

    fn set_password(&mut self, data: &[u8]) -> Result<(), FsError> {
        let (len, rest) = data.split_first_chunk::<2>().ok_or(FsError::InvalidName)?;
        let len = u16::from_le_bytes(*len) as usize;
        let (old, new) = rest.split_at_checked(len).ok_or(FsError::InvalidName)?;
        let header = self.header.as_ref().ok_or(FsError::Denied)?;
        let result = ask_helper(header, old, Some(new), false);
        self.count_password(result.is_ok());
        let new = result?.1.ok_or(FsError::Io)?;
        new.store(&mut self.disk)?;
        self.header = Some(new);
        Ok(())
    }
}

// --- Passwords ---
//
// Making a key from a password takes 19 MiB of memory on purpose. A second process does it,
// so that the memory is free again afterwards.

const PASSWORD_HELPER: &str = "password";

/// Checks a password. With `new`, also makes the header for that password (empty: none);
/// with `tags`, one that demands them.
fn ask_helper(
    header: &Header,
    password: &[u8],
    new: Option<&[u8]>,
    tags: bool,
) -> Result<(Key, Option<Header>), FsError> {
    if password.len() > MAX_PASSWORD || new.is_some_and(|n| n.len() > MAX_PASSWORD) {
        return Err(FsError::Denied);
    }
    let mut job = header.encode();
    let mut salt = [0; SALT];
    if new.is_some_and(|n| !n.is_empty()) {
        random(&mut salt).map_err(|_| FsError::Io)?;
    }
    job.extend_from_slice(&salt);
    job.push(new.is_some() as u8 | (tags as u8) << 1);
    job.extend_from_slice(&(password.len() as u16).to_le_bytes());
    job.extend_from_slice(password);
    job.extend_from_slice(new.unwrap_or(&[]));

    let mut answer = [0; 1 + KEY + HEADER];
    let mut ask = || {
        let both = endpoint()?;
        let (listen, theirs) = (both.restrict(Rights::READ)?, both.restrict(Rights::WRITE)?);
        both.close()?;
        let args = [String::from(PASSWORD_HELPER)];
        let started = Command {
            ready: Some(theirs),
            ..Command::new("fsd", &args)
        }
        .start();
        // If the helper fails, receiving does too.
        theirs.close()?;
        let mut receive = || {
            let pid = started?;
            let to = listen.receive(&mut answer)?.cap.ok_or(SysError::Closed)?;
            to.send(&job)?;
            to.close()?;
            let len = listen.receive(&mut answer)?.len;
            wait(pid)?;
            Ok(len)
        };
        let result = receive();
        listen.close()?;
        result
    };
    let len = ask().map_err(|_: SysError| FsError::NoMemory)?;
    if len < 1 + KEY {
        return Err(FsError::Denied);
    }
    let key = Key::new(answer[1..1 + KEY].try_into().expect("checked"));
    Ok((key, Header::decode(&answer[1 + KEY..len])))
}

fn password_helper() -> Option<()> {
    let reply = env::ready()?;
    let both = endpoint().ok()?;
    let send = both.restrict(Rights::WRITE).ok()?;
    let job = both.restrict(Rights::READ).ok()?;
    both.close().ok()?;
    reply.send_with(&[], send).ok()?;
    send.close().ok()?;
    let mut buf = [0; MAX_MESSAGE];
    let len = job.receive(&mut buf).ok()?.len;

    let (header, rest) = buf[..len].split_at_checked(HEADER)?;
    let header = Header::decode(header)?;
    let (salt, rest) = rest.split_first_chunk::<SALT>()?;
    let (change, rest) = rest.split_first()?;
    let (password_len, rest) = rest.split_first_chunk::<2>()?;
    let (password, new) = rest.split_at_checked(u16::from_le_bytes(*password_len) as usize)?;

    let blocks = header.memory();
    let memory = map_mem(blocks * size_of::<vayra_vault::Block>()).ok()?;
    // Zeroed, aligned to a page, and any bits make a valid block.
    let memory = unsafe { core::slice::from_raw_parts_mut(memory.as_mut_ptr().cast(), blocks) };
    let mut answer = Vec::from([1]);
    match header.unlock(password, memory) {
        None => answer[0] = 0,
        Some(key) => {
            answer.extend_from_slice(&key[..]);
            if *change != 0 {
                let new = (!new.is_empty()).then_some(new);
                let header = if *change & 2 != 0 { header.with_tags() } else { header };
                answer.extend(header.change(&key, new, *salt, memory)?.encode());
            }
        }
    }
    reply.send(&answer).ok()
}
