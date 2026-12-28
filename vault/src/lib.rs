//! An encrypted disk.
//!
//! Everything but the first two blocks is encrypted with AES-256-XTS and a random key that
//! never changes. The first two blocks hold copies of a header with that key: as it is
//! while there is no password, else encrypted (ChaCha20-Poly1305) with a key that Argon2id
//! makes from the password. So setting a password takes no time, however big the disk is.
//!
//! This protects the content of a disk that is stolen while the machine is off. Every block
//! also has a tag (keyed BLAKE2b, 80 bits) that is kept where the filesystem points to it. So
//! a disk that somebody changed without the key is noticed, and none of it is used. What can
//! not be noticed: a whole disk put back as it was at an earlier time. And without a password
//! the key can be read, so then nothing is protected.
#![no_std]

extern crate alloc;

use alloc::vec;
use alloc::vec::Vec;

use aes::cipher::KeyInit;
use aes::Aes256;
pub use argon2::Block;
use blake2::digest::consts::{U10, U32};
use blake2::digest::Mac;
use blake2::Blake2bMac;
use argon2::{Algorithm, Argon2, Params, Version};
use chacha20poly1305::aead::{Aead, Payload};
use chacha20poly1305::ChaCha20Poly1305;
use new_os_hal::crc::crc32;
use new_os_hal::fs::{BlockDevice, FsError, Tag, Tagged, BLOCK};
use xts_mode::{get_tweak_default, Xts128};
use zeroize::{Zeroize, Zeroizing};

/// Blocks in front of the encrypted part.
pub const HEADER_BLOCKS: u64 = 2;
pub const KEY: usize = 64;
/// Random bytes needed to set a password.
pub const SALT: usize = 28;
pub const MAX_PASSWORD: usize = 256;

const MAGIC: [u8; 8] = *b"VAYRAVLT";
/// Without and with tags in the filesystem.
const VERSIONS: [u32; 2] = [1, 2];
const LEN: usize = 136;
/// Length of an encoded header.
pub const HEADER: usize = LEN + 12;
/// Recommended by OWASP: 19 MiB, 2 rounds.
const COST: (u32, u32) = (19 * 1024, 2);
/// Headers that ask for more are not ours.
const MAX_COST: (u32, u32) = (64 * 1024, 16);

pub type Key = Zeroizing<[u8; KEY]>;

#[derive(Clone, PartialEq, Eq)]
enum Slot {
    /// Anyone can read the disk.
    Open([u8; KEY]),
    Password {
        salt: [u8; SALT],
        /// Memory in KiB, rounds.
        cost: (u32, u32),
        sealed: [u8; KEY + 16],
    },
}

#[derive(Clone, PartialEq, Eq)]
pub struct Header {
    /// The copy with the higher number counts.
    sequence: u64,
    /// The filesystem must have tags. This is sealed together with the key: whoever changes
    /// the disk cannot turn them off.
    tags: bool,
    slot: Slot,
}

impl Drop for Header {
    fn drop(&mut self) {
        if let Slot::Open(key) = &mut self.slot {
            key.zeroize();
        }
    }
}

/// Working memory for Argon2id, at least [`Header::memory`] long. It is large, so the caller
/// provides it and can give it back.
pub type Memory<'a> = &'a mut [Block];

fn password_cipher(p: &[u8], salt: &[u8], cost: (u32, u32), m: Memory) -> Option<ChaCha20Poly1305> {
    let params = Params::new(cost.0, cost.1, 1, Some(32)).ok()?;
    let mut key = Zeroizing::new([0; 32]);
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into_with_memory(p, salt, &mut *key, &mut *m)
        .ok()?;
    m.iter_mut().for_each(|b| *b = Block::default());
    Some(ChaCha20Poly1305::new((&*key).into()))
}

impl Header {
    pub fn new(key: &Key) -> Self {
        Self {
            sequence: 1,
            tags: true,
            slot: Slot::Open(**key),
        }
    }

    /// Blocks of memory needed to unlock or change this.
    pub fn memory(&self) -> usize {
        match &self.slot {
            Slot::Password { cost, .. } => cost.0.max(COST.0) as usize,
            Slot::Open(_) => COST.0 as usize,
        }
    }

    /// Whether the filesystem must have tags.
    pub fn has_tags(&self) -> bool {
        self.tags
    }

    /// For a filesystem that has just got its tags. With a password, only what
    /// [`change`](Self::change) makes of this can be unlocked.
    pub fn with_tags(&self) -> Self {
        Self {
            sequence: self.sequence + 1,
            tags: true,
            slot: self.slot.clone(),
        }
    }

    /// What is sealed with the key, so that it cannot be changed.
    fn sealed_too(&self) -> &'static [u8] {
        if self.tags { b"VAYRAVLT 2 tags" } else { b"" }
    }

    pub fn has_password(&self) -> bool {
        matches!(self.slot, Slot::Password { .. })
    }

    /// The key of the disk, if `password` is right or none is needed. Slow on purpose.
    pub fn unlock(&self, password: &[u8], memory: Memory) -> Option<Key> {
        match &self.slot {
            Slot::Open(key) => Some(Zeroizing::new(*key)),
            Slot::Password { salt, cost, sealed } => {
                let (salt, nonce) = salt.split_at(16);
                let cipher = password_cipher(password, salt, *cost, memory)?;
                let key = Zeroizing::new(cipher.decrypt(nonce.into(), Payload { msg: sealed, aad: self.sealed_too() }).ok()?);
                Some(Zeroizing::new(key.as_slice().try_into().ok()?))
            }
        }
    }

    /// The header after a change of the password. `random` must be fresh.
    pub fn change(
        &self,
        key: &Key,
        password: Option<&[u8]>,
        random: [u8; SALT],
        memory: Memory,
    ) -> Option<Self> {
        let slot = match password {
            None => Slot::Open(**key),
            Some(p) if p.is_empty() || p.len() > MAX_PASSWORD => return None,
            Some(p) => {
                let (salt, nonce) = random.split_at(16);
                let what = Payload { msg: &key[..], aad: self.sealed_too() };
                let sealed = password_cipher(p, salt, COST, memory)?.encrypt(nonce.into(), what).ok()?;
                Slot::Password {
                    salt: random,
                    cost: COST,
                    sealed: sealed.try_into().ok()?,
                }
            }
        };
        Some(Self {
            sequence: self.sequence + 1,
            tags: self.tags,
            slot,
        })
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut b = Vec::with_capacity(BLOCK);
        b.extend_from_slice(&MAGIC);
        b.extend_from_slice(&VERSIONS[self.tags as usize].to_le_bytes());
        b.extend_from_slice(&(self.has_password() as u32).to_le_bytes());
        b.extend_from_slice(&self.sequence.to_le_bytes());
        match &self.slot {
            Slot::Open(key) => {
                b.resize(b.len() + SALT + 8, 0);
                b.extend_from_slice(key);
            }
            Slot::Password { salt, cost, sealed } => {
                b.extend_from_slice(salt);
                b.extend_from_slice(&cost.0.to_le_bytes());
                b.extend_from_slice(&cost.1.to_le_bytes());
                b.extend_from_slice(sealed);
            }
        }
        b.resize(LEN + 8, 0);
        let sum = crc32(&b);
        b.extend_from_slice(&sum.to_le_bytes());
        b
    }

    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() < HEADER {
            return None;
        }
        let number = |at: usize| u32::from_le_bytes(b[at..at + 4].try_into().expect("4 bytes"));
        if b[..8] != MAGIC || !VERSIONS.contains(&number(8)) || crc32(&b[..LEN + 8]) != number(LEN + 8) {
            return None;
        }
        let slot = match number(12) {
            0 => Slot::Open(b[60..60 + KEY].try_into().ok()?),
            1 => Slot::Password {
                salt: b[24..24 + SALT].try_into().ok()?,
                cost: Some((number(52), number(56)))
                    .filter(|c| c.0 <= MAX_COST.0 && c.1 <= MAX_COST.1)?,
                sealed: b[60..60 + KEY + 16].try_into().ok()?,
            },
            _ => return None,
        };
        Some(Self {
            sequence: u64::from_le_bytes(b[16..24].try_into().ok()?),
            tags: number(8) == VERSIONS[1],
            slot,
        })
    }

    /// Reads the header. `None` if this is not an encrypted disk.
    pub fn load(device: &mut impl BlockDevice) -> Result<Option<Self>, FsError> {
        let mut b = vec![0; HEADER_BLOCKS as usize * BLOCK];
        device.read(0, &mut b)?;
        let copies: Vec<_> = b.chunks(BLOCK).map(Self::decode).collect();
        let best = copies.iter().flatten().max_by_key(|h| h.sequence).cloned();
        match &best {
            Some(h) if copies.iter().any(|c| c.as_ref() != Some(h)) => {
                // A change was interrupted. The older copy may still hold the open key.
                h.store(device)?;
            }
            None if b.chunks(BLOCK).any(|c| c[..8] == MAGIC) => return Err(FsError::Corrupt),
            _ => {}
        }
        Ok(best)
    }

    /// Writes both copies, one after the other: one is good at any time.
    pub fn store(&self, device: &mut impl BlockDevice) -> Result<(), FsError> {
        let mut b = Zeroizing::new(self.encode());
        b.resize(BLOCK, 0);
        for i in 0..HEADER_BLOCKS {
            device.write((self.sequence + i) % HEADER_BLOCKS, &b)?;
            device.flush()?;
        }
        Ok(())
    }
}

/// The encrypted part of a disk.
pub struct Encrypted<D> {
    device: D,
    cipher: Xts128<Aes256>,
    /// Has the key for tags, which is made from the key of the disk.
    tags: Blake2bMac<U10>,
    buffer: Vec<u8>,
}

impl<D: BlockDevice> Encrypted<D> {
    pub fn new(device: D, key: &Key) -> Self {
        let (a, b) = key.split_at(KEY / 2);
        let mut for_tags = <Blake2bMac<U32> as Mac>::new_from_slice(&key[..]).expect("at most 64 bytes");
        for_tags.update(b"VayraOS: tags of disk blocks");
        let for_tags = Zeroizing::new(<[u8; 32]>::from(for_tags.finalize().into_bytes()));
        Self {
            tags: Mac::new_from_slice(&for_tags[..]).expect("at most 64 bytes"),
            device,
            cipher: Xts128::new(Aes256::new(a.into()), Aes256::new(b.into())),
            buffer: Vec::new(),
        }
    }
}

impl<D: BlockDevice> BlockDevice for Encrypted<D> {
    fn blocks(&self) -> u64 {
        self.device.blocks().saturating_sub(HEADER_BLOCKS)
    }

    fn read(&mut self, block: u64, out: &mut [u8]) -> Result<(), FsError> {
        self.device.read(HEADER_BLOCKS + block, out)?;
        self.cipher.decrypt_area(out, BLOCK, block.into(), get_tweak_default);
        Ok(())
    }

    fn write(&mut self, block: u64, data: &[u8]) -> Result<(), FsError> {
        self.buffer.clear();
        self.buffer.extend_from_slice(data);
        self.cipher.encrypt_area(&mut self.buffer, BLOCK, block.into(), get_tweak_default);
        self.device.write(HEADER_BLOCKS + block, &self.buffer)
    }

    fn flush(&mut self) -> Result<(), FsError> {
        self.device.flush()
    }

    fn tag(&self, what: Tagged, data: &[u8]) -> Option<Tag> {
        let mut mac = self.tags.clone();
        mac.update(data);
        mac.update(&[what as u8]);
        Some(mac.finalize().into_bytes().into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use new_os_hal::fs::Fs;

    #[derive(Clone)]
    struct Disk {
        data: Vec<u8>,
        /// Writes that still work, to cut the power.
        writes: usize,
    }

    impl BlockDevice for Disk {
        fn blocks(&self) -> u64 {
            (self.data.len() / BLOCK) as u64
        }
        fn read(&mut self, block: u64, out: &mut [u8]) -> Result<(), FsError> {
            out.copy_from_slice(&self.data[block as usize * BLOCK..][..out.len()]);
            Ok(())
        }
        fn write(&mut self, block: u64, data: &[u8]) -> Result<(), FsError> {
            self.writes = self.writes.checked_sub(1).ok_or(FsError::Io)?;
            self.data[block as usize * BLOCK..][..data.len()].copy_from_slice(data);
            Ok(())
        }
        fn flush(&mut self) -> Result<(), FsError> {
            Ok(())
        }
    }

    fn disk() -> Disk {
        Disk {
            data: vec![0; 200 * BLOCK],
            writes: usize::MAX,
        }
    }

    fn unlock(h: &Header, password: &[u8]) -> Option<Key> {
        h.unlock(password, &mut vec![Block::default(); h.memory()])
    }

    fn change(h: &Header, password: Option<&[u8]>, n: u8) -> Option<Header> {
        h.change(&key(), password, [n; SALT], &mut vec![Block::default(); h.memory()])
    }

    fn key() -> Key {
        Zeroizing::new(core::array::from_fn(|i| i as u8 ^ 0xA5))
    }

    fn holds(disk: &Disk, secret: &[u8]) -> bool {
        disk.data.windows(secret.len()).any(|w| w == secret)
    }

    #[test]
    fn a_password_can_be_set_changed_and_removed() {
        let mut d = disk();
        assert!(Header::load(&mut d).unwrap().is_none());
        Header::new(&key()).store(&mut d).unwrap();
        let open = Header::load(&mut d).unwrap().unwrap();
        assert!(!open.has_password() && holds(&d, &key()[..]));
        assert!(unlock(&open, b"anything") == Some(key()));

        let first = change(&open, Some(b"first"), 1).unwrap();
        first.store(&mut d).unwrap();
        assert!(!holds(&d, &key()[..32]) && !holds(&d, b"first"));
        let first = Header::load(&mut d).unwrap().unwrap();
        assert!(first.has_password() && unlock(&first, b"First").is_none());
        assert!(unlock(&first, b"").is_none() && unlock(&first, b"first") == Some(key()));

        let second = change(&first, Some(b"second"), 2).unwrap();
        assert!(unlock(&second, b"first").is_none() && unlock(&second, b"second") == Some(key()));
        assert!(!change(&second, None, 3).unwrap().has_password());
        assert!(change(&second, Some(b""), 3).is_none());
    }

    #[test]
    fn a_power_cut_while_setting_a_password_leaves_a_usable_header() {
        for writes in 0..2 {
            let mut d = disk();
            let open = Header::new(&key());
            open.store(&mut d).unwrap();
            d.writes = writes;
            let new = change(&open, Some(b"pass"), 1).unwrap();
            assert!(new.store(&mut d).is_err());
            d.writes = usize::MAX;
            let found = Header::load(&mut d).unwrap().unwrap();
            assert_eq!(found.has_password(), writes == 1);
            // Loading also removed the key from the older copy.
            assert_eq!(holds(&d, &key()[..]), writes == 0);
        }
    }

    #[test]
    fn a_damaged_copy_is_repaired_and_two_are_reported() {
        let mut d = disk();
        let header = change(&Header::new(&key()), Some(b"p"), 7).unwrap();
        header.store(&mut d).unwrap();
        d.data[70] ^= 1;
        assert!(Header::load(&mut d).unwrap() == Some(header));
        assert_eq!(d.data[..BLOCK], d.data[BLOCK..2 * BLOCK]);
        d.data[70] ^= 1;
        d.data[BLOCK + 70] ^= 1;
        assert!(Header::load(&mut d).err() == Some(FsError::Corrupt));
    }

    #[test]
    fn files_are_not_readable_on_the_disk() {
        let secret = b"a secret that must not be on the disk";
        let mut fs = Fs::format(Encrypted::new(disk(), &key())).unwrap();
        fs.create("/secret-name").unwrap();
        fs.write("/secret-name", 0, secret).unwrap();
        fs.commit().unwrap();
        let d = fs.into_device().device;
        assert!(d.data[..2 * BLOCK].iter().all(|b| *b == 0));
        assert!(!holds(&d, &secret[..16]) && !holds(&d, b"secret-name") && !holds(&d, b"VAYRAFS"));

        let mut fs = Fs::mount(Encrypted::new(d.clone(), &key())).unwrap();
        let mut back = [0; 100];
        let n = fs.read("/secret-name", 0, &mut back).unwrap();
        assert_eq!(&back[..n], secret);
        let mut other = key();
        other[0] ^= 1;
        assert!(Fs::mount(Encrypted::new(d, &other)).is_err());
    }

    #[test]
    fn who_does_not_know_the_password_cannot_turn_tags_off() {
        let sealed = change(&Header::new(&key()), Some(b"p"), 7).unwrap();
        assert!(sealed.has_tags() && unlock(&sealed, b"p") == Some(key()));
        let mut b = sealed.encode();
        b[8] = 1;
        let sum = crc32(&b[..LEN + 8]).to_le_bytes();
        b[LEN + 8..].copy_from_slice(&sum);
        let changed = Header::decode(&b).unwrap();
        assert!(!changed.has_tags() && unlock(&changed, b"p").is_none());

        // The other way round, with the password: a disk from before there were tags.
        let mut old = Header::new(&key());
        old.tags = false;
        let old = change(&old, Some(b"p"), 8).unwrap();
        assert!(!old.has_tags() && unlock(&old, b"p") == Some(key()));
        let new = change(&old.with_tags(), Some(b"p"), 9).unwrap();
        assert!(new.has_tags() && unlock(&new, b"p") == Some(key()));
        assert!(new.sequence > old.sequence);
    }

    /// The device of an old disk: it has a key, but the filesystem does not use it.
    struct NoTags(Encrypted<Disk>);

    impl BlockDevice for NoTags {
        fn blocks(&self) -> u64 {
            self.0.blocks()
        }
        fn read(&mut self, block: u64, out: &mut [u8]) -> Result<(), FsError> {
            self.0.read(block, out)
        }
        fn write(&mut self, block: u64, data: &[u8]) -> Result<(), FsError> {
            self.0.write(block, data)
        }
        fn flush(&mut self) -> Result<(), FsError> {
            Ok(())
        }
    }

    /// Every block that is used, exchanged for an earlier version of the same place: what
    /// somebody could do who copied the disk before.
    #[test]
    fn older_blocks_put_back_are_noticed() {
        let mut fs = Fs::format(Encrypted::new(disk(), &key())).unwrap();
        let mut versions = Vec::new();
        fs.create("/a").unwrap();
        for i in 0..12u8 {
            fs.write("/a", 0, &vec![i; 5 * BLOCK]).unwrap();
            fs.commit().unwrap();
            versions.push(fs.into_device().device);
            fs = Fs::mount(Encrypted::new(versions[i as usize].clone(), &key())).unwrap();
        }
        let last = versions.pop().unwrap();
        let mut noticed = 0;
        for old in versions {
            // The first two hold the superblocks: an old one there is an old state.
            for block in HEADER_BLOCKS as usize + 2..200 {
                let mut d = last.clone();
                let at = block * BLOCK..(block + 1) * BLOCK;
                if d.data[at.clone()] == old.data[at.clone()] {
                    continue;
                }
                d.data[at.clone()].copy_from_slice(&old.data[at]);
                let mut out = vec![0; 5 * BLOCK];
                let read = Fs::mount(Encrypted::new(d, &key())).and_then(|mut fs| fs.read("/a", 0, &mut out));
                match read {
                    Ok(_) => assert!(out.iter().all(|b| *b == 11)),
                    Err(e) => noticed += (e == FsError::Corrupt) as u32,
                }
            }
        }
        assert!(noticed > 40, "{noticed}");
    }

    #[test]
    fn an_old_encrypted_disk_gets_tags() {
        let mut fs = Fs::format(NoTags(Encrypted::new(disk(), &key()))).unwrap();
        fs.create("/a").unwrap();
        fs.write("/a", 0, &[5; 9000]).unwrap();
        fs.commit().unwrap();
        let mut fs = Fs::mount(fs.into_device().0).unwrap();
        assert!(!fs.is_protected());
        fs.protect().unwrap();
        let mut fs = Fs::mount(fs.into_device()).unwrap();
        let mut out = [0; 9000];
        assert!(fs.is_protected() && fs.read("/a", 0, &mut out) == Ok(9000) && out == [5; 9000]);
    }

    /// IEEE 1619-2007, vector 10 (AES-256, sector 0xff).
    #[test]
    fn matches_the_standard() {
        let hex = |s: &str| -> Vec<u8> {
            (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
        };
        let key = hex("27182818284590452353602874713526624977572470936999595749669676273141592653589793238462643383279502884197169399375105820974944592");
        let (a, b) = key.split_at(32);
        let cipher = Xts128::new(Aes256::new(a.into()), Aes256::new(b.into()));
        let mut data: Vec<u8> = (0..512).map(|i| i as u8).collect();
        cipher.encrypt_area(&mut data, 512, 0xff, get_tweak_default);
        assert_eq!(data[..16], hex("1c3b3a102f770386e4836c99e370cf9b")[..]);
    }
}
