//! Files in archives that are protected with a password. The algorithms come from others.

use alloc::boxed::Box;
use alloc::vec::Vec;

use aes::cipher::generic_array::GenericArray;
use aes::cipher::{BlockDecrypt, BlockEncrypt, KeyInit};
use aes::{Aes128, Aes192, Aes256};
use hmac::{Hmac, Mac};
use sha1::Sha1;
use sha2::{Digest, Sha256};

use crate::{number, read_part, Plain, Result, Stream, DAMAGED, WRONG_PASSWORD};
use new_os_hal::crc;

// --- The old way of zip ---

/// It is weak, but still what most programs make.
pub struct ZipOld {
    keys: [u32; 3],
}

impl ZipOld {
    const HEAD: usize = 12;

    /// `check`: what the last byte before the content has to be.
    pub fn open(from: &mut Plain, password: &str, check: u8) -> Result<Self> {
        let mut own = Self { keys: [0x1234_5678, 0x2345_6789, 0x3456_7890] };
        password.bytes().for_each(|b| own.update(b));
        if from.end - from.at < Self::HEAD as u64 {
            return Err(DAMAGED.into());
        }
        let mut head = read_part(from.source, from.at, Self::HEAD)?;
        from.at += Self::HEAD as u64;
        own.decrypt(&mut head);
        if head[Self::HEAD - 1] == check { Ok(own) } else { Err(WRONG_PASSWORD.into()) }
    }

    pub fn of<S>(self, from: S) -> Old<S> {
        Old { from, own: self }
    }

    fn update(&mut self, byte: u8) {
        let step = |sum: u32, byte: u8| !crc::extend(!sum, &[byte]);
        let [a, b, c] = &mut self.keys;
        *a = step(*a, byte);
        *b = b.wrapping_add(*a & 0xFF).wrapping_mul(134_775_813).wrapping_add(1);
        *c = step(*c, (*b >> 24) as u8);
    }

    fn decrypt(&mut self, data: &mut [u8]) {
        for byte in data {
            let n = self.keys[2] as u16 | 2;
            *byte ^= (n.wrapping_mul(n ^ 1) >> 8) as u8;
            self.update(*byte);
        }
    }
}

pub struct Old<S> {
    from: S,
    own: ZipOld,
}

impl<S: Stream> Stream for Old<S> {
    fn next(&mut self) -> Result<Option<Vec<u8>>> {
        let mut part = self.from.next()?;
        if let Some(part) = &mut part {
            self.own.decrypt(part);
        }
        Ok(part)
    }
}

// --- The way of WinZip, which 7-Zip and others also use ---

pub struct ZipAes {
    /// How it is packed.
    pub method: u64,
    /// The usual sum is left out, because it tells something about the content.
    pub has_no_sum: bool,
    key_len: usize,
}

enum Key {
    Short(Aes128),
    Middle(Aes192),
    Long(Aes256),
}

const BLOCK: usize = 16;
const MAC: u64 = 10;

impl ZipAes {
    /// Looks in the additional fields of a file.
    pub fn find(mut extra: &[u8]) -> Option<Self> {
        while extra.len() >= 4 {
            let (id, len) = (number(extra, 0, 2), number(extra, 2, 2) as usize);
            let field = extra.get(4..4 + len)?;
            if let (0x9901, &[version @ 1..=2, 0, b'A', b'E', strength @ 1..=3, a, b, ..]) = (id, field) {
                let method = u16::from_le_bytes([a, b]) as u64;
                return Some(Self { method, has_no_sum: version == 2, key_len: 8 + 8 * strength as usize });
            }
            extra = &extra[4 + len..];
        }
        None
    }

    pub fn open<'a>(&self, mut from: Plain<'a>, password: &str) -> Result<Aes<'a>> {
        let salt_len = self.key_len / 2;
        let head = salt_len as u64 + 2;
        if from.end - from.at < head + MAC {
            return Err(DAMAGED.into());
        }
        let salt = read_part(from.source, from.at, head as usize)?;
        let (salt, check) = salt.split_at(salt_len);
        from.at += head;
        from.end -= MAC;
        let mut keys = [0; 2 * 32 + 2];
        let keys = &mut keys[..2 * self.key_len + 2];
        pbkdf2::pbkdf2_hmac::<Sha1>(password.as_bytes(), salt, 1000, keys);
        let (key, rest) = keys.split_at(self.key_len);
        let (mac, own_check) = rest.split_at(self.key_len);
        if check != own_check {
            return Err(WRONG_PASSWORD.into());
        }
        let key = match self.key_len {
            16 => Key::Short(Aes128::new(GenericArray::from_slice(key))),
            24 => Key::Middle(Aes192::new(GenericArray::from_slice(key))),
            _ => Key::Long(Aes256::new(GenericArray::from_slice(key))),
        };
        let mac = <Hmac<Sha1> as Mac>::new_from_slice(mac).map_err(|_| DAMAGED)?;
        Ok(Aes { from, key: Box::new(key), mac: Some(mac), at: 0, block: [0; BLOCK] })
    }
}

pub struct Aes<'a> {
    from: Plain<'a>,
    key: Box<Key>,
    /// Taken once it is checked.
    mac: Option<Hmac<Sha1>>,
    at: u128,
    block: [u8; BLOCK],
}

impl Stream for Aes<'_> {
    fn next(&mut self) -> Result<Option<Vec<u8>>> {
        let Some(mut part) = self.from.next()? else {
            let Some(mac) = self.mac.take() else { return Ok(None) };
            let right = read_part(self.from.source, self.from.end, MAC as usize)?;
            // Nobody waits for the answer to guess it, so it may take as long as it does.
            let own = mac.finalize().into_bytes();
            return if own[..MAC as usize] == right { Ok(None) } else { Err(DAMAGED.into()) };
        };
        if let Some(mac) = &mut self.mac {
            mac.update(&part);
        }
        for byte in &mut part {
            let i = (self.at % BLOCK as u128) as usize;
            if i == 0 {
                let mut block = GenericArray::from((self.at / BLOCK as u128 + 1).to_le_bytes());
                match &*self.key {
                    Key::Short(k) => k.encrypt_block(&mut block),
                    Key::Middle(k) => k.encrypt_block(&mut block),
                    Key::Long(k) => k.encrypt_block(&mut block),
                }
                self.block = block.into();
            }
            *byte ^= self.block[i];
            self.at += 1;
        }
        Ok(Some(part))
    }
}

// --- 7z ---

/// What a 7z file says about how the key is made.
#[derive(Clone, PartialEq)]
pub struct SevenKey {
    rounds: u32,
    salt: Vec<u8>,
    pub start: [u8; BLOCK],
}

impl SevenKey {
    /// More than this would take minutes; 7-Zip uses 19.
    const MOST: u32 = 24;

    pub fn parse(info: &[u8]) -> Result<Self> {
        let first = *info.first().ok_or(DAMAGED)?;
        let mut own = Self { rounds: (first & 0x3F) as u32, salt: Vec::new(), start: [0; BLOCK] };
        if first & 0xC0 != 0 {
            let second = *info.get(1).ok_or(DAMAGED)?;
            let salt = 2 + (first >> 7) as usize + (second >> 4) as usize;
            let start = salt + (first >> 6 & 1) as usize + (second & 15) as usize;
            own.salt = info.get(2..salt).ok_or(DAMAGED)?.to_vec();
            let from = info.get(salt..start).ok_or(DAMAGED)?;
            own.start[..from.len()].copy_from_slice(from);
        }
        if own.rounds > Self::MOST {
            return Err("the password of this archive is made in a way that is not supported".into());
        }
        Ok(own)
    }

    pub fn work(&self) -> u64 {
        1 << self.rounds
    }

    /// Takes a while, on purpose.
    pub fn key(&self, password: &str) -> [u8; 32] {
        let mut once = self.salt.clone();
        once.extend(password.encode_utf16().flat_map(u16::to_le_bytes));
        let end = once.len();
        once.extend([0; 8]);
        let mut hash = Sha256::new();
        for i in 0..self.work() {
            once[end..].copy_from_slice(&i.to_le_bytes());
            hash.update(&once);
        }
        hash.finalize().into()
    }

    /// Whether both make the same key from a password.
    pub fn is_like(&self, other: &Self) -> bool {
        self.rounds == other.rounds && self.salt == other.salt
    }
}

/// Decrypts whole blocks, each of which depends on the one before.
pub struct Chain {
    key: Aes256,
    before: [u8; BLOCK],
}

impl Chain {
    pub fn new(key: &[u8; 32], start: [u8; BLOCK]) -> Self {
        Self { key: Aes256::new(GenericArray::from_slice(key)), before: start }
    }

    pub fn decrypt(&mut self, data: &mut [u8]) {
        for block in data.chunks_exact_mut(BLOCK) {
            let own: [u8; BLOCK] = core::array::from_fn(|i| block[i]);
            self.key.decrypt_block(GenericArray::from_mut_slice(block));
            block.iter_mut().zip(self.before).for_each(|(b, k)| *b ^= k);
            self.before = own;
        }
    }
}
