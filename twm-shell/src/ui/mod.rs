//! Compositor UI Subsystems (`twm-shell/src/ui`)
//!
//! Includes:
//! - `bar`: Integrated status bar with native [X] close button and dynamic widget API
//! - `dock`: Empty-workspace application dock
//! - `spotlight`: Fuzzel/KRunner-style modal application/command/calculator HUD
//! - `battery`: Low-battery perimeter red border overlay (#FF2020)
//! - `render`: In-memory framebuffer compositing and PNG screenshot capture

pub mod bar;
pub mod battery;
pub mod dock;
pub mod render;
pub mod spotlight;

pub use bar::BarState;
pub use battery::BatteryState;
pub use dock::DockState;
pub use spotlight::SpotlightState;
