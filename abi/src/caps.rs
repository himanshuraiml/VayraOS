//! Fixed-size, `no_std` capability table for the microkernel.
//!
//! Zero heap allocation; enforces strict attenuation on derivation and instant
//! revocation so no task holds ambient authority.

use crate::{CapabilityHandle, Rights};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CapEntry {
    pub object_id: u64,
    pub rights: Rights,
    pub generation: u32,
}

/// Fixed-capacity capability table owned by a single task or service.
#[derive(Debug, Clone)]
pub struct CapabilityTable<const N: usize> {
    slots: [Option<CapEntry>; N],
    next_generation: u32,
}

impl<const N: usize> CapabilityTable<N> {
    pub const fn new() -> Self {
        Self {
            slots: [None; N],
            next_generation: 1,
        }
    }

    #[inline]
    fn encode(slot: usize, generation: u32) -> CapabilityHandle {
        CapabilityHandle(((generation as u64) << 32) | (slot as u64))
    }

    #[inline]
    fn decode(handle: CapabilityHandle) -> (usize, u32) {
        ((handle.0 & 0xFFFF_FFFF) as usize, (handle.0 >> 32) as u32)
    }

    /// Inserts a root capability for `object_id` with `rights`.
    pub fn insert(&mut self, object_id: u64, rights: Rights) -> Option<CapabilityHandle> {
        let mut slot_idx = 0;
        while slot_idx < N {
            if self.slots[slot_idx].is_none() {
                let gen = self.next_generation;
                self.next_generation = self.next_generation.wrapping_add(1).max(1);
                self.slots[slot_idx] = Some(CapEntry {
                    object_id,
                    rights,
                    generation: gen,
                });
                return Some(Self::encode(slot_idx, gen));
            }
            slot_idx += 1;
        }
        None
    }

    /// Derives a child capability whose rights are attenuated by `mask`.
    pub fn derive(&mut self, parent: CapabilityHandle, mask: Rights) -> Option<CapabilityHandle> {
        let (idx, gen) = Self::decode(parent);
        let entry = self.slots.get(idx)?.as_ref()?;
        if entry.generation != gen {
            return None;
        }
        let attenuated = entry.rights.attenuate(mask);
        self.insert(entry.object_id, attenuated)
    }

    /// Checks whether `handle` is live and grants all `required` rights.
    pub fn check(&self, handle: CapabilityHandle, required: Rights) -> Option<u64> {
        let (idx, gen) = Self::decode(handle);
        let entry = self.slots.get(idx)?.as_ref()?;
        if entry.generation == gen && entry.rights.contains(required) {
            Some(entry.object_id)
        } else {
            None
        }
    }

    /// Looks up a live handle.
    pub fn get(&self, handle: CapabilityHandle) -> Option<CapEntry> {
        let (idx, gen) = Self::decode(handle);
        (*self.slots.get(idx)?).filter(|e| e.generation == gen)
    }

    pub fn is_full(&self) -> bool {
        self.slots.iter().all(Option::is_some)
    }

    /// Every live entry, for releasing objects when the owner exits.
    pub fn entries(&self) -> impl Iterator<Item = CapEntry> + '_ {
        self.slots.iter().flatten().copied()
    }

    /// Revokes a capability handle immediately (bumping generation prevents reuse).
    pub fn revoke(&mut self, handle: CapabilityHandle) -> bool {
        let (idx, gen) = Self::decode(handle);
        if let Some(slot) = self.slots.get_mut(idx) {
            if let Some(entry) = slot.as_ref() {
                if entry.generation == gen {
                    *slot = None;
                    return true;
                }
            }
        }
        false
    }
}

impl<const N: usize> Default for CapabilityTable<N> {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn insert_derive_attenuate_and_revoke() {
        let mut table: CapabilityTable<4> = CapabilityTable::new();
        let root = table
            .insert(42, Rights::READ.union(Rights::INVOKE_AI))
            .expect("root cap should fit");
        assert_eq!(table.check(root, Rights::INVOKE_AI), Some(42));

        let child = table
            .derive(root, Rights::READ.union(Rights::NET_OUT))
            .expect("derive should succeed");
        assert_eq!(table.check(child, Rights::READ), Some(42));
        // Must not escalate to NET_OUT or retain unmasked INVOKE_AI.
        assert_eq!(table.check(child, Rights::NET_OUT), None);
        assert_eq!(table.check(child, Rights::INVOKE_AI), None);

        assert!(table.revoke(child));
        assert_eq!(table.check(child, Rights::READ), None);
        // Revoking a second time fails cleanly.
        assert!(!table.revoke(child));
    }
}
