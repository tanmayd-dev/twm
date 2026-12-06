use anyhow::{anyhow, Result};
use log::info;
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
    /// Offscreen GPU-accelerated GBM/EGL/GLES compositor (60Hz virtual output)
    HeadlessGpu = 3,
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

    pub fn tick(&mut self) {}
}

/// Winit nested backend (renders inside an existing Wayland or X11 window).
#[allow(dead_code)]
pub struct WinitBackend {}

impl WinitBackend {
    pub fn new() -> Result<Self> {
        info!("Selecting Winit nested backend; graphics are initialized by the shell");
        Ok(WinitBackend {})
    }

    pub fn tick(&mut self) {}
}

/// Marker for the DRM/KMS backend, whose device lifecycle lives with the shell renderer.
#[allow(dead_code)]
pub struct DrmBackend;

impl DrmBackend {
    pub fn new() -> Result<Self> {
        info!("Selecting DRM/KMS backend; the shell initializes libseat and output rendering");
        Ok(DrmBackend)
    }

    pub fn tick(&mut self) {}
}

/// Marker for the offscreen GBM/EGL GPU headless backend, owned by the shell.
#[allow(dead_code)]
pub struct HeadlessGpuBackend;

impl HeadlessGpuBackend {
    pub fn new() -> Result<Self> {
        info!("Selecting HeadlessGpu backend; the shell initializes GBM/EGL offscreen rendering");
        Ok(HeadlessGpuBackend)
    }

    pub fn tick(&mut self) {}
}

/// A type-erased handle to whatever backend is active.
pub enum BackendHandle {
    Headless(HeadlessBackend),
    Winit(WinitBackend),
    Drm(DrmBackend),
    HeadlessGpu(HeadlessGpuBackend),
}

impl BackendHandle {
    pub fn new(mode: BackendMode) -> Result<Self> {
        match mode {
            BackendMode::Headless => Ok(BackendHandle::Headless(HeadlessBackend::new()?)),
            BackendMode::Winit => Ok(BackendHandle::Winit(WinitBackend::new()?)),
            BackendMode::Drm => Ok(BackendHandle::Drm(DrmBackend::new()?)),
            BackendMode::HeadlessGpu => Ok(BackendHandle::HeadlessGpu(HeadlessGpuBackend::new()?)),
        }
    }

    #[allow(dead_code)]
    pub fn mode(&self) -> BackendMode {
        match self {
            BackendHandle::Headless(_) => BackendMode::Headless,
            BackendHandle::Winit(_) => BackendMode::Winit,
            BackendHandle::Drm(_) => BackendMode::Drm,
            BackendHandle::HeadlessGpu(_) => BackendMode::HeadlessGpu,
        }
    }

    pub fn tick(&mut self) {
        match self {
            BackendHandle::Headless(b) => b.tick(),
            BackendHandle::Winit(b) => b.tick(),
            BackendHandle::Drm(b) => b.tick(),
            BackendHandle::HeadlessGpu(b) => b.tick(),
        }
    }
}

/// Initialise the display backend.
pub fn init(mode: BackendMode) -> Result<BackendHandle> {
    BackendHandle::new(mode)
}
