//! Battery & cellular-aware cloud sync policy (`no_std`).
//!
//! Prevents accidental cellular data and battery drain by allowing background
//! backup/delta sync only on Wi-Fi + charging unless explicitly user-triggered.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SyncConditions {
    pub on_wifi: bool,
    pub is_charging: bool,
    pub user_forced: bool,
}

impl SyncConditions {
    pub const fn allow_cloud_sync(self) -> bool {
        self.user_forced || (self.on_wifi && self.is_charging)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_background_sync_on_cellular_or_battery() {
        assert!(
            !(SyncConditions {
                on_wifi: false,
                is_charging: true,
                user_forced: false,
            })
            .allow_cloud_sync()
        );
        assert!(
            !(SyncConditions {
                on_wifi: true,
                is_charging: false,
                user_forced: false,
            })
            .allow_cloud_sync()
        );
        assert!(
            (SyncConditions {
                on_wifi: true,
                is_charging: true,
                user_forced: false,
            })
            .allow_cloud_sync()
        );
        assert!(
            (SyncConditions {
                on_wifi: false,
                is_charging: false,
                user_forced: true,
            })
            .allow_cloud_sync()
        );
    }
}
