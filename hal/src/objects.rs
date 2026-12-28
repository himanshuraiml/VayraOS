//! Kernel objects reached through capabilities: message endpoints, shared memory and
//! devices.
//!
//! Objects are reference-counted and disappear with their last capability. Rights on
//! an endpoint are `WRITE` = send and `READ` = receive. A capability that can receive
//! may not travel inside a message, which rules out reference cycles.

use alloc::collections::VecDeque;
use alloc::vec::Vec;
use new_os_abi::Rights;

pub const QUEUE_LEN: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cap {
    pub object: u32,
    pub rights: Rights,
}

pub struct Message {
    pub sender: u32,
    /// Label of the capability it was sent with, or 0.
    pub label: u32,
    pub data: Vec<u8>,
    /// Owns one reference to the object.
    pub cap: Option<Cap>,
}

enum Object {
    Endpoint {
        queue: VecDeque<Message>,
        refs: u32,
        senders: u32,
        receivers: u32,
    },
    Shared {
        pages: Vec<usize>,
        refs: u32,
    },
    Device {
        kind: Device,
        refs: u32,
    },
    /// Leads to an endpoint and marks what is sent through it. Holds one right to send.
    Label {
        target: u32,
        label: u32,
        refs: u32,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Device {
    Disk,
    Screen,
    Network,
    Sound,
    Power,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IpcError {
    /// Queue full (send) or empty (receive): try again after a change.
    WouldBlock,
    /// Nobody at the other end.
    Closed,
    /// Not an endpoint.
    WrongKind,
}

pub struct ObjectStore {
    slots: Vec<Option<Object>>,
}

impl ObjectStore {
    pub const fn new() -> Self {
        Self { slots: Vec::new() }
    }

    pub fn live(&self) -> usize {
        self.slots.iter().flatten().count()
    }

    fn insert(&mut self, object: Object) -> Result<u32, Object> {
        let index = match self.slots.iter().position(Option::is_none) {
            Some(i) => i,
            None => {
                if self.slots.try_reserve(1).is_err() {
                    return Err(object);
                }
                self.slots.push(None);
                self.slots.len() - 1
            }
        };
        self.slots[index] = Some(object);
        Ok(index as u32)
    }

    fn get(&mut self, id: u32) -> Option<&mut Object> {
        self.slots.get_mut(id as usize)?.as_mut()
    }

    /// Creates an endpoint owned by one capability with `READ | WRITE`.
    pub fn create_endpoint(&mut self) -> Option<Cap> {
        let mut queue = VecDeque::new();
        queue.try_reserve_exact(QUEUE_LEN).ok()?;
        let object = self
            .insert(Object::Endpoint {
                queue,
                refs: 1,
                senders: 1,
                receivers: 1,
            })
            .ok()?;
        Some(Cap {
            object,
            rights: Rights::READ.union(Rights::WRITE),
        })
    }

    /// Creates shared memory owned by one capability. Gives `pages` back on failure.
    pub fn create_shared(&mut self, pages: Vec<usize>) -> Result<Cap, Vec<usize>> {
        match self.insert(Object::Shared { pages, refs: 1 }) {
            Ok(object) => Ok(Cap {
                object,
                rights: Rights::READ.union(Rights::WRITE),
            }),
            Err(Object::Shared { pages, .. }) => Err(pages),
            Err(_) => unreachable!(),
        }
    }

    /// Creates the object that stands for a device; its driver lives elsewhere.
    pub fn create_device(&mut self, kind: Device) -> Option<Cap> {
        let object = self.insert(Object::Device { kind, refs: 1 }).ok()?;
        Some(Cap {
            object,
            rights: Rights::READ.union(Rights::WRITE),
        })
    }

    /// Creates a way to send to `endpoint` that marks messages with `label`.
    pub fn create_label(&mut self, endpoint: u32, label: u32) -> Option<Cap> {
        if !matches!(self.get(endpoint), Some(Object::Endpoint { .. })) {
            return None;
        }
        let object = self.insert(Object::Label { target: endpoint, label, refs: 1 }).ok()?;
        self.retain(Cap {
            object: endpoint,
            rights: Rights::WRITE,
        });
        Some(Cap {
            object,
            rights: Rights::WRITE,
        })
    }

    /// The endpoint that sending to `id` reaches, and the label to put on the message.
    pub fn destination(&mut self, id: u32) -> (u32, u32) {
        match self.get(id) {
            Some(Object::Label { target, label, .. }) => (*target, *label),
            _ => (id, 0),
        }
    }

    pub fn is_device(&mut self, id: u32, wanted: Device) -> bool {
        matches!(self.get(id), Some(Object::Device { kind, .. }) if *kind == wanted)
    }

    pub fn shared_pages(&mut self, id: u32) -> Option<&[usize]> {
        match self.get(id)? {
            Object::Shared { pages, .. } => Some(pages),
            _ => None,
        }
    }

    pub fn may_travel(&mut self, cap: Cap) -> bool {
        match self.get(cap.object) {
            Some(Object::Endpoint { .. }) => !cap.rights.contains(Rights::READ),
            Some(_) => true,
            None => false,
        }
    }

    /// Counts one more holder of `cap`.
    pub fn retain(&mut self, cap: Cap) {
        match self.get(cap.object).expect("live object") {
            Object::Endpoint {
                refs,
                senders,
                receivers,
                ..
            } => {
                *refs += 1;
                *senders += cap.rights.contains(Rights::WRITE) as u32;
                *receivers += cap.rights.contains(Rights::READ) as u32;
            }
            Object::Shared { refs, .. }
            | Object::Device { refs, .. }
            | Object::Label { refs, .. } => *refs += 1,
        }
    }

    /// Drops one holder of `cap`, destroying the object after the last one.
    pub fn release(&mut self, cap: Cap, free_page: &mut dyn FnMut(usize)) {
        let mut undelivered = VecDeque::new();
        let mut led_to = None;
        let refs = match self.get(cap.object).expect("live object") {
            Object::Endpoint {
                queue,
                refs,
                senders,
                receivers,
            } => {
                *refs -= 1;
                *senders -= cap.rights.contains(Rights::WRITE) as u32;
                *receivers -= cap.rights.contains(Rights::READ) as u32;
                if *receivers == 0 {
                    // Nobody can ever read these. Queues of other endpoints whose send
                    // capabilities are dropped here are already empty or still readable,
                    // so this recurses at most once.
                    undelivered = core::mem::take(queue);
                }
                *refs
            }
            Object::Shared { pages, refs } => {
                *refs -= 1;
                if *refs == 0 {
                    pages.iter().for_each(|p| free_page(*p));
                }
                *refs
            }
            Object::Device { refs, .. } => {
                *refs -= 1;
                *refs
            }
            Object::Label { target, refs, .. } => {
                *refs -= 1;
                led_to = (*refs == 0).then_some(*target);
                *refs
            }
        };
        if refs == 0 {
            self.slots[cap.object as usize] = None;
        }
        let sender = led_to.map(|object| Cap {
            object,
            rights: Rights::WRITE,
        });
        for cap in undelivered.into_iter().filter_map(|m| m.cap).chain(sender) {
            self.release(cap, free_page);
        }
    }

    /// Whether a send would succeed right now.
    pub fn can_send(&mut self, id: u32) -> Result<(), IpcError> {
        match self.get(id) {
            Some(Object::Endpoint { receivers: 0, .. }) => Err(IpcError::Closed),
            Some(Object::Endpoint { queue, .. }) if queue.len() >= QUEUE_LEN => {
                Err(IpcError::WouldBlock)
            }
            Some(Object::Endpoint { .. }) => Ok(()),
            _ => Err(IpcError::WrongKind),
        }
    }

    /// Makes room for `extra` messages beyond the usual limit, for kernel notices.
    pub fn reserve(&mut self, id: u32, extra: usize) -> bool {
        match self.get(id) {
            Some(Object::Endpoint { queue, .. }) => {
                queue.try_reserve(QUEUE_LEN + extra).is_ok()
            }
            _ => false,
        }
    }

    /// Queues `message`, taking over its capability reference. Call only after
    /// [`Self::can_send`] succeeded.
    pub fn send(&mut self, id: u32, message: Message) {
        if let Some(Object::Endpoint { queue, .. }) = self.get(id) {
            queue.push_back(message);
        }
    }

    /// Queues a kernel notice in the room made by [`Self::reserve`]. `false` if that is
    /// used up, or nobody can receive it.
    pub fn post_notice(&mut self, id: u32, extra: usize, message: Message) -> bool {
        match self.get(id) {
            Some(Object::Endpoint { queue, receivers, .. })
                if *receivers > 0 && queue.len() < (QUEUE_LEN + extra).min(queue.capacity()) =>
            {
                queue.push_back(message);
                true
            }
            _ => false,
        }
    }

    /// Looks at the next message: `(length, carries_capability)`.
    pub fn peek(&mut self, id: u32) -> Result<(usize, bool), IpcError> {
        match self.get(id) {
            Some(Object::Endpoint { queue, senders, .. }) => match queue.front() {
                Some(m) => Ok((m.data.len(), m.cap.is_some())),
                None if *senders == 0 => Err(IpcError::Closed),
                None => Err(IpcError::WouldBlock),
            },
            _ => Err(IpcError::WrongKind),
        }
    }

    pub fn receive(&mut self, id: u32) -> Option<Message> {
        match self.get(id)? {
            Object::Endpoint { queue, .. } => queue.pop_front(),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg(n: u8, cap: Option<Cap>) -> Message {
        Message {
            sender: 1,
            label: 0,
            data: vec![n],
            cap,
        }
    }

    fn only(cap: Cap, rights: Rights) -> Cap {
        Cap { rights, ..cap }
    }

    #[test]
    fn delivers_in_order_with_backpressure_and_close() {
        let mut s = ObjectStore::new();
        let both = s.create_endpoint().unwrap();
        let (tx, rx) = (only(both, Rights::WRITE), only(both, Rights::READ));
        s.retain(tx);
        s.retain(rx);
        s.release(both, &mut |_| {});
        let id = both.object;
        assert_eq!(s.peek(id), Err(IpcError::WouldBlock));
        for i in 0..QUEUE_LEN {
            assert_eq!(s.can_send(id), Ok(()));
            s.send(id, msg(i as u8, None));
        }
        assert_eq!(s.can_send(id), Err(IpcError::WouldBlock));
        s.release(tx, &mut |_| {});
        for i in 0..QUEUE_LEN {
            assert_eq!(s.receive(id).unwrap().data[0], i as u8);
        }
        assert_eq!(s.peek(id), Err(IpcError::Closed));
        s.release(rx, &mut |_| {});
        assert_eq!(s.live(), 0);
    }

    #[test]
    fn labels_lead_to_their_endpoint_and_keep_it_open() {
        let mut s = ObjectStore::new();
        let both = s.create_endpoint().unwrap();
        let label = s.create_label(both.object, 7).unwrap();
        assert!(s.create_label(label.object, 8).is_none(), "a label cannot be changed");
        assert_eq!(s.destination(label.object), (both.object, 7));
        assert_eq!(s.destination(both.object), (both.object, 0));
        assert!(s.may_travel(label));
        let rx = only(both, Rights::READ);
        s.retain(rx);
        s.release(both, &mut |_| {});
        assert_eq!(s.peek(rx.object), Err(IpcError::WouldBlock));
        s.retain(label);
        s.release(label, &mut |_| {});
        assert_eq!(s.peek(rx.object), Err(IpcError::WouldBlock));
        s.release(label, &mut |_| {});
        assert_eq!(s.peek(rx.object), Err(IpcError::Closed));
        s.release(rx, &mut |_| {});
        assert_eq!(s.live(), 0);
    }

    #[test]
    fn undelivered_capabilities_are_released_even_self_references() {
        let mut s = ObjectStore::new();
        let both = s.create_endpoint().unwrap();
        let shm = s.create_shared(vec![0x1000, 0x2000]).unwrap();
        let tx = only(both, Rights::WRITE);
        assert!(!s.may_travel(both), "receive rights must not travel");
        assert!(s.may_travel(tx) && s.may_travel(shm));
        s.retain(tx);
        s.send(both.object, msg(0, Some(tx)));
        s.send(both.object, msg(0, Some(shm)));
        let mut freed = Vec::new();
        s.release(both, &mut |p| freed.push(p));
        assert_eq!(freed, [0x1000, 0x2000]);
        assert_eq!(s.live(), 0);
    }

    #[test]
    fn sending_without_a_receiver_is_closed() {
        let mut s = ObjectStore::new();
        let both = s.create_endpoint().unwrap();
        let tx = only(both, Rights::WRITE);
        s.retain(tx);
        s.release(both, &mut |_| {});
        assert_eq!(s.can_send(tx.object), Err(IpcError::Closed));
        let shm = s.create_shared(vec![]).unwrap();
        assert_eq!(s.can_send(shm.object), Err(IpcError::WrongKind));
        let disk = s.create_device(Device::Disk).unwrap();
        assert!(s.is_device(disk.object, Device::Disk) && !s.is_device(disk.object, Device::Screen) && s.may_travel(disk));
        assert_eq!(s.can_send(disk.object), Err(IpcError::WrongKind));
    }
}
