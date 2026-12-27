//! Central Notification Daemon (`notifd`, `no_std`).
//!
//! Stores compact notification entries while keeping target app processes
//! **completely frozen** in zRAM; tapping a notification returns its
//! `(app_id, route_id)` so the compositor lazy-thaws directly into the right view.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Notification {
    pub id: u32,
    pub app_id: u32,
    pub route_id: u16,
    pub urgent: bool,
}

pub struct NotificationCenter<const N: usize> {
    slots: [Option<Notification>; N],
}

impl<const N: usize> NotificationCenter<N> {
    pub const fn new() -> Self {
        Self { slots: [None; N] }
    }

    pub fn post(&mut self, notif: Notification) -> bool {
        for slot in self.slots.iter_mut() {
            if slot.is_none() {
                *slot = Some(notif);
                return true;
            }
        }
        false
    }

    /// Consumes a tapped notification and returns the `(app_id, route_id)` to lazy-thaw.
    pub fn tap(&mut self, notif_id: u32) -> Option<(u32, u16)> {
        for slot in self.slots.iter_mut() {
            if let Some(n) = slot {
                if n.id == notif_id {
                    let target = (n.app_id, n.route_id);
                    *slot = None;
                    return Some(target);
                }
            }
        }
        None
    }

    pub fn pending_count(&self) -> usize {
        self.slots.iter().filter(|s| s.is_some()).count()
    }
}

impl<const N: usize> Default for NotificationCenter<N> {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stores_and_lazy_thaws_target_route_on_tap() {
        let mut nc: NotificationCenter<4> = NotificationCenter::new();
        assert!(nc.post(Notification {
            id: 7,
            app_id: 100,
            route_id: 5,
            urgent: false,
        }));
        assert_eq!(nc.pending_count(), 1);
        assert_eq!(nc.tap(7), Some((100, 5)));
        assert_eq!(nc.pending_count(), 0);
    }
}
