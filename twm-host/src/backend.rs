//! twm-host backend abstraction
//!
//! Provides backend initialization for:
//! - `HeadlessBackend`: Smithay headless renderer / Pixman software renderer for testing & CI
//! - `WinitBackend`: Nested backend inside existing Wayland/X11 window
//! - `DrmBackend`: Skeleton/struct for DRM/KMS session (using `libseat`)

use anyhow::{anyhow, Result};
use log::{info, warn};
use smithay::backend::renderer::pixman::PixmanRenderer;
use smithay::utils::{Physical, Size};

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

/// Headless backend utilizing Smithay's Pixman CPU renderer.
#[allow(dead_code)]
pub struct HeadlessBackend {
    pub renderer: PixmanRenderer,
    pub size: Size<i32, Physical>,
}

impl HeadlessBackend {
    pub fn new() -> Result<Self> {
        info!("Initializing HeadlessBackend with PixmanRenderer");
        let renderer = PixmanRenderer::new()
            .map_err(|e| anyhow!("Failed to initialize PixmanRenderer: {e:?}"))?;
        let size = Size::from((1920, 1080));
        Ok(HeadlessBackend { renderer, size })
    }

    /// Run frame / render dispatch cycle.
    pub fn tick(&mut self) {
        // Frame pacing / headless rendering cycle
    }
}

/// Winit nested backend (renders inside an existing Wayland or X11 window).
#[allow(dead_code)]
pub struct WinitBackend {}

impl WinitBackend {
    pub fn new() -> Result<Self> {
        // The shell owns the nested graphics backend alongside Wayland surfaces,
        // so the host supervisor does not create a second window here.
        info!("Selecting Winit nested backend; graphics are initialized by the shell");
        Ok(WinitBackend {})
    }

    pub fn tick(&mut self) {}
}

/// DRM/KMS backend skeleton using libseat session management.
#[allow(dead_code)]
pub struct DrmBackend {
    pub session_active: bool,
}

impl DrmBackend {
    pub fn new() -> Result<Self> {
        info!("Initializing DrmBackend skeleton");
        let session_active = match smithay::backend::session::libseat::LibSeatSession::new() {
            Ok(_) => {
                info!("libseat session successfully created");
                true
            }
            Err(e) => {
                warn!("libseat session unavailable ({e}); running DRM skeleton");
                false
            }
        };
        Ok(DrmBackend { session_active })
    }

    pub fn tick(&mut self) {}
}

/// A type-erased handle to whatever backend is active.
pub enum BackendHandle {
    Headless(HeadlessBackend),
    Winit(WinitBackend),
    Drm(DrmBackend),
}

impl BackendHandle {
    pub fn new(mode: BackendMode) -> Result<Self> {
        match mode {
            BackendMode::Headless => Ok(BackendHandle::Headless(HeadlessBackend::new()?)),
            BackendMode::Winit => Ok(BackendHandle::Winit(WinitBackend::new()?)),
            BackendMode::Drm => Ok(BackendHandle::Drm(DrmBackend::new()?)),
        }
    }

    #[allow(dead_code)]
    pub fn mode(&self) -> BackendMode {
        match self {
            BackendHandle::Headless(_) => BackendMode::Headless,
            BackendHandle::Winit(_) => BackendMode::Winit,
            BackendHandle::Drm(_) => BackendMode::Drm,
        }
    }

    /// Drive one frame / event dispatch cycle.
    pub fn tick(&mut self) {
        match self {
            BackendHandle::Headless(b) => b.tick(),
            BackendHandle::Winit(b) => b.tick(),
            BackendHandle::Drm(b) => b.tick(),
        }
    }
}

/// Initialise the display backend.
pub fn init(mode: BackendMode) -> Result<BackendHandle> {
    BackendHandle::new(mode)
}
