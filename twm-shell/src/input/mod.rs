//! Input Subsystem (`twm-shell/src/input`)
//!
//! Includes:
//! - `gamepad`: PS3 Controller / Gamepad WM navigation mode & analog mouse/scroll emulation
//! - `tablet`: Wacom tablet-v2 high-precision events & surface confinement

pub mod evdev_gamepad;
pub mod gamepad;
pub mod keyboard;
pub mod tablet;

pub use evdev_gamepad::{list_event_device_paths, EvdevGamepad};
pub use gamepad::{process_gamepad_event, GamepadState};
pub use keyboard::{process_key_event, KeyModifiers};
pub use tablet::{process_tablet_event, TabletState};
