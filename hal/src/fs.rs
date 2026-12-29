//! VayraFS: a crash-safe copy-on-write filesystem (`no_std` + `alloc`, host-testable).
//!
//! # Layout (4 KiB blocks)
//! - Blocks 0 and 1 hold two superblocks, written alternately.
//! - The superblock points to the inode table; an inode points to its file's blocks.
//!   Both use the same tree: `height` levels of index blocks with 256 pointers each.
//! - Every pointer carries a tag of the block it points to, and the superblock one of itself.
//!   If the device has a secret key ([`BlockDevice::tag`]), nobody without it can make these
//!   tags: whatever is changed on the disk is noticed. Else they are a CRC-32, which only
//!   finds damage. Only putting back an *older* state of the whole disk is never noticed.
//!
//! # Crash safety
//! A block in use on disk is never overwritten. Changes go to free blocks and stay in
//! memory until [`Fs::commit`], which writes them, flushes, then writes the *older*
//! superblock and flushes again. After a power cut the disk therefore shows either all
//! of a commit or none of it.
//!
//! Free space is not stored; mounting walks the index blocks to find it.

use alloc::boxed::Box;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use crate::crc::crc32;

pub const BLOCK: usize = 4096;
pub const MAX_NAME: usize = 123;
/// Largest single device write the filesystem issues, in blocks.
pub const MAX_RUN: usize = 16;

/// With checksums, and with tags that need the key.
const MAGIC: [u8; 8] = *b"VAYRAFS1";
const MAGIC_TAGS: [u8; 8] = *b"VAYRAFS2";
const PTR_LEN: usize = 16;
const PTRS: usize = BLOCK / PTR_LEN;
const NODE_LEN: usize = 64;
const DIRENT_LEN: usize = 128;
const ROOT: u32 = 1;
const MAX_HEIGHT: u8 = 5;
const MAX_FILE: u64 = 1 << 40;
/// More than any single operation can allocate.
const OP_BLOCKS: u64 = 40;
/// Kept free so files can still be deleted when the disk is full.
const DELETE_RESERVE: u64 = 24;
const MIN_BLOCKS: u64 = 128;
const MAX_DIRTY: usize = 512;
const CACHE_BLOCKS: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum FsError {
    NotFound = 1,
    Exists = 2,
    NotADirectory = 3,
    IsADirectory = 4,
    NotEmpty = 5,
    InvalidName = 6,
    NoSpace = 7,
    TooBig = 8,
    /// The disk failed to read or write.
    Io = 9,
    /// A checksum or structure check failed.
    Corrupt = 10,
    /// Mount: the disk is blank and may be formatted.
    Blank = 11,
    /// Mount: the disk holds something else and must not be touched.
    Foreign = 12,
    /// The program was not given access to this.
    Denied = 13,
    /// The disk is encrypted and the password was not entered yet.
    Locked = 14,
    /// There is too little memory for this at the moment.
    NoMemory = 15,
}

impl FsError {
    pub fn from_code(code: u8) -> Self {
        use FsError::*;
        [
            NotFound, Exists, NotADirectory, IsADirectory, NotEmpty, InvalidName, NoSpace, TooBig,
            Io, Corrupt, Blank, Foreign, Denied, Locked, NoMemory,
        ]
        .into_iter()
        .find(|e| *e as u8 == code)
        .unwrap_or(Io)
    }
}

type Result<T> = core::result::Result<T, FsError>;

/// Length of a [`Tag`]: 80 bits, and only the running system can try whether one is right.
pub const TAG: usize = 10;
pub type Tag = [u8; TAG];

/// What a tag is for, so that one kind of block never passes for the other.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Tagged {
    Block = 0,
    Super = 1,
}

/// A disk addressed in [`BLOCK`]-sized units. Slices are whole multiples of a block.
pub trait BlockDevice {
    fn blocks(&self) -> u64;
    fn read(&mut self, block: u64, out: &mut [u8]) -> Result<()>;
    fn write(&mut self, block: u64, data: &[u8]) -> Result<()>;
    /// Returns once every earlier write is on stable storage.
    fn flush(&mut self) -> Result<()>;
    /// A tag that only who has the key of this device can make. `None`: there is no key.
    fn tag(&self, _what: Tagged, _data: &[u8]) -> Option<Tag> {
        None
    }
}

/// The tag of filesystems without a key. In a pointer it looks as it always did.
fn checksum(data: &[u8]) -> Tag {
    let mut tag = [0; TAG];
    tag[2..6].copy_from_slice(&crc32(data).to_le_bytes());
    tag
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    File,
    Dir,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stat {
    pub kind: Kind,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub stat: Stat,
    /// Pass to [`Fs::list`] to continue after this entry.
    pub next: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Usage {
    pub total_blocks: u64,
    pub free_blocks: u64,
    pub files: u64,
    pub dirs: u64,
}

/// `block == 0` means a hole: reads as zeros.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct Ptr {
    /// 48 bits on the disk.
    block: u64,
    tag: Tag,
}

impl Ptr {
    fn decode(b: &[u8]) -> Self {
        Self {
            block: u64::from_le_bytes(b[..8].try_into().unwrap()) & ((1 << 48) - 1),
            tag: b[6..PTR_LEN].try_into().unwrap(),
        }
    }

    fn encode(self, b: &mut [u8]) {
        b[..8].copy_from_slice(&self.block.to_le_bytes());
        b[6..PTR_LEN].copy_from_slice(&self.tag);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct Node {
    /// 0 = free, 1 = file, 2 = directory
    kind: u8,
    height: u8,
    size: u64,
    root: Ptr,
}

impl Node {
    fn decode(b: &[u8]) -> Self {
        Self {
            kind: b[0],
            height: b[1],
            size: u64::from_le_bytes(b[8..16].try_into().unwrap()),
            root: Ptr::decode(&b[16..32]),
        }
    }

    fn encode(self) -> [u8; NODE_LEN] {
        let mut b = [0; NODE_LEN];
        b[0] = self.kind;
        b[1] = self.height;
        b[8..16].copy_from_slice(&self.size.to_le_bytes());
        self.root.encode(&mut b[16..32]);
        b
    }

    fn stat(self) -> Result<Stat> {
        let kind = match self.kind {
            1 => Kind::File,
            2 => Kind::Dir,
            _ => return Err(FsError::Corrupt),
        };
        Ok(Stat {
            kind,
            size: self.size,
        })
    }

    fn is_dir(self) -> bool {
        self.kind == 2
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Super {
    generation: u64,
    total: u64,
    /// The inode table, stored like a file.
    table: Node,
}

impl Super {
    fn encode(&self, device: &impl BlockDevice, tags: bool) -> Vec<u8> {
        let mut b = vec![0; BLOCK];
        b[..8].copy_from_slice(if tags { &MAGIC_TAGS } else { &MAGIC });
        b[8..16].copy_from_slice(&self.generation.to_le_bytes());
        b[16..24].copy_from_slice(&self.total.to_le_bytes());
        b[64..64 + NODE_LEN].copy_from_slice(&self.table.encode());
        if tags {
            let tag = device.tag(Tagged::Super, &b[..BLOCK - TAG]).expect("has a key");
            b[BLOCK - TAG..].copy_from_slice(&tag);
        } else {
            let crc = crc32(&b[..BLOCK - 4]);
            b[BLOCK - 4..].copy_from_slice(&crc.to_le_bytes());
        }
        b
    }

    /// Also tells whether this filesystem has tags that need the key.
    fn decode(b: &[u8], device: &impl BlockDevice) -> Option<(Self, bool)> {
        let tags = b[..8] == MAGIC_TAGS;
        let right = match tags {
            true => device.tag(Tagged::Super, &b[..BLOCK - TAG]).is_some_and(|t| b[BLOCK - TAG..] == t),
            false => b[..8] == MAGIC && b[BLOCK - 4..] == crc32(&b[..BLOCK - 4]).to_le_bytes(),
        };
        right.then(|| {
            let found = Self {
                generation: u64::from_le_bytes(b[8..16].try_into().unwrap()),
                total: u64::from_le_bytes(b[16..24].try_into().unwrap()),
                table: Node::decode(&b[64..64 + NODE_LEN]),
            };
            (found, tags)
        })
    }
}

type Data = Box<[u8]>;

struct Bitmap {
    words: Vec<u64>,
    total: u64,
    used: u64,
    next: u64,
}

impl Bitmap {
    fn new(total: u64) -> Self {
        Self {
            words: vec![0; total.div_ceil(64) as usize],
            total,
            used: 0,
            next: 0,
        }
    }

    /// `false` if the block was already taken or does not exist.
    fn take(&mut self, block: u64) -> bool {
        if block >= self.total {
            return false;
        }
        let (w, bit) = ((block / 64) as usize, 1 << (block % 64));
        if self.words[w] & bit != 0 {
            return false;
        }
        self.words[w] |= bit;
        self.used += 1;
        true
    }

    fn give(&mut self, block: u64) {
        self.words[(block / 64) as usize] &= !(1 << (block % 64));
        self.used -= 1;
    }

    fn alloc(&mut self) -> Option<u64> {
        for step in 0..=self.words.len() {
            let w = ((self.next / 64) as usize + step) % self.words.len();
            // In the first word, prefer blocks after the last one, to keep runs together.
            let skip = if step == 0 { (1u64 << (self.next % 64)) - 1 } else { 0 };
            let free = !(self.words[w] | skip);
            if free != 0 {
                let block = w as u64 * 64 + free.trailing_zeros() as u64;
                if self.take(block) {
                    self.next = block;
                    return Some(block);
                }
            }
        }
        None
    }
}

pub struct Fs<D> {
    device: D,
    /// Tags need the key of the device; else they are checksums.
    tags: bool,
    /// State being built; becomes durable with the next commit.
    working: Super,
    committed: Super,
    map: Bitmap,
    /// New blocks not yet on disk. Exactly the blocks allocated since the last commit.
    dirty: BTreeMap<u64, Data>,
    /// Blocks the last commit still uses but `working` does not.
    freed: Vec<u64>,
    changed_nodes: BTreeSet<u32>,
    cache: BTreeMap<u64, (u64, Data)>,
    clock: u64,
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_NAME
        && name != "."
        && name != ".."
        && !name.bytes().any(|b| b == b'/' || b < 0x20 || b == 0x7F)
}

impl<D: BlockDevice> Fs<D> {
    /// Erases the device and creates an empty filesystem.
    pub fn format(mut device: D) -> Result<Self> {
        let total = device.blocks();
        if total < MIN_BLOCKS {
            return Err(FsError::NoSpace);
        }
        // Remove both old superblocks first, so an interrupted format is not mistaken
        // for the previous contents.
        device.write(0, &[0; BLOCK])?;
        device.write(1, &[0; BLOCK])?;
        device.flush()?;
        let empty = Super {
            generation: 0,
            total,
            table: Node {
                kind: 1,
                ..Node::default()
            },
        };
        let tags = device.tag(Tagged::Block, &[]).is_some();
        let mut fs = Self::with(device, empty, tags);
        fs.map.take(0);
        fs.map.take(1);
        fs.put_node(
            ROOT,
            Node {
                kind: 2,
                ..Node::default()
            },
        )?;
        fs.commit()?;
        Ok(fs)
    }

    /// Opens an existing filesystem and checks its structure.
    pub fn mount(mut device: D) -> Result<Self> {
        if device.blocks() < MIN_BLOCKS {
            return Err(FsError::Foreign);
        }
        let mut head = vec![0; 2 * BLOCK];
        device.read(0, &mut head)?;
        let best = head
            .chunks(BLOCK)
            .filter_map(|b| Super::decode(b, &device))
            .max_by_key(|s| s.0.generation);
        let Some((sb, tags)) = best else {
            return Err(if head.iter().all(|b| *b == 0) {
                FsError::Blank
            } else if head.chunks(BLOCK).any(|b| b[..8] == MAGIC || b[..8] == MAGIC_TAGS) {
                FsError::Corrupt
            } else {
                FsError::Foreign
            });
        };
        if sb.total < MIN_BLOCKS || sb.total > device.blocks() {
            return Err(FsError::Corrupt);
        }
        let mut fs = Self::with(device, sb, tags);
        fs.scan(false)?;
        Ok(fs)
    }

    fn with(device: D, sb: Super, tags: bool) -> Self {
        Self {
            device,
            tags,
            working: sb,
            committed: sb,
            map: Bitmap::new(sb.total),
            dirty: BTreeMap::new(),
            freed: Vec::new(),
            changed_nodes: BTreeSet::new(),
            cache: BTreeMap::new(),
            clock: 0,
        }
    }

    pub fn into_device(self) -> D {
        self.device
    }

    /// Whether changes on the disk by others are noticed.
    pub fn is_protected(&self) -> bool {
        self.tags
    }

    /// Gives a filesystem from before there were tags its tags, all at once: a power cut
    /// leaves the old state or the new one. Reads the whole disk, so it takes a while.
    /// What is damaged in files stays unreadable, and does not keep the rest from getting
    /// tags. If there is too little space, the filesystem can be used as before.
    pub fn protect(&mut self) -> Result<()> {
        if self.tags || self.device.tag(Tagged::Block, &[]).is_none() {
            return Ok(());
        }
        self.commit()?;
        let mut taken = Vec::new();
        let table = self.committed.table;
        let root = match self.with_tags(table.root, table.height, true, &mut taken) {
            Ok(root) => root,
            Err(e) => {
                taken.into_iter().for_each(|block| self.map.give(block));
                return Err(e);
            }
        };
        self.device.flush()?;
        self.tags = true;
        self.working.table.root = root;
        // Both, so that no superblock leads to the old blocks when they are used again.
        for _ in 0..2 {
            self.working.generation += 1;
            self.store_super()?;
        }
        self.cache.clear();
        self.map = Bitmap::new(self.working.total);
        self.scan(false)
    }

    /// Writes new index blocks with tags for everything below `ptr`. Files stay in place.
    /// `nodes`: the lowest blocks are those of the inode table, which has pointers too.
    fn with_tags(&mut self, ptr: Ptr, height: u8, nodes: bool, taken: &mut Vec<u64>) -> Result<Ptr> {
        if ptr.block == 0 {
            return Ok(ptr);
        }
        let mut data: Data = match self.block(ptr) {
            Err(FsError::Corrupt) if height == 0 && !nodes => {
                // A tag that is not the right one.
                let mut data = vec![0; BLOCK];
                self.device.read(ptr.block, &mut data)?;
                let tag = self.device.tag(Tagged::Block, &data).ok_or(FsError::Corrupt)?;
                return Ok(Ptr { tag: tag.map(|b| !b), ..ptr });
            }
            data => data?.into(),
        };
        let mut block = ptr.block;
        if height > 0 || nodes {
            if height > 0 {
                for b in data.chunks_mut(PTR_LEN) {
                    self.with_tags(Ptr::decode(b), height - 1, nodes, taken)?.encode(b);
                }
            } else {
                for b in data.chunks_mut(NODE_LEN) {
                    let node = Node::decode(b);
                    self.with_tags(node.root, node.height, false, taken)?.encode(&mut b[16..32]);
                }
            }
            block = self.map.alloc().ok_or(FsError::NoSpace)?;
            taken.push(block);
            // It may have held something else.
            self.cache.remove(&block);
            self.device.write(block, &data)?;
        }
        let tag = self.device.tag(Tagged::Block, &data).ok_or(FsError::Corrupt)?;
        Ok(Ptr { block, tag })
    }

    fn tag(&self, data: &[u8]) -> Tag {
        match self.tags {
            true => self.device.tag(Tagged::Block, data).expect("has a key"),
            false => checksum(data),
        }
    }

    /// Makes `working` what counts on the disk.
    fn store_super(&mut self) -> Result<()> {
        let slot = self.working.generation % 2;
        let data = self.working.encode(&self.device, self.tags);
        self.device.write(slot, &data)?;
        self.device.flush()?;
        self.committed = self.working;
        Ok(())
    }

    /// Counts the commits.
    pub fn generation(&self) -> u64 {
        self.committed.generation
    }

    pub fn has_changes(&self) -> bool {
        !self.dirty.is_empty() || !self.freed.is_empty()
    }

    // ---- blocks ----------------------------------------------------------------

    /// The contents of a block, verified against `ptr.tag` if it came from disk.
    fn block(&mut self, ptr: Ptr) -> Result<&[u8]> {
        if self.dirty.contains_key(&ptr.block) {
            return Ok(&self.dirty[&ptr.block]);
        }
        self.clock += 1;
        if !self.cache.contains_key(&ptr.block) {
            if ptr.block < 2 || ptr.block >= self.working.total {
                return Err(FsError::Corrupt);
            }
            let mut data = vec![0; BLOCK].into_boxed_slice();
            self.device.read(ptr.block, &mut data)?;
            if self.tag(&data) != ptr.tag {
                return Err(FsError::Corrupt);
            }
            self.remember(ptr.block, data);
        }
        let entry = self.cache.get_mut(&ptr.block).expect("just cached");
        entry.0 = self.clock;
        Ok(&entry.1)
    }

    fn remember(&mut self, block: u64, data: Data) {
        if self.cache.len() >= CACHE_BLOCKS {
            // Drop the older half in one go, so this stays cheap on average.
            let mut ages: Vec<u64> = self.cache.values().map(|(age, _)| *age).collect();
            ages.sort_unstable();
            let limit = ages[ages.len() / 2];
            self.cache.retain(|_, (age, _)| *age > limit);
        }
        self.cache.insert(block, (self.clock, data));
    }

    fn alloc(&mut self, data: Data) -> Result<Ptr> {
        let block = self.map.alloc().ok_or(FsError::NoSpace)?;
        self.cache.remove(&block);
        self.dirty.insert(block, data);
        // The tag is filled in by `seal` when the block is final.
        Ok(Ptr { block, tag: [0; TAG] })
    }

    fn free(&mut self, block: u64) {
        if self.dirty.remove(&block).is_some() {
            self.map.give(block);
        } else {
            self.cache.remove(&block);
            self.freed.push(block);
        }
    }

    /// Returns a pointer to a version of the block that may be changed in memory.
    fn writable(&mut self, ptr: Ptr) -> Result<Ptr> {
        if ptr.block == 0 {
            return self.alloc(vec![0; BLOCK].into_boxed_slice());
        }
        if self.dirty.contains_key(&ptr.block) {
            return Ok(ptr);
        }
        let copy: Data = self.block(ptr)?.into();
        let new = self.alloc(copy)?;
        self.free(ptr.block);
        Ok(new)
    }

    fn child(&mut self, index_block: Ptr, slot: usize) -> Result<Ptr> {
        Ok(Ptr::decode(&self.block(index_block)?[slot * PTR_LEN..]))
    }

    fn set_child(&mut self, index_block: Ptr, slot: usize, child: Ptr) {
        let data = self.dirty.get_mut(&index_block.block).expect("writable");
        child.encode(&mut data[slot * PTR_LEN..][..PTR_LEN]);
    }

    // ---- block trees -----------------------------------------------------------

    fn slot(index: u64, height: u8) -> usize {
        (index >> (8 * (height as u32 - 1))) as usize % PTRS
    }

    fn find(&mut self, node: &Node, index: u64) -> Result<Ptr> {
        if index >> (8 * node.height as u32) != 0 {
            return Ok(Ptr::default());
        }
        let mut ptr = node.root;
        for height in (1..=node.height).rev() {
            if ptr.block == 0 {
                break;
            }
            ptr = self.child(ptr, Self::slot(index, height))?;
        }
        Ok(ptr)
    }

    /// Makes block `index` of the file writable and returns its number.
    fn prepare(&mut self, node: &mut Node, index: u64) -> Result<u64> {
        while index >> (8 * node.height as u32) != 0 {
            if node.root.block != 0 {
                let mut data = vec![0; BLOCK].into_boxed_slice();
                node.root.encode(&mut data[..PTR_LEN]);
                node.root = self.alloc(data)?;
            }
            node.height += 1;
        }
        let (root, leaf) = self.prepare_below(node.root, node.height, index)?;
        node.root = root;
        Ok(leaf)
    }

    fn prepare_below(&mut self, ptr: Ptr, height: u8, index: u64) -> Result<(Ptr, u64)> {
        let ptr = self.writable(ptr)?;
        if height == 0 {
            return Ok((ptr, ptr.block));
        }
        let slot = Self::slot(index, height);
        let child = self.child(ptr, slot)?;
        let (child, leaf) = self.prepare_below(child, height - 1, index)?;
        self.set_child(ptr, slot, child);
        Ok((ptr, leaf))
    }

    fn free_tree(&mut self, ptr: Ptr, height: u8) -> Result<()> {
        if ptr.block == 0 {
            return Ok(());
        }
        if height > 0 {
            for slot in 0..PTRS {
                let child = self.child(ptr, slot)?;
                self.free_tree(child, height - 1)?;
            }
        }
        self.free(ptr.block);
        Ok(())
    }

    /// Fills in the tags below `ptr`, children first.
    fn seal(&mut self, ptr: Ptr, height: u8) -> Result<Ptr> {
        if !self.dirty.contains_key(&ptr.block) {
            return Ok(ptr);
        }
        if height > 0 {
            for slot in 0..PTRS {
                let child = self.child(ptr, slot)?;
                if self.dirty.contains_key(&child.block) {
                    let sealed = self.seal(child, height - 1)?;
                    self.set_child(ptr, slot, sealed);
                }
            }
        }
        Ok(Ptr {
            block: ptr.block,
            tag: self.tag(&self.dirty[&ptr.block]),
        })
    }

    fn read_node(&mut self, node: &Node, offset: u64, out: &mut [u8]) -> Result<usize> {
        let len = (out.len() as u64).min(node.size.saturating_sub(offset)) as usize;
        let mut done = 0;
        while done < len {
            let at = offset + done as u64;
            let within = at as usize % BLOCK;
            let n = (BLOCK - within).min(len - done);
            let ptr = self.find(node, at / BLOCK as u64)?;
            let piece = &mut out[done..done + n];
            if ptr.block == 0 {
                piece.fill(0);
            } else {
                piece.copy_from_slice(&self.block(ptr)?[within..within + n]);
            }
            done += n;
        }
        Ok(len)
    }

    /// Writes data that lies within one block.
    fn write_piece(&mut self, node: &mut Node, offset: u64, data: &[u8]) -> Result<()> {
        let within = offset as usize % BLOCK;
        debug_assert!(within + data.len() <= BLOCK);
        let block = self.prepare(node, offset / BLOCK as u64)?;
        let target = self.dirty.get_mut(&block).expect("prepared");
        target[within..within + data.len()].copy_from_slice(data);
        node.size = node.size.max(offset + data.len() as u64);
        Ok(())
    }

    // ---- inodes ----------------------------------------------------------------

    fn node_count(&self) -> u32 {
        (self.working.table.size / NODE_LEN as u64) as u32
    }

    fn node(&mut self, ino: u32) -> Result<Node> {
        let mut raw = [0; NODE_LEN];
        let table = self.working.table;
        if ino == 0 || self.read_node(&table, ino as u64 * NODE_LEN as u64, &mut raw)? < NODE_LEN {
            return Err(FsError::Corrupt);
        }
        Ok(Node::decode(&raw))
    }

    fn put_node(&mut self, ino: u32, node: Node) -> Result<()> {
        let mut table = self.working.table;
        self.write_piece(&mut table, ino as u64 * NODE_LEN as u64, &node.encode())?;
        self.working.table = table;
        self.changed_nodes.insert(ino);
        Ok(())
    }

    fn new_node(&mut self, kind: Kind) -> Result<u32> {
        let mut ino = self.node_count();
        for i in ROOT + 1..self.node_count() {
            if self.node(i)?.kind == 0 {
                ino = i;
                break;
            }
        }
        let kind = if kind == Kind::Dir { 2 } else { 1 };
        self.put_node(
            ino,
            Node {
                kind,
                ..Node::default()
            },
        )?;
        Ok(ino)
    }

    // ---- directories -----------------------------------------------------------

    fn dirent(&mut self, dir: &Node, slot: u64) -> Result<Option<(u32, String)>> {
        let mut raw = [0; DIRENT_LEN];
        if self.read_node(dir, slot * DIRENT_LEN as u64, &mut raw)? < DIRENT_LEN {
            return Err(FsError::Corrupt);
        }
        let ino = u32::from_le_bytes(raw[..4].try_into().unwrap());
        if ino == 0 {
            return Ok(None);
        }
        let name = raw
            .get(5..5 + raw[4] as usize)
            .and_then(|n| core::str::from_utf8(n).ok())
            .filter(|n| valid_name(n))
            .ok_or(FsError::Corrupt)?;
        Ok(Some((ino, String::from(name))))
    }

    fn slots(dir: &Node) -> u64 {
        dir.size / DIRENT_LEN as u64
    }

    fn lookup(&mut self, dir: u32, name: &str) -> Result<Option<(u64, u32)>> {
        let node = self.node(dir)?;
        if !node.is_dir() {
            return Err(FsError::NotADirectory);
        }
        for slot in 0..Self::slots(&node) {
            if let Some((ino, n)) = self.dirent(&node, slot)? {
                if n == name {
                    return Ok(Some((slot, ino)));
                }
            }
        }
        Ok(None)
    }

    /// Sets a directory slot; `None` picks a free one, `ino == 0` clears it.
    fn set_dirent(&mut self, dir: u32, slot: Option<u64>, ino: u32, name: &str) -> Result<()> {
        let mut node = self.node(dir)?;
        let slot = match slot {
            Some(s) => s,
            None => {
                let mut free = Self::slots(&node);
                for s in 0..free {
                    if self.dirent(&node, s)?.is_none() {
                        free = s;
                        break;
                    }
                }
                free
            }
        };
        let mut raw = [0; DIRENT_LEN];
        if ino != 0 {
            raw[..4].copy_from_slice(&ino.to_le_bytes());
            raw[4] = name.len() as u8;
            raw[5..5 + name.len()].copy_from_slice(name.as_bytes());
        }
        self.write_piece(&mut node, slot * DIRENT_LEN as u64, &raw)?;
        self.put_node(dir, node)
    }

    fn is_empty(&mut self, dir: &Node) -> Result<bool> {
        for slot in 0..Self::slots(dir) {
            if self.dirent(dir, slot)?.is_some() {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn parts(path: &str) -> Result<Vec<&str>> {
        if !path.starts_with('/') {
            return Err(FsError::InvalidName);
        }
        let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
        if parts.iter().all(|p| valid_name(p)) {
            Ok(parts)
        } else {
            Err(FsError::InvalidName)
        }
    }

    /// Inodes from the root to `parts`, inclusive.
    fn walk(&mut self, parts: &[&str]) -> Result<Vec<u32>> {
        let mut chain = vec![ROOT];
        for part in parts {
            let dir = chain[chain.len() - 1];
            chain.push(self.lookup(dir, part)?.ok_or(FsError::NotFound)?.1);
        }
        Ok(chain)
    }

    fn resolve(&mut self, path: &str) -> Result<u32> {
        let chain = self.walk(&Self::parts(path)?)?;
        Ok(chain[chain.len() - 1])
    }

    // ---- operations ------------------------------------------------------------

    fn free_blocks(&self) -> u64 {
        self.map.total - self.map.used
    }

    /// Runs one all-or-nothing change.
    fn change<T>(&mut self, reserve: u64, f: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        let needed = OP_BLOCKS + reserve;
        if self.dirty.len() >= MAX_DIRTY || (self.free_blocks() < needed && self.has_changes()) {
            self.commit()?;
        }
        if self.free_blocks() < needed {
            return Err(FsError::NoSpace);
        }
        let result = f(self);
        if let Err(FsError::Io | FsError::Corrupt | FsError::NoSpace) = result {
            // The change may be half done in memory, so return to the last commit.
            // Other errors are detected before anything is modified.
            self.discard();
        }
        result
    }

    fn discard(&mut self) {
        for block in core::mem::take(&mut self.dirty).into_keys() {
            self.map.give(block);
        }
        self.freed.clear();
        self.changed_nodes.clear();
        self.working = self.committed;
    }

    /// Makes every change so far durable, atomically.
    pub fn commit(&mut self) -> Result<()> {
        if !self.has_changes() {
            return Ok(());
        }
        for ino in core::mem::take(&mut self.changed_nodes) {
            let mut node = self.node(ino)?;
            let sealed = self.seal(node.root, node.height)?;
            if sealed != node.root {
                node.root = sealed;
                self.put_node(ino, node)?;
            }
        }
        self.changed_nodes.clear();
        let table = self.working.table;
        self.working.table.root = self.seal(table.root, table.height)?;
        self.working.generation = self.committed.generation + 1;

        let mut run: Vec<u8> = Vec::with_capacity(MAX_RUN * BLOCK);
        let mut start = 0;
        for (&block, data) in &self.dirty {
            let len = run.len() / BLOCK;
            if len == MAX_RUN || (len > 0 && start + len as u64 != block) {
                self.device.write(start, &run)?;
                run.clear();
            }
            if run.is_empty() {
                start = block;
            }
            run.extend_from_slice(data);
        }
        if !run.is_empty() {
            self.device.write(start, &run)?;
        }
        self.device.flush()?;
        self.store_super()?;

        for block in core::mem::take(&mut self.freed) {
            self.map.give(block);
        }
        for (block, data) in core::mem::take(&mut self.dirty) {
            self.remember(block, data);
        }
        Ok(())
    }

    pub fn stat(&mut self, path: &str) -> Result<Stat> {
        let ino = self.resolve(path)?;
        self.node(ino)?.stat()
    }

    fn create_kind(&mut self, path: &str, kind: Kind) -> Result<u32> {
        let parts = Self::parts(path)?;
        let (name, parents) = parts.split_last().ok_or(FsError::Exists)?;
        let chain = self.walk(parents)?;
        let dir = chain[chain.len() - 1];
        if self.lookup(dir, name)?.is_some() {
            return Err(FsError::Exists);
        }
        self.change(DELETE_RESERVE, |fs| {
            let ino = fs.new_node(kind)?;
            fs.set_dirent(dir, None, ino, name)?;
            Ok(ino)
        })
    }

    pub fn mkdir(&mut self, path: &str) -> Result<()> {
        self.create_kind(path, Kind::Dir).map(drop)
    }

    /// Creates an empty file, or empties an existing one.
    pub fn create(&mut self, path: &str) -> Result<()> {
        match self.resolve(path) {
            Err(FsError::NotFound) => self.create_kind(path, Kind::File).map(drop),
            Err(e) => Err(e),
            Ok(ino) => {
                let node = self.node(ino)?;
                if node.is_dir() {
                    return Err(FsError::IsADirectory);
                }
                self.change(0, |fs| {
                    fs.free_tree(node.root, node.height)?;
                    fs.put_node(
                        ino,
                        Node {
                            kind: 1,
                            ..Node::default()
                        },
                    )
                })
            }
        }
    }

    pub fn read(&mut self, path: &str, offset: u64, out: &mut [u8]) -> Result<usize> {
        let ino = self.resolve(path)?;
        let node = self.node(ino)?;
        if node.is_dir() {
            return Err(FsError::IsADirectory);
        }
        self.read_node(&node, offset, out)
    }

    /// Writes to an existing file, growing it as needed. Large writes are split into
    /// per-block changes; on an error the earlier blocks may have been written.
    pub fn write(&mut self, path: &str, offset: u64, data: &[u8]) -> Result<()> {
        let ino = self.resolve(path)?;
        if self.node(ino)?.is_dir() {
            return Err(FsError::IsADirectory);
        }
        if offset.checked_add(data.len() as u64).map_or(true, |end| end > MAX_FILE) {
            return Err(FsError::TooBig);
        }
        let mut done = 0;
        while done < data.len() {
            let at = offset + done as u64;
            let n = (BLOCK - at as usize % BLOCK).min(data.len() - done);
            self.change(DELETE_RESERVE, |fs| {
                let mut node = fs.node(ino)?;
                fs.write_piece(&mut node, at, &data[done..done + n])?;
                fs.put_node(ino, node)
            })?;
            done += n;
        }
        Ok(())
    }

    /// Deletes a file or an empty directory.
    pub fn remove(&mut self, path: &str) -> Result<()> {
        let parts = Self::parts(path)?;
        let (name, parents) = parts.split_last().ok_or(FsError::InvalidName)?;
        let chain = self.walk(parents)?;
        let dir = chain[chain.len() - 1];
        let (slot, ino) = self.lookup(dir, name)?.ok_or(FsError::NotFound)?;
        let node = self.node(ino)?;
        if node.is_dir() && !self.is_empty(&node)? {
            return Err(FsError::NotEmpty);
        }
        self.change(0, |fs| {
            fs.set_dirent(dir, Some(slot), 0, "")?;
            fs.free_tree(node.root, node.height)?;
            fs.put_node(ino, Node::default())
        })
    }

    /// Moves or renames, atomically replacing an existing file at `to`.
    pub fn rename(&mut self, from: &str, to: &str) -> Result<()> {
        let (from, to) = (Self::parts(from)?, Self::parts(to)?);
        let (from_name, from_dirs) = from.split_last().ok_or(FsError::InvalidName)?;
        let (to_name, to_dirs) = to.split_last().ok_or(FsError::Exists)?;
        let from_chain = self.walk(from_dirs)?;
        let from_dir = from_chain[from_chain.len() - 1];
        let (from_slot, ino) = self.lookup(from_dir, from_name)?.ok_or(FsError::NotFound)?;
        let to_chain = self.walk(to_dirs)?;
        let to_dir = to_chain[to_chain.len() - 1];
        if to_chain.contains(&ino) {
            return Err(FsError::InvalidName); // Into itself.
        }
        let target = self.lookup(to_dir, to_name)?;
        if target.is_some_and(|(_, t)| t == ino) {
            return Ok(());
        }
        let old = match target {
            None => None,
            Some((slot, t)) => {
                let node = self.node(t)?;
                if node.is_dir() || self.node(ino)?.is_dir() {
                    return Err(FsError::Exists);
                }
                Some((slot, t, node))
            }
        };
        self.change(0, |fs| {
            fs.set_dirent(from_dir, Some(from_slot), 0, "")?;
            fs.set_dirent(to_dir, old.map(|o| o.0), ino, to_name)?;
            if let Some((_, t, node)) = old {
                fs.free_tree(node.root, node.height)?;
                fs.put_node(t, Node::default())?;
            }
            Ok(())
        })
    }

    /// Up to `max` entries starting at position `from` (0 = beginning).
    pub fn list(&mut self, path: &str, from: u64, max: usize) -> Result<Vec<Entry>> {
        let ino = self.resolve(path)?;
        let dir = self.node(ino)?;
        if !dir.is_dir() {
            return Err(FsError::NotADirectory);
        }
        let mut entries = Vec::new();
        for slot in from..Self::slots(&dir) {
            if entries.len() == max {
                break;
            }
            if let Some((ino, name)) = self.dirent(&dir, slot)? {
                let stat = self.node(ino)?.stat()?;
                entries.push(Entry {
                    name,
                    stat,
                    next: slot + 1,
                });
            }
        }
        Ok(entries)
    }

    pub fn usage(&mut self) -> Result<Usage> {
        let mut usage = Usage {
            total_blocks: self.working.total,
            free_blocks: self.free_blocks(),
            files: 0,
            dirs: 0,
        };
        for ino in ROOT..self.node_count() {
            match self.node(ino)?.kind {
                0 => {}
                2 => usage.dirs += 1,
                _ => usage.files += 1,
            }
        }
        Ok(usage)
    }

    // ---- checking --------------------------------------------------------------

    /// Commits, then re-reads the whole disk and verifies every checksum, every
    /// directory entry, and that no block is used twice or lost.
    pub fn check(&mut self) -> Result<Usage> {
        self.commit()?;
        self.cache.clear();
        let expected = core::mem::replace(&mut self.map, Bitmap::new(self.working.total));
        let result = self.scan(true);
        let matches = self.map.words == expected.words;
        self.map = expected;
        result?;
        if !matches {
            return Err(FsError::Corrupt);
        }
        self.usage()
    }

    /// Rebuilds the block map from the tree. `deep` also reads file contents.
    fn scan(&mut self, deep: bool) -> Result<()> {
        self.map.take(0);
        self.map.take(1);
        let table = self.working.table;
        self.scan_tree(&table, true)?;
        let count = self.node_count();
        let mut references = vec![0u32; count as usize];
        for ino in ROOT..count {
            let node = self.node(ino)?;
            if node.kind == 0 {
                continue;
            }
            node.stat()?;
            self.scan_tree(&node, deep || node.is_dir())?;
            if node.is_dir() {
                for slot in 0..Self::slots(&node) {
                    if let Some((child, _)) = self.dirent(&node, slot)? {
                        *references
                            .get_mut(child as usize)
                            .ok_or(FsError::Corrupt)? += 1;
                    }
                }
            }
        }
        for ino in ROOT..count {
            let expected = (ino != ROOT && self.node(ino)?.kind != 0) as u32;
            if references[ino as usize] != expected {
                return Err(FsError::Corrupt);
            }
        }
        if count <= ROOT || !self.node(ROOT)?.is_dir() {
            return Err(FsError::Corrupt);
        }
        Ok(())
    }

    fn scan_tree(&mut self, node: &Node, read_data: bool) -> Result<()> {
        if node.height > MAX_HEIGHT || node.size > MAX_FILE {
            return Err(FsError::Corrupt);
        }
        self.scan_below(node.root, node.height, read_data)
    }

    fn scan_below(&mut self, ptr: Ptr, height: u8, read_data: bool) -> Result<()> {
        if ptr.block == 0 {
            return Ok(());
        }
        if !self.map.take(ptr.block) {
            return Err(FsError::Corrupt);
        }
        if height > 0 {
            for slot in 0..PTRS {
                let child = self.child(ptr, slot)?;
                self.scan_below(child, height - 1, read_data)?;
            }
        } else if read_data {
            self.block(ptr)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone)]
    enum Op {
        Write(u64, Vec<u8>),
        Flush,
    }

    #[derive(Clone)]
    struct Disk {
        data: Vec<u8>,
        log: Vec<Op>,
        fail_after: Option<usize>,
        key: Option<u8>,
    }

    impl Disk {
        fn new(blocks: usize) -> Self {
            Self {
                data: vec![0; blocks * BLOCK],
                log: Vec::new(),
                fail_after: None,
                key: None,
            }
        }
    }

    impl BlockDevice for Disk {
        fn blocks(&self) -> u64 {
            (self.data.len() / BLOCK) as u64
        }
        fn read(&mut self, block: u64, out: &mut [u8]) -> Result<()> {
            let at = block as usize * BLOCK;
            out.copy_from_slice(&self.data[at..at + out.len()]);
            Ok(())
        }
        fn write(&mut self, block: u64, data: &[u8]) -> Result<()> {
            assert!(data.len() % BLOCK == 0 && data.len() <= MAX_RUN * BLOCK);
            if let Some(n) = &mut self.fail_after {
                if *n == 0 {
                    return Err(FsError::Io);
                }
                *n -= 1;
            }
            let at = block as usize * BLOCK;
            self.data[at..at + data.len()].copy_from_slice(data);
            self.log.push(Op::Write(block, data.to_vec()));
            Ok(())
        }
        fn flush(&mut self) -> Result<()> {
            self.log.push(Op::Flush);
            Ok(())
        }
        /// Not secure; the real one is in `vayra_vault`.
        fn tag(&self, what: Tagged, data: &[u8]) -> Option<Tag> {
            let mut all = vec![self.key?, what as u8];
            all.extend_from_slice(data);
            Some([crc32(&all).to_le_bytes().as_slice(), &[self.key?; 6]].concat().try_into().unwrap())
        }
    }

    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
        fn below(&mut self, n: u64) -> u64 {
            (self.next() >> 11) % n
        }
    }

    /// Path -> contents (`None` for directories).
    type Model = BTreeMap<String, Option<Vec<u8>>>;

    fn dump(fs: &mut Fs<Disk>) -> Result<Model> {
        let mut model = Model::new();
        let mut todo = vec![String::new()];
        while let Some(dir) = todo.pop() {
            let shown = if dir.is_empty() { "/" } else { &dir };
            for e in fs.list(shown, 0, usize::MAX)? {
                let path = format!("{dir}/{}", e.name);
                if e.stat.kind == Kind::Dir {
                    todo.push(path.clone());
                    model.insert(path, None);
                } else {
                    let mut data = vec![0; e.stat.size as usize];
                    assert_eq!(fs.read(&path, 0, &mut data)?, data.len());
                    model.insert(path, Some(data));
                }
            }
        }
        Ok(model)
    }

    /// Applies one random operation to both; they must agree on success.
    fn random_op(rng: &mut Rng, fs: &mut Fs<Disk>, model: &mut Model) {
        let path = |rng: &mut Rng| match rng.below(3) {
            0 => format!("/f{}", rng.below(6)),
            1 => format!("/d{}", rng.below(3)),
            _ => format!("/d{}/f{}", rng.below(3), rng.below(5)),
        };
        let p = path(rng);
        let parent_ok = |m: &Model, p: &str| {
            let dir = &p[..p.rfind('/').unwrap()];
            dir.is_empty() || m.get(dir) == Some(&None)
        };
        match rng.below(10) {
            0 | 1 => {
                let r = fs.mkdir(&p);
                if r.is_ok() {
                    assert!(parent_ok(model, &p) && !model.contains_key(&p));
                    model.insert(p, None);
                } else {
                    assert!(
                        r == Err(FsError::NoSpace) || !parent_ok(model, &p) || model.contains_key(&p)
                    );
                }
            }
            2 | 3 => {
                let r = fs.create(&p);
                if r.is_ok() {
                    assert!(parent_ok(model, &p) && model.get(&p) != Some(&None));
                    model.insert(p, Some(Vec::new()));
                } else {
                    assert!(
                        r == Err(FsError::NoSpace)
                            || !parent_ok(model, &p)
                            || model.get(&p) == Some(&None)
                    );
                }
            }
            4..=6 => {
                let offset = rng.below(30_000);
                let data = vec![rng.next() as u8 | 1; 1 + rng.below(4096) as usize];
                // One block at a time, so a write is all-or-nothing.
                let n = data.len().min(BLOCK - offset as usize % BLOCK);
                let r = fs.write(&p, offset, &data[..n]);
                if r.is_ok() {
                    let file = model.get_mut(&p).unwrap().as_mut().unwrap();
                    let end = offset as usize + n;
                    if file.len() < end {
                        file.resize(end, 0);
                    }
                    file[offset as usize..end].copy_from_slice(&data[..n]);
                } else {
                    assert!(r == Err(FsError::NoSpace) || !matches!(model.get(&p), Some(Some(_))));
                }
            }
            7 | 8 => {
                let r = fs.remove(&p);
                let has_children = model.keys().any(|k| k.starts_with(&format!("{p}/")));
                assert_eq!(r.is_ok(), model.contains_key(&p) && !has_children, "{r:?}");
                if r.is_ok() {
                    model.remove(&p);
                }
            }
            _ => {
                let to = path(rng);
                if fs.rename(&p, &to).is_ok() && p != to {
                    let moved: Vec<String> = model
                        .keys()
                        .filter(|k| **k == p || k.starts_with(&format!("{p}/")))
                        .cloned()
                        .collect();
                    assert!(!moved.is_empty());
                    for k in moved {
                        let v = model.remove(&k).unwrap();
                        model.insert(format!("{to}{}", &k[p.len()..]), v);
                    }
                }
            }
        }
    }

    #[test]
    fn matches_a_simple_model_on_a_small_full_disk() {
        for seed in 1..6 {
            let mut rng = Rng(seed * 0x9E37_79B9);
            let mut fs = Fs::format(Disk::new(200)).unwrap();
            let mut model = Model::new();
            for step in 0..1500 {
                random_op(&mut rng, &mut fs, &mut model);
                if step % 97 == 0 {
                    fs.check().unwrap();
                }
                if step % 211 == 0 {
                    fs.commit().unwrap();
                    fs = Fs::mount(fs.into_device()).unwrap();
                    assert_eq!(dump(&mut fs).unwrap(), model);
                }
            }
        }
    }

    /// Cuts the power after every single device operation. Writes that were not yet
    /// flushed may be lost, kept, or cut off in the middle, in any combination.
    #[test]
    fn power_cut_at_every_write_shows_a_whole_commit() {
        let mut rng = Rng(0xDEAD_BEEF_1234);
        let mut fs = Fs::format(Disk::new(200)).unwrap();
        let mut model = Model::new();
        let mut base = fs.device.data.clone();
        fs.device.log.clear();
        // Model state after each commit, with the log position where it became durable.
        let mut history = vec![(0, model.clone())];
        for _ in 0..2500 {
            let before = fs.committed.generation;
            let before_op = model.clone();
            random_op(&mut rng, &mut fs, &mut model);
            if fs.committed.generation != before {
                // A full disk made the operation commit what came before it.
                history.push((fs.device.log.len(), before_op));
            }
            if rng.below(4) == 0 {
                fs.commit().unwrap();
                history.push((fs.device.log.len(), model.clone()));
            }
        }
        let log = fs.device.log.clone();
        assert!(log.len() > 400);
        let mut pending: Vec<(u64, Vec<u8>)> = Vec::new();
        let mut seen_new = 0;
        for cut in 0..=log.len() {
            for _ in 0..3 {
                let mut disk = Disk {
                    data: base.clone(),
                    log: Vec::new(),
                    fail_after: None,
                    key: None,
                };
                for (block, data) in &pending {
                    let sectors = data.len() / 512;
                    let keep = match rng.below(4) {
                        0 => 0,
                        1 => rng.below(sectors as u64) as usize,
                        _ => sectors,
                    } * 512;
                    let at = *block as usize * BLOCK;
                    disk.data[at..at + keep].copy_from_slice(&data[..keep]);
                }
                let mut after = Fs::mount(disk).unwrap_or_else(|e| panic!("cut {cut}: {e:?}"));
                after.check().unwrap_or_else(|e| panic!("cut {cut}: {e:?}"));
                let found = dump(&mut after).unwrap();
                let durable = history.iter().rposition(|(at, _)| *at <= cut).unwrap();
                let next = history.get(durable + 1).map(|h| &h.1);
                assert!(
                    found == history[durable].1 || Some(&found) == next,
                    "cut {cut} shows a state that never existed"
                );
                seen_new += (found != history[durable].1) as u32;
            }
            match log.get(cut) {
                Some(Op::Write(b, d)) => pending.push((*b, d.clone())),
                Some(Op::Flush) => {
                    for (block, data) in pending.drain(..) {
                        let at = block as usize * BLOCK;
                        base[at..at + data.len()].copy_from_slice(&data);
                    }
                }
                None => {}
            }
        }
        assert!(seen_new > 0, "the test never cut between superblock and flush");
    }

    #[test]
    fn any_damaged_byte_is_detected_never_returned() {
        let mut fs = Fs::format(Disk::new(200)).unwrap();
        fs.mkdir("/d").unwrap();
        fs.create("/d/big").unwrap();
        let content: Vec<u8> = (0..300_000u32).map(|i| (i * 7) as u8).collect();
        fs.write("/d/big", 0, &content).unwrap();
        fs.commit().unwrap();
        let used = fs.map.words.clone();
        let good = fs.into_device();
        let mut rng = Rng(77);
        let mut caught = 0;
        for block in 0..200u64 {
            if used[block as usize / 64] & (1 << (block % 64)) == 0 {
                continue;
            }
            let mut disk = good.clone();
            disk.data[block as usize * BLOCK + rng.below(BLOCK as u64) as usize] ^= 0x10;
            match Fs::mount(disk) {
                Err(_) => caught += 1,
                Ok(mut fs) => {
                    let mut out = vec![0; content.len()];
                    match fs.read("/d/big", 0, &mut out) {
                        // Only the unused superblock slot may be damaged without effect.
                        Ok(_) => assert!(out == content || block < 2),
                        Err(_) => caught += 1,
                    }
                }
            }
        }
        assert!(caught > 70);
    }

    #[test]
    fn device_failure_keeps_the_last_commit() {
        for fail_after in 0..12 {
            let mut fs = Fs::format(Disk::new(200)).unwrap();
            fs.create("/a").unwrap();
            fs.write("/a", 0, b"old").unwrap();
            fs.commit().unwrap();
            fs.device.fail_after = Some(fail_after);
            fs.write("/a", 0, b"new").unwrap();
            let result = fs.commit();
            fs.device.fail_after = None;
            let expected: &[u8] = if result.is_ok() { b"new" } else { b"old" };
            let mut again = Fs::mount(fs.device.clone()).unwrap();
            let mut out = [0; 3];
            again.read("/a", 0, &mut out).unwrap();
            assert_eq!(out, expected);
            // And the running system can simply try again.
            fs.commit().unwrap();
            fs.check().unwrap();
            fs.read("/a", 0, &mut out).unwrap();
            assert_eq!(&out, b"new");
        }
    }

    #[test]
    fn full_disk_is_an_error_and_files_can_still_be_deleted() {
        let mut fs = Fs::format(Disk::new(300)).unwrap();
        let mut n = 0;
        while fs.create(&format!("/{n}")).is_ok() {
            if fs.write(&format!("/{n}"), 0, &[7; 20_000]).is_err() {
                break;
            }
            n += 1;
        }
        assert!(n > 20);
        fs.check().unwrap();
        for i in 0..n {
            fs.remove(&format!("/{i}")).unwrap();
        }
        assert!(fs.check().unwrap().free_blocks > 250);
    }

    #[test]
    fn refuses_foreign_disks_and_reports_blank_ones() {
        assert_eq!(Fs::mount(Disk::new(200)).err(), Some(FsError::Blank));
        let mut other = Disk::new(200);
        other.data[..4].copy_from_slice(b"VYR1");
        assert_eq!(Fs::mount(other).err(), Some(FsError::Foreign));
        assert_eq!(Fs::mount(Disk::new(3)).err(), Some(FsError::Foreign));
    }

    #[test]
    fn paths_and_errors() {
        let mut fs = Fs::format(Disk::new(200)).unwrap();
        fs.mkdir("/a").unwrap();
        fs.mkdir("/a/b").unwrap();
        fs.create("/a/b/c").unwrap();
        assert_eq!(fs.mkdir("/a"), Err(FsError::Exists));
        assert_eq!(fs.mkdir("/"), Err(FsError::Exists));
        assert_eq!(fs.mkdir("/x/y"), Err(FsError::NotFound));
        assert_eq!(fs.mkdir("/a/b/c/d"), Err(FsError::NotADirectory));
        assert_eq!(fs.create("/a"), Err(FsError::IsADirectory));
        assert_eq!(fs.remove("/a"), Err(FsError::NotEmpty));
        assert_eq!(fs.remove("/"), Err(FsError::InvalidName));
        assert_eq!(fs.rename("/a", "/a/b/z"), Err(FsError::InvalidName));
        for bad in ["a", "/..", "/a/./b", "/new\nline", &format!("/{}", "x".repeat(124))] {
            assert_eq!(fs.create(bad), Err(FsError::InvalidName), "{bad}");
        }
        fs.create(&format!("/{}", "x".repeat(123))).unwrap();
        // A sparse file: the gap reads as zeros and takes no space.
        let far = 200u64 << 20;
        fs.write("/a/b/c", far, b"end").unwrap();
        let mut out = [1; 8];
        assert_eq!(fs.read("/a/b/c", far - 5, &mut out), Ok(8));
        assert_eq!(&out, b"\0\0\0\0\0end");
        assert_eq!(fs.write("/a/b/c", u64::MAX, b"x"), Err(FsError::TooBig));
        fs.rename("/a/b", "/moved").unwrap();
        assert_eq!(fs.stat("/moved/c").unwrap().size, far + 3);
        fs.check().unwrap();
    }

    #[test]
    fn an_old_filesystem_gets_tags_all_at_once() {
        let mut fs = Fs::format(Disk::new(400)).unwrap();
        fs.mkdir("/d").unwrap();
        let mut model = Model::new();
        model.insert("/d".into(), None);
        // More nodes than fit in one block, one file with holes and one that is large.
        for i in 0..70u32 {
            let path = format!("/d/{i}");
            fs.create(&path).unwrap();
            let data = vec![i as u8; i as usize * 30];
            fs.write(&path, 0, &data).unwrap();
            model.insert(path, Some(data));
        }
        fs.create("/holes").unwrap();
        fs.write("/holes", 2_000_000, b"end").unwrap();
        let mut holes = vec![0; 2_000_003];
        holes[2_000_000..].copy_from_slice(b"end");
        model.insert("/holes".into(), Some(holes));
        fs.commit().unwrap();
        let mut old = fs.into_device();
        old.log.clear();
        old.key = Some(7);

        let mut fs = Fs::mount(old.clone()).unwrap();
        assert!(!fs.is_protected());
        let used = fs.map.used;
        fs.protect().unwrap();
        assert!(fs.is_protected() && fs.map.used == used);
        assert!(dump(&mut fs).unwrap() == model);
        // It can be changed afterwards.
        fs.write("/d/5", 0, b"new").unwrap();
        fs.remove("/d/6").unwrap();
        fs.commit().unwrap();
        let new = fs.into_device();
        let mut again = Fs::mount(new.clone()).unwrap();
        assert!(again.is_protected() && again.check().is_ok() && again.stat("/d/6").is_err());
        // Without the key it cannot be opened.
        for key in [None, Some(8)] {
            assert_eq!(Fs::mount(Disk { key, ..new.clone() }).err(), Some(FsError::Corrupt));
        }

        // The power is cut at every write.
        let mut seen = [0, 0];
        for writes in 0.. {
            let mut fs = Fs::mount(Disk { fail_after: Some(writes), ..old.clone() }).unwrap();
            let done = fs.protect().is_ok();
            let mut after = Fs::mount(Disk { fail_after: None, ..fs.into_device() }).unwrap();
            after.check().unwrap();
            assert!(dump(&mut after).unwrap() == model);
            seen[after.is_protected() as usize] += 1;
            if done {
                break;
            }
        }
        assert!(seen[0] > 3 && seen[1] == 2, "{seen:?}");
    }

    #[test]
    fn damage_in_a_file_does_not_keep_the_rest_without_tags() {
        let mut fs = Fs::format(Disk::new(200)).unwrap();
        for (path, with) in [("/good", 1), ("/bad", 2)] {
            fs.create(path).unwrap();
            fs.write(path, 0, &[with; 2 * BLOCK]).unwrap();
        }
        fs.commit().unwrap();
        let mut disk = fs.into_device();
        disk.key = Some(3);
        let at = disk.data.windows(BLOCK).position(|w| w == [2; BLOCK]).unwrap();
        disk.data[at + 9] = 77;
        let mut fs = Fs::mount(disk).unwrap();
        fs.protect().unwrap();
        let mut fs = Fs::mount(fs.into_device()).unwrap();
        let mut out = [0; 2 * BLOCK];
        assert!(fs.is_protected() && fs.read("/good", 0, &mut out).is_ok() && out == [1; 2 * BLOCK]);
        assert_eq!(fs.read("/bad", 0, &mut out), Err(FsError::Corrupt));
        // It can still be deleted.
        fs.remove("/bad").unwrap();
        fs.commit().unwrap();
        fs.check().unwrap();
    }

    #[test]
    fn a_full_old_filesystem_stays_usable() {
        let mut fs = Fs::format(Disk::new(200)).unwrap();
        fs.create("/a").unwrap();
        for at in 0.. {
            if fs.write("/a", at * BLOCK as u64, &[1; BLOCK]).is_err() {
                break;
            }
        }
        fs.commit().unwrap();
        fs.device.key = Some(1);
        let size = fs.stat("/a").unwrap().size;
        // There is just enough room for the new index; so take the rest.
        let mut rest = Vec::new();
        while let Some(b) = fs.map.alloc() {
            rest.push(b);
        }
        let used = fs.map.used;
        assert_eq!(fs.protect(), Err(FsError::NoSpace));
        assert!(!fs.is_protected() && fs.map.used == used);
        rest.into_iter().for_each(|b| fs.map.give(b));
        assert_eq!(fs.stat("/a").unwrap().size, size);
        fs.remove("/a").unwrap();
        fs.commit().unwrap();
        fs.protect().unwrap();
        fs.check().unwrap();
    }
}
