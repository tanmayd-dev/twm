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
pub mod clipboard;
pub mod dock;
pub mod emoji;
pub mod file_picker;
pub mod lockscreen;
pub mod mpris_card;
pub mod net_bt;
pub mod night_light;
pub mod notifications;
pub mod osk;
pub mod polkit;
pub mod radial;
pub mod render;
pub mod scratch_board;
pub mod screenshot;
pub mod share_picker;
pub mod spotlight;
pub mod sysmenu;
pub mod sysmon;
pub mod type_sprint;
pub mod volume;
pub mod wordle;

pub use anim::{HoverTarget, UiAnimations};
pub use bar::BarState;
pub use bar_popups::{BatteryPopupState, BrightnessPopupState, ClockPopupState};
pub use battery::BatteryState;
pub use clipboard::ClipboardState;
pub use dock::DockState;
pub use emoji::EmojiPickerState;
pub use file_picker::FilePickerState;
pub use lockscreen::LockScreenState;
pub use mpris_card::MprisTrackState;
pub use net_bt::{BluetoothPopupState, NetworkPopupState};
pub use night_light::NightLightState;
pub use notifications::NotificationState;
pub use osk::OskState;
pub use polkit::PolkitPromptState;
pub use radial::RadialMenuState;
pub use scratch_board::ScratchBoardState;
pub use screenshot::{ScreenshotMode, ScreenshotState};
pub use share_picker::SharePickerState;
pub use spotlight::SpotlightState;
pub use sysmenu::SysMenuState;
pub use sysmon::SysMonState;
pub use type_sprint::TypeSprintState;
pub use volume::VolumePopupState;
pub use wordle::WordleState;

/// Run a command asynchronously on a background thread so it never blocks the compositor loop.
pub(crate) fn spawn_command_bg(mut cmd: std::process::Command) {
    cmd.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    std::thread::spawn(move || {
        let _ = cmd.status();
    });
}
