//! Registry of built-in native `.apx` (Adaptive Package) system apps (`no_std`).
//!
//! One binary spec adapts seamlessly across Phone (`SingleTaskTouch`) and
//! Laptop (`MultiWindow`) with zero JVM or Electron overhead.

use crate::ui::{AdaptiveLayout, AppViewSpec, Viewport};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemApp {
    Settings,
    Files,
    Notes,
    Contacts,
    Terminal,
    Dialer,
}

impl SystemApp {
    pub const fn spec(self) -> AppViewSpec {
        match self {
            Self::Settings => AppViewSpec {
                app_id: 1,
                supports_inspector: true,
            },
            Self::Files => AppViewSpec {
                app_id: 2,
                supports_inspector: true,
            },
            Self::Notes => AppViewSpec {
                app_id: 3,
                supports_inspector: true,
            },
            Self::Contacts => AppViewSpec {
                app_id: 4,
                supports_inspector: false,
            },
            Self::Terminal => AppViewSpec {
                app_id: 5,
                supports_inspector: false,
            },
            Self::Dialer => AppViewSpec {
                app_id: 6,
                supports_inspector: false,
            },
        }
    }

    pub const fn layout_for(self, viewport: Viewport) -> AdaptiveLayout {
        AdaptiveLayout::resolve(self.spec(), viewport)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::LayoutMode;
    use new_os_abi::DeviceClass;

    #[test]
    fn notes_apx_adapts_phone_to_laptop() {
        let phone = Viewport {
            device_class: DeviceClass::Phone,
            width_px: 390,
            height_px: 844,
            touch_primary: true,
        };
        let laptop = Viewport {
            device_class: DeviceClass::Laptop,
            width_px: 1440,
            height_px: 900,
            touch_primary: false,
        };
        assert_eq!(
            SystemApp::Notes.layout_for(phone).mode,
            LayoutMode::SingleTaskTouch
        );
        assert_eq!(SystemApp::Notes.layout_for(laptop).panes, 3);
    }
}
