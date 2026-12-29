//! What the filesystem server leaves for the next one, in memory that outlives it: its state
//! (a key, who may do what) and every change that is not on the disk yet. So if it stops,
//! nothing is lost that it had confirmed.
//!
//! It may stop at any point. What counts is always written last, and everything has a
//! checksum, because a program that crashes may have written anywhere.
//!
//! Layout: mark, generation, length of the journal and how often repeating it was begun; two
//! places for the state, used in turns; the journal.

use alloc::vec::Vec;
use core::sync::atomic::{compiler_fence, Ordering};

use crate::crc::crc32;

pub const BYTES: usize = 1 << 20;
/// Largest state.
pub const MAX_STATE: usize = PLACE - 16;

const MARK: u64 = u64::from_le_bytes(*b"VAYRAKPT");
const PLACE: usize = 64 << 10;
const STATE: usize = 64;
const JOURNAL: usize = STATE + 2 * PLACE;
const GENERATION: usize = 8;
const LENGTH: usize = 16;
const TRIES: usize = 24;
/// Being stopped while repeating says little, for it may have been from outside. So often, it is
/// the changes.
const MAX_TRIES: u64 = 3;

/// What the last server had done since a commit.
#[derive(Debug, PartialEq, Eq)]
pub enum Left {
    /// The disk does not have these.
    Missing(Vec<Vec<u8>>),
    /// The disk has them, but perhaps nobody was told.
    Written(Vec<Vec<u8>>),
    /// So many are given up, because they make the server stop.
    GivenUp(usize),
}

pub struct Kept<'a> {
    memory: &'a mut [u8],
}

impl<'a> Kept<'a> {
    /// `memory`: [`BYTES`], all zero the first time.
    pub fn open(memory: &'a mut [u8]) -> Option<Self> {
        (memory.len() > JOURNAL).then_some(())?;
        let mut kept = Self { memory };
        if kept.number(0) != MARK {
            kept.memory[..JOURNAL].fill(0);
            kept.set(0, MARK);
        }
        Some(kept)
    }

    fn number(&self, at: usize) -> u64 {
        u64::from_le_bytes(self.memory[at..at + 8].try_into().expect("8 bytes"))
    }

    /// Everything before this is in memory when it is.
    fn set(&mut self, at: usize, n: u64) {
        compiler_fence(Ordering::SeqCst);
        self.memory[at..at + 8].copy_from_slice(&n.to_le_bytes());
        compiler_fence(Ordering::SeqCst);
    }

    /// Number, and the state if this place has one.
    fn place(&self, i: usize) -> Option<(u64, &[u8])> {
        let at = STATE + i * PLACE;
        let info = self.number(at + 8);
        let len = (info >> 32) as usize;
        let data = self.memory[at + 16..at + PLACE].get(..len)?;
        let number = self.number(at);
        (number > 0 && crc32(data) == info as u32).then_some((number, data))
    }

    /// `None` also if one is damaged: the older one may allow what was taken back since. A
    /// change that was cut off does not count as damage; nobody was told that it was done.
    pub fn state(&self) -> Option<&[u8]> {
        let is_damaged = |i: usize| self.number(STATE + i * PLACE) > 0 && self.place(i).is_none();
        if (0..2).any(is_damaged) {
            return None;
        }
        let places = [self.place(0), self.place(1)];
        places.into_iter().flatten().max_by_key(|p| p.0).map(|p| p.1)
    }

    /// `false` if it is too large; then the old one stays.
    pub fn set_state(&mut self, state: &[u8]) -> bool {
        if state.len() > MAX_STATE {
            return false;
        }
        let newest = (0..2).filter_map(|i| Some((self.place(i)?.0, i))).max();
        let (number, place) = newest.map_or((1, 0), |(n, i)| (n + 1, 1 - i));
        let at = STATE + place * PLACE;
        self.set(at, 0);
        self.memory[at + 16..][..state.len()].copy_from_slice(state);
        self.set(at + 8, (state.len() as u64) << 32 | crc32(state) as u64);
        self.set(at, number);
        true
    }

    /// Adds a change to what the disk had at `generation`. Older ones are on the disk by then.
    /// `false`: there is no room, so all has to be written to the disk.
    pub fn add(&mut self, generation: u64, change: &[u8]) -> bool {
        if self.number(GENERATION) != generation {
            self.clear();
            self.set(GENERATION, generation);
        }
        let used = self.number(LENGTH) as usize;
        let Some(room) = self.memory[JOURNAL..].get_mut(used..) else { return false };
        let len = 8 + change.len();
        if room.len() < len {
            return false;
        }
        room[..4].copy_from_slice(&(change.len() as u32).to_le_bytes());
        room[4..8].copy_from_slice(&crc32(change).to_le_bytes());
        room[8..len].copy_from_slice(change);
        self.set(LENGTH, (used + len) as u64);
        true
    }

    pub fn clear(&mut self) {
        self.set(LENGTH, 0);
        self.set(TRIES, 0);
    }

    /// What is left for a disk with this generation. Call [`Self::repeated`] when the missing
    /// ones are on the disk.
    pub fn start_repeating(&mut self, generation: u64) -> Left {
        let mut changes = Vec::new();
        let used = self.number(LENGTH) as usize;
        let mut rest = self.memory[JOURNAL..].get(..used).unwrap_or(&[]);
        while let Some((head, after)) = rest.split_first_chunk::<8>() {
            let number = |at: usize| u32::from_le_bytes(head[at..at + 4].try_into().expect("4 bytes"));
            let Some((change, after)) = after.split_at_checked(number(0) as usize) else { break };
            if crc32(change) != number(4) {
                break;
            }
            changes.push(change.to_vec());
            rest = after;
        }
        if self.number(GENERATION) != generation {
            return Left::Written(changes);
        }
        let tries = self.number(TRIES);
        if tries >= MAX_TRIES && !changes.is_empty() {
            self.clear();
            return Left::GivenUp(changes.len());
        }
        self.set(TRIES, tries + 1);
        Left::Missing(changes)
    }

    /// They are on the disk, which has this generation now. They stay here until the next
    /// change, for a server that is stopped before it could tell who had asked.
    pub fn repeated(&mut self, generation: u64) {
        self.set(TRIES, 0);
        if self.number(GENERATION) == generation {
            self.clear(); // There was nothing to write.
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_state_survives_and_the_newest_counts() {
        let mut m = vec![0; BYTES];
        let mut k = Kept::open(&mut m).unwrap();
        assert!(k.state().is_none());
        for i in 0..5u8 {
            assert!(k.set_state(&vec![i; i as usize * 1000]));
            assert_eq!(k.state().unwrap(), vec![i; i as usize * 1000]);
        }
        assert!(!k.set_state(&vec![0; MAX_STATE + 1]) && k.set_state(&vec![7; MAX_STATE]));
        assert_eq!(Kept::open(&mut m).unwrap().state().unwrap().len(), MAX_STATE);
        // One that was cut off is not used, but the one before.
        let k = Kept::open(&mut m).unwrap();
        let newest = (0..2).max_by_key(|i| k.place(*i).unwrap().0).unwrap();
        let mut cut = m.clone();
        cut[STATE + newest * PLACE..][..8].fill(0);
        assert_eq!(Kept::open(&mut cut).unwrap().state().unwrap(), vec![4; 4000]);
        // With a damaged one, none is used, until there is a new one.
        for place in 0..2 {
            let mut bad = m.clone();
            bad[STATE + place * PLACE + 16 + 5] ^= 1;
            let mut k = Kept::open(&mut bad).unwrap();
            assert!(k.state().is_none() && k.set_state(b"new") && k.set_state(b"newer"));
            assert_eq!(k.state().unwrap(), b"newer");
        }
        assert!(Kept::open(&mut [0; 100]).is_none());
    }

    #[test]
    fn only_changes_the_disk_does_not_have_are_repeated() {
        let mut m = vec![0; BYTES];
        let mut k = Kept::open(&mut m).unwrap();
        assert_eq!(k.start_repeating(3), Left::Written(vec![]));
        assert!(k.add(3, b"one") && k.add(3, b"") && k.add(3, b"three"));
        let mut k = Kept::open(&mut m).unwrap();
        let all = || vec![b"one".to_vec(), vec![], b"three".to_vec()];
        assert_eq!(k.start_repeating(4), Left::Written(all()));
        // It is stopped while it repeats them, but not always at the same place.
        for _ in 0..MAX_TRIES {
            assert_eq!(k.start_repeating(3), Left::Missing(all()));
        }
        assert_eq!(k.start_repeating(3), Left::GivenUp(3));
        assert_eq!(k.start_repeating(3), Left::Missing(vec![]));
        k.repeated(3);

        // They were written, but it is stopped again before it could answer.
        assert!(k.add(4, b"new"));
        assert_eq!(k.start_repeating(4), Left::Missing(vec![b"new".to_vec()]));
        k.repeated(5);
        assert_eq!(k.start_repeating(5), Left::Written(vec![b"new".to_vec()]));
        assert!(k.add(5, b"later"));
        assert_eq!(k.start_repeating(5), Left::Missing(vec![b"later".to_vec()]));
        k.repeated(5);
        // Damage ends the list.
        assert!(k.add(5, b"good") && k.add(5, b"bad"));
        m[JOURNAL + 12 + 8] ^= 1;
        assert_eq!(Kept::open(&mut m).unwrap().start_repeating(5), Left::Missing(vec![b"good".to_vec()]));
    }

    #[test]
    fn a_full_journal_says_so() {
        let mut m = vec![0; BYTES];
        let mut k = Kept::open(&mut m).unwrap();
        let n = (0..1000).take_while(|_| k.add(1, &[1; 4096])).count();
        assert_eq!(n, (BYTES - JOURNAL) / 4104);
        assert!(k.add(2, &[2; 4096]));
        assert_eq!(k.start_repeating(2), Left::Missing(vec![vec![2; 4096]]));
    }
}
