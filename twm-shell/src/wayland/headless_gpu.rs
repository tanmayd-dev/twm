//! GPU-accelerated offscreen headless backend (`/dev/dri/renderD*`) using GBM + EGL + GLES.
//!
//! Provides a 60Hz virtual output with `OutputDamageTracker`, hardware `dmabuf` import,
//! and live GPU framebuffer readback for screencopy/screenshots — matching `sway`
//! `WLR_BACKENDS=headless` without requiring a physical DRM master or nested window.

use anyhow::{anyhow, Context, Result};
use smithay::{
    backend::{
        allocator::{format::FormatSet, gbm::GbmDevice, Fourcc},
        egl::{EGLContext, EGLDisplay},
        renderer::{
            damage::OutputDamageTracker,
            gles::{GlesRenderer, GlesTexture},
            Bind, Color32F, ImportDma, Offscreen,
        },
    },
    output::Output,
    utils::{Buffer as BufferCoord, DeviceFd, Physical, Size},
};
use std::fs::OpenOptions;
use std::os::unix::fs::MetadataExt;
use std::os::unix::io::OwnedFd;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use super::drm::SurfaceElement;

/// Find the device ID (`st_rdev`) of the primary DRI render node if accessible.
pub fn find_render_node_path() -> Option<PathBuf> {
    let preferred = PathBuf::from("/dev/dri/renderD128");
    if preferred.exists() {
        return Some(preferred);
    }
    let entries = std::fs::read_dir("/dev/dri").ok()?;
    for entry in entries.flatten() {
        let p = entry.path();
        if p.file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with("renderD"))
        {
            return Some(p);
        }
    }
    None
}

pub fn render_node_dev_id() -> Option<libc::dev_t> {
    let path = find_render_node_path()?;
    let meta = std::fs::metadata(path).ok()?;
    Some(meta.rdev() as libc::dev_t)
}

pub struct HeadlessGpuState {
    _gbm: GbmDevice<DeviceFd>,
    pub renderer: GlesRenderer,
    pub render_dev_id: libc::dev_t,
    pub size: Size<i32, Physical>,
    pub target_tex: GlesTexture,
    pub damage_tracker: OutputDamageTracker,
    pub last_frame_at: Instant,
    pub frame_interval: Duration,
    pub has_presented: bool,
}

impl HeadlessGpuState {
    pub fn new(output: &Output, width: i32, height: i32) -> Result<Self> {
        let node_path = find_render_node_path()
            .ok_or_else(|| anyhow!("no /dev/dri/renderD* node found"))?;
        let render_dev_id = std::fs::metadata(&node_path)
            .map(|m| m.rdev() as libc::dev_t)
            .unwrap_or(0);
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&node_path)
            .with_context(|| format!("failed to open {}", node_path.display()))?;
        let dev_fd = DeviceFd::from(OwnedFd::from(file));
        let gbm = GbmDevice::new(dev_fd).context("failed to create GBM device on render node")?;
        let egl_display =
            unsafe { EGLDisplay::new(gbm.clone()) }.context("failed to initialize EGL display")?;
        let egl_context =
            EGLContext::new(&egl_display).context("failed to create EGL context")?;
        let mut renderer =
            unsafe { GlesRenderer::new(egl_context) }.context("failed to create GLES renderer")?;

        let buf_size: Size<i32, BufferCoord> = (width.max(1), height.max(1)).into();
        let target_tex: GlesTexture = renderer
            .create_buffer(Fourcc::Abgr8888, buf_size)
            .map_err(|e| anyhow!("failed to allocate offscreen texture: {e:?}"))?;

        let damage_tracker = OutputDamageTracker::from_output(output);

        Ok(Self {
            _gbm: gbm,
            renderer,
            render_dev_id,
            size: (width.max(1), height.max(1)).into(),
            target_tex,
            damage_tracker,
            last_frame_at: Instant::now() - Duration::from_millis(20),
            frame_interval: Duration::from_nanos(16_666_667),
            has_presented: false,
        })
    }

    pub fn dmabuf_formats(&self) -> FormatSet {
        self.renderer.dmabuf_formats()
    }

    pub(crate) fn render_frame(&mut self, elements: &[SurfaceElement], locked: bool) -> Result<bool> {
        let clear = if locked {
            Color32F::new(0.0, 0.0, 0.0, 1.0)
        } else {
            Color32F::new(0.157, 0.161, 0.137, 1.0)
        };
        let age = if self.has_presented { 1 } else { 0 };
        let mut fb = self
            .renderer
            .bind(&mut self.target_tex)
            .map_err(|e| anyhow!("failed to bind offscreen texture: {e:?}"))?;
        let res = self
            .damage_tracker
            .render_output(&mut self.renderer, &mut fb, age, elements, clear)
            .map_err(|e| anyhow!("headless GPU render_output failed: {e:?}"))?;
        self.has_presented = true;
        let now = Instant::now();
        let next_tick = self.last_frame_at + self.frame_interval;
        if now.duration_since(self.last_frame_at) <= self.frame_interval.saturating_mul(2)
            && next_tick <= now
        {
            self.last_frame_at = next_tick;
        } else {
            self.last_frame_at = now;
        }
        Ok(res.damage.is_some())
    }
}
