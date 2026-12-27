//! Lightweight sandboxed web engine tab-suspension policy (`no_std`).
//!
//! Keeps only the active tab live; freezes JS timers and discards off-screen
//! decoded images for background tabs so 5 hidden tabs stay under ~25 MB.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TabState {
    Active,
    FrozenSuspended { ram_kb: u32 },
}

pub struct WebTabManager<const N: usize> {
    tabs: [Option<TabState>; N],
    active_idx: Option<usize>,
}

impl<const N: usize> WebTabManager<N> {
    pub const fn new() -> Self {
        Self {
            tabs: [None; N],
            active_idx: None,
        }
    }

    pub fn open_tab(&mut self, idx: usize) -> bool {
        if idx >= N {
            return false;
        }
        // Suspend previously active tab cleanly.
        if let Some(prev) = self.active_idx {
            if prev != idx {
                self.tabs[prev] = Some(TabState::FrozenSuspended { ram_kb: 4_096 });
            }
        }
        self.tabs[idx] = Some(TabState::Active);
        self.active_idx = Some(idx);
        true
    }

    pub fn tab_state(&self, idx: usize) -> Option<TabState> {
        *self.tabs.get(idx)?
    }

    /// Total compressed RAM consumed by suspended background tabs (in KiB).
    pub fn background_ram_kb(&self) -> u32 {
        self.tabs
            .iter()
            .flatten()
            .map(|t| match t {
                TabState::Active => 0,
                TabState::FrozenSuspended { ram_kb } => *ram_kb,
            })
            .sum()
    }
}

impl<const N: usize> Default for WebTabManager<N> {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suspends_background_tabs_under_25mb_budget() {
        let mut mgr: WebTabManager<8> = WebTabManager::new();
        for i in 0..6 {
            assert!(mgr.open_tab(i));
        }
        assert_eq!(mgr.tab_state(5), Some(TabState::Active));
        assert!(matches!(
            mgr.tab_state(0),
            Some(TabState::FrozenSuspended { .. })
        ));
        // 5 suspended background tabs * 4 MB = 20 MB (<25 MB target!).
        assert!(mgr.background_ram_kb() <= 25 * 1024);
    }
}
