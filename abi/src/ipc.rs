//! Zero-copy IPC message ring buffer (`no_std`, fixed capacity).
//!
//! Carries fixed-size `IpcMessageHeader` descriptors referencing shared-memory
//! offsets so payloads (such as AI tensors and token streams) are never copied
//! through the kernel.

use crate::IpcMessageHeader;

/// Single-producer / single-consumer ring buffer for IPC message headers.
#[derive(Debug, Clone)]
pub struct IpcRing<const CAP: usize> {
    slots: [IpcMessageHeader; CAP],
    head: usize,
    tail: usize,
    len: usize,
}

impl<const CAP: usize> IpcRing<CAP> {
    const EMPTY: IpcMessageHeader = IpcMessageHeader {
        tag: 0,
        payload_len: 0,
        sender_cap: 0,
        shmem_offset: 0,
    };

    pub const fn new() -> Self {
        Self {
            slots: [Self::EMPTY; CAP],
            head: 0,
            tail: 0,
            len: 0,
        }
    }

    pub const fn len(&self) -> usize {
        self.len
    }

    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub const fn is_full(&self) -> bool {
        self.len == CAP
    }

    /// Enqueues a message header without copying its shared-memory payload.
    pub fn push(&mut self, msg: IpcMessageHeader) -> Result<(), IpcMessageHeader> {
        if self.is_full() {
            return Err(msg);
        }
        self.slots[self.tail] = msg;
        self.tail = (self.tail + 1) % CAP;
        self.len += 1;
        Ok(())
    }

    /// Dequeues the oldest message header in FIFO order.
    pub fn pop(&mut self) -> Option<IpcMessageHeader> {
        if self.is_empty() {
            return None;
        }
        let msg = self.slots[self.head];
        self.head = (self.head + 1) % CAP;
        self.len -= 1;
        Some(msg)
    }
}

impl<const CAP: usize> Default for IpcRing<CAP> {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg(tag: u32, offset: u64) -> IpcMessageHeader {
        IpcMessageHeader {
            tag,
            payload_len: 64,
            sender_cap: 1,
            shmem_offset: offset,
        }
    }

    #[test]
    fn fifo_push_pop_and_wrap_around() {
        let mut ring: IpcRing<2> = IpcRing::new();
        assert!(ring.is_empty());
        assert!(ring.push(msg(1, 0x1000)).is_ok());
        assert!(ring.push(msg(2, 0x2000)).is_ok());
        assert!(ring.is_full());
        assert!(ring.push(msg(3, 0x3000)).is_err());

        assert_eq!(ring.pop().unwrap().tag, 1);
        assert!(ring.push(msg(3, 0x3000)).is_ok());
        assert_eq!(ring.pop().unwrap().tag, 2);
        assert_eq!(ring.pop().unwrap().tag, 3);
        assert!(ring.pop().is_none());
    }
}
