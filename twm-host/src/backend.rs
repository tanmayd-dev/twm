//! twm-host backend abstraction
//!
//! In Milestone 1 these are stubs. Real Smithay DRM/KMS and WinitBackend
//! will be wired up in Milestone 2.

use anyhow::Result;
use log::info;

/// Which display backend to use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum BackendMode {
    /// Real DRM/KMS display (production)
    Drm = 0,
    /// No display — for headless testing & CI
    Headless = 1,
    /// Render into an existing Wayland/X11 window (nested)
    Winit = 2,
}

/// Initialise the display backend.
///
/// In M1 this is a no-op stub so we can compile and test IPC + hot-reload
/// without a real GPU or display server.
pub fn init(mode: BackendMode) -> Result<()> {
    match mode {
        BackendMode::Drm => {
            info!("DRM/KMS backend selected (stub — will be wired in M2)");
        }
        BackendMode::Headless => {
            info!("Headless backend selected (stub)");
        }
        BackendMode::Winit => {
            info!("Winit backend selected (stub — will be wired in M2)");
        }
    }
    Ok(())
}

/// A type-erased handle to whatever backend is active.
///
/// Extended in M2 when real Smithay types are introduced.
#[allow(dead_code)]
pub struct BackendHandle {
    pub mode: BackendMode,
}

#[allow(dead_code)]
impl BackendHandle {
    pub fn new(mode: BackendMode) -> Self {
        BackendHandle { mode }
    }

    /// Drive one frame / event dispatch cycle.
    pub fn tick(&mut self) {
        // No-op in M1; real implementation dispatches DRM/winit events.
    }
}
