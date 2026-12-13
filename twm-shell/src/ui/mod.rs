//! Compositor UI Subsystems (`twm-shell/src/ui`)
//!
//! Includes:
//! - `bar`: Integrated status bar with native [X] close button and dynamic widget API
//! - `dock`: Empty-workspace application dock
//! - `spotlight`: Fuzzel/KRunner-style modal application/command/calculator HUD
//! - `battery`: Low-battery perimeter red border overlay (#FF2020)
//! - `radial`: 8-slice circular pie menu overlay
//! - `osk`: Gamepad-navigable virtual on-screen keyboard overlay
//! - `render`: In-memory framebuffer compositing and PNG screenshot capture

pub mod anim;
pub mod bar;
pub mod bar_popups;
pub mod battery;
pub mod dock;
pub mod notifications;
pub mod osk;
pub mod polkit;
pub mod radial;
pub mod render;
pub mod spotlight;
pub mod sysmenu;
pub mod volume;

pub use anim::{HoverTarget, UiAnimations};
pub use bar::BarState;
pub use bar_popups::{BatteryPopupState, BrightnessPopupState, ClockPopupState};
pub use battery::BatteryState;
pub use dock::DockState;
pub use notifications::NotificationState;
pub use osk::OskState;
pub use polkit::PolkitPromptState;
pub use radial::RadialMenuState;
pub use spotlight::SpotlightState;
pub use sysmenu::SysMenuState;
pub use volume::VolumePopupState;

/// Run a command asynchronously on a background thread so it never blocks the compositor loop.
pub(crate) fn spawn_command_bg(mut cmd: std::process::Command) {
    cmd.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    std::thread::spawn(move || {
        let _ = cmd.status();
    });
}
