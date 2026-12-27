//! Single-codebase declarative adaptive UI & cross-device app handoff (`no_std`).
//!
//! Computes phone (`SingleTaskTouch`), tablet (`SplitPane`), and laptop
//! (`MultiWindow`) layouts from one native `AppViewSpec` and transfers live
//! app state seamlessly across paired devices over the Distributed Soft Bus.

use new_os_abi::{CrossDeviceCapability, DeviceClass, DistributedServiceKind, Rights};

/// Target device viewport reported by the adaptive compositor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Viewport {
    pub device_class: DeviceClass,
    pub width_px: u16,
    pub height_px: u16,
    pub touch_primary: bool,
}

/// Adaptive windowing mode chosen automatically from `Viewport`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayoutMode {
    /// Mobile phone: single full-screen task with touch-first bottom nav.
    SingleTaskTouch,
    /// Tablet: two-pane split layout with compact side rail.
    SplitPane,
    /// Laptop: resizable multi-window workspace with pointer/keyboard shortcuts.
    MultiWindow,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavChrome {
    BottomBar,
    SideRail,
    TopBar,
}

/// Declarative app UI specification compiled AOT with no JVM/Android runtime.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AppViewSpec {
    pub app_id: u32,
    pub supports_inspector: bool,
}

/// Resolved layout emitted by the compositor for the active device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AdaptiveLayout {
    pub app_id: u32,
    pub mode: LayoutMode,
    pub nav: NavChrome,
    pub panes: u8,
    pub inspector_visible: bool,
}

impl AdaptiveLayout {
    pub const fn resolve(spec: AppViewSpec, viewport: Viewport) -> Self {
        match viewport.device_class {
            DeviceClass::Phone => Self {
                app_id: spec.app_id,
                mode: LayoutMode::SingleTaskTouch,
                nav: NavChrome::BottomBar,
                panes: 1,
                inspector_visible: false,
            },
            DeviceClass::Tablet => Self {
                app_id: spec.app_id,
                mode: LayoutMode::SplitPane,
                nav: NavChrome::SideRail,
                panes: 2,
                inspector_visible: false,
            },
            DeviceClass::Laptop => Self {
                app_id: spec.app_id,
                mode: LayoutMode::MultiWindow,
                nav: NavChrome::TopBar,
                panes: if spec.supports_inspector { 3 } else { 2 },
                inspector_visible: spec.supports_inspector,
            },
        }
    }
}

/// Compact, copyable app state transferred over Soft Bus during continuity handoff.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(C)]
pub struct AppHandoffState {
    pub app_id: u32,
    pub route_id: u16,
    pub draft_len: u16,
    pub scroll_offset_px: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HandoffError {
    Unauthorized,
    EpochMismatch,
    WrongService,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HandoffResult {
    pub target_layout: AdaptiveLayout,
    pub preserved_state: AppHandoffState,
}

/// Performs a capability-gated app handoff from one device viewport to another.
pub fn handoff_app(
    spec: AppViewSpec,
    target_viewport: Viewport,
    state: AppHandoffState,
    token: CrossDeviceCapability,
    active_epoch: u32,
) -> Result<HandoffResult, HandoffError> {
    if token.service != DistributedServiceKind::AppHandoff {
        return Err(HandoffError::WrongService);
    }
    if token.pairing_epoch != active_epoch {
        return Err(HandoffError::EpochMismatch);
    }
    let required = Rights::READ.union(Rights::WRITE);
    if !token.rights.contains(required) {
        return Err(HandoffError::Unauthorized);
    }
    Ok(HandoffResult {
        target_layout: AdaptiveLayout::resolve(spec, target_viewport),
        preserved_state: state,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec() -> AppViewSpec {
        AppViewSpec {
            app_id: 100,
            supports_inspector: true,
        }
    }

    fn valid_token(epoch: u32) -> CrossDeviceCapability {
        CrossDeviceCapability {
            peer_device_id: 0x0A97_0001,
            pairing_epoch: epoch,
            peer_class: DeviceClass::Laptop,
            service: DistributedServiceKind::AppHandoff,
            _reserved: [0; 2],
            rights: Rights::READ.union(Rights::WRITE),
        }
    }

    #[test]
    fn single_app_adapts_phone_to_laptop_preserving_state() {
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

        let phone_layout = AdaptiveLayout::resolve(spec(), phone);
        assert_eq!(phone_layout.mode, LayoutMode::SingleTaskTouch);
        assert_eq!(phone_layout.panes, 1);
        assert!(!phone_layout.inspector_visible);

        let state = AppHandoffState {
            app_id: 100,
            route_id: 3,
            draft_len: 56,
            scroll_offset_px: 240,
        };
        let result = handoff_app(spec(), laptop, state, valid_token(1), 1).expect("handoff ok");
        assert_eq!(result.target_layout.mode, LayoutMode::MultiWindow);
        assert_eq!(result.target_layout.panes, 3);
        assert!(result.target_layout.inspector_visible);
        assert_eq!(result.preserved_state, state);
    }

    #[test]
    fn handoff_rejects_revoked_epoch_and_wrong_service() {
        let laptop = Viewport {
            device_class: DeviceClass::Laptop,
            width_px: 1440,
            height_px: 900,
            touch_primary: false,
        };
        let state = AppHandoffState {
            app_id: 100,
            route_id: 1,
            draft_len: 0,
            scroll_offset_px: 0,
        };
        assert_eq!(
            handoff_app(spec(), laptop, state, valid_token(1), 2),
            Err(HandoffError::EpochMismatch)
        );
        let mut wrong = valid_token(1);
        wrong.service = DistributedServiceKind::Camera;
        assert_eq!(
            handoff_app(spec(), laptop, state, wrong, 1),
            Err(HandoffError::WrongService)
        );
    }
}
