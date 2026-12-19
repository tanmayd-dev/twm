//! Multi-output DRM/KMS renderer used by standalone TTY sessions.

use anyhow::{anyhow, Context, Result};
use smithay::{
    backend::{
        allocator::{
            format::FormatSet,
            gbm::{GbmAllocator, GbmBufferFlags, GbmDevice},
            Fourcc,
        },
        drm::{
            compositor::{FrameFlags, PrimaryPlaneElement},
            exporter::gbm::GbmFramebufferExporter,
            output::{DrmOutput, DrmOutputManager, DrmOutputRenderElements},
            DrmDevice, DrmDeviceFd, DrmDeviceNotifier, DrmEvent,
        },
        egl::{EGLContext, EGLDisplay},
        libinput::{LibinputInputBackend, LibinputSessionInterface},
        renderer::{
            element::{
                memory::MemoryRenderBufferRenderElement, render_elements,
                solid::SolidColorRenderElement, surface::WaylandSurfaceRenderElement,
            },
            gles::GlesRenderer,
            ImportAll, ImportMem,
        },
        session::{libseat::LibSeatSession, Session},
        udev::UdevBackend,
    },
    output::{Mode as WaylandMode, Output, PhysicalProperties, Scale},
    reexports::{
        drm::control::{self, connector, Device as ControlDevice, ModeTypeFlags},
        input::Libinput,
        rustix::fs::OFlags,
        wayland_server::{backend::GlobalId, DisplayHandle},
    },
    utils::{DeviceFd, Transform},
};
use std::collections::HashSet;

type GbmOutput =
    DrmOutput<GbmAllocator<DrmDeviceFd>, GbmFramebufferExporter<DrmDeviceFd>, (), DrmDeviceFd>;
type GbmOutputManager = DrmOutputManager<
    GbmAllocator<DrmDeviceFd>,
    GbmFramebufferExporter<DrmDeviceFd>,
    (),
    DrmDeviceFd,
>;
render_elements! {
    pub(crate) TwmRenderElement<R> where R: ImportAll + ImportMem;
    Surface=WaylandSurfaceRenderElement<R>,
    Solid=SolidColorRenderElement,
    Memory=MemoryRenderBufferRenderElement<R>,
}
pub(crate) type SurfaceElement = TwmRenderElement<GlesRenderer>;

/// One initialized physical connector + CRTC output.
pub struct PhysicalOutput {
    pub connector: connector::Handle,
    pub crtc: control::crtc::Handle,
    pub output: Output,
    pub output_global: Option<GlobalId>,
    surface: GbmOutput,
    frame_pending: bool,
    pub location: (i32, i32),
    pub size: (i32, i32),
}

/// Owns the DRM/KMS device, renderer, session, and active physical outputs.
pub struct PhysicalBackend {
    session: LibSeatSession,
    session_notifier: Option<smithay::backend::session::libseat::LibSeatSessionNotifier>,
    drm_notifier: Option<DrmDeviceNotifier>,
    udev_backend: Option<UdevBackend>,
    outputs: Vec<PhysicalOutput>,
    output_manager: GbmOutputManager,
    pub dpms_off: bool,
    pub(crate) renderer: GlesRenderer,
    input_context: Libinput,
}

impl PhysicalBackend {
    pub fn new() -> Result<Self> {
        let (mut session, session_notifier) =
            LibSeatSession::new().context("failed to acquire a libseat session")?;
        let mut input_context = Libinput::new_with_udev::<LibinputSessionInterface<LibSeatSession>>(
            session.clone().into(),
        );
        input_context
            .udev_assign_seat(&session.seat())
            .map_err(|_| anyhow!("libinput could not assign seat {}", session.seat()))?;
        let udev = UdevBackend::new(session.seat()).context("failed to monitor DRM devices")?;
        let path = udev
            .device_list()
            .map(|(_, path)| path.to_path_buf())
            .find(|path| {
                path.file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with("card"))
            })
            .ok_or_else(|| anyhow!("no DRM card was found on seat {}", session.seat()))?;

        let raw_fd = session
            .open(
                &path,
                OFlags::RDWR | OFlags::CLOEXEC | OFlags::NOCTTY | OFlags::NONBLOCK,
            )
            .with_context(|| format!("libseat could not open {}", path.display()))?;
        let drm_fd = DrmDeviceFd::new(DeviceFd::from(raw_fd));
        let (device, drm_notifier) =
            DrmDevice::new(drm_fd.clone(), true).context("failed to initialize DRM device")?;

        let gbm = GbmDevice::new(drm_fd.clone()).context("failed to initialize GBM")?;
        let egl_display = unsafe { EGLDisplay::new(gbm.clone()) }
            .context("failed to initialize EGL display for GBM")?;
        let egl_context =
            EGLContext::new(&egl_display).context("failed to initialize EGL context")?;
        let mut renderer = unsafe { GlesRenderer::new(egl_context) }
            .context("failed to initialize GLES renderer")?;

        let render_formats = renderer
            .egl_context()
            .dmabuf_render_formats()
            .iter()
            .copied()
            .collect::<Vec<_>>();
        let mut output_manager = DrmOutputManager::new(
            device,
            GbmAllocator::new(
                gbm.clone(),
                GbmBufferFlags::RENDERING | GbmBufferFlags::SCANOUT,
            ),
            GbmFramebufferExporter::new(gbm.clone(), None),
            Some(gbm),
            [Fourcc::Argb8888, Fourcc::Xrgb8888],
            render_formats,
        );

        let mut outputs = Vec::new();
        init_connected_outputs(&mut output_manager, &mut renderer, &mut outputs)?;
        if outputs.is_empty() {
            return Err(anyhow!(
                "no connected DRM output with a compatible CRTC was found"
            ));
        }

        Ok(Self {
            session,
            session_notifier: Some(session_notifier),
            drm_notifier: Some(drm_notifier),
            udev_backend: Some(udev),
            outputs,
            output_manager,
            dpms_off: false,
            renderer,
            input_context,
        })
    }

    pub fn outputs(&self) -> &[PhysicalOutput] {
        &self.outputs
    }

    pub fn output(&self) -> &Output {
        &self.outputs[0].output
    }

    pub fn size(&self) -> (i32, i32) {
        self.outputs.first().map(|o| o.size).unwrap_or((0, 0))
    }

    pub fn register_output_globals(&mut self, dh: &DisplayHandle) {
        for out in &mut self.outputs {
            if out.output_global.is_none() {
                out.output_global = Some(out.output.create_global::<crate::wayland::WaylandState>(dh));
            }
        }
    }

    pub fn take_drm_notifier(&mut self) -> Option<DrmDeviceNotifier> {
        self.drm_notifier.take()
    }

    pub fn take_session_notifier(
        &mut self,
    ) -> Option<smithay::backend::session::libseat::LibSeatSessionNotifier> {
        self.session_notifier.take()
    }

    pub fn take_udev_backend(&mut self) -> Option<UdevBackend> {
        self.udev_backend.take()
    }

    pub fn input_backend(&self) -> LibinputInputBackend {
        LibinputInputBackend::new(self.input_context.clone())
    }

    pub fn change_vt(&mut self, vt: i32) -> Result<()> {
        self.session
            .change_vt(vt)
            .map_err(|error| anyhow!("failed to switch to VT {vt}: {error:?}"))
    }

    pub(crate) fn frame_ready(&self) -> bool {
        !self.dpms_off
            && self.output_manager.device().is_active()
            && self.outputs.iter().any(|out| !out.frame_pending)
    }

    pub(crate) fn output_frame_ready(&self, index: usize) -> bool {
        !self.dpms_off
            && self.outputs
                .get(index)
                .is_some_and(|out| !out.frame_pending && self.output_manager.device().is_active())
    }

    pub(crate) fn is_frame_pending(&self) -> bool {
        self.outputs.iter().any(|out| out.frame_pending)
    }

    pub(crate) fn drm_device_id(&self) -> u64 {
        self.output_manager.device().device_id()
    }

    pub(crate) fn dmabuf_formats(&self) -> FormatSet {
        use smithay::backend::renderer::ImportDma;
        self.renderer.dmabuf_formats()
    }

    pub(crate) fn drm_fd(&self) -> DrmDeviceFd {
        self.output_manager.device().device_fd().clone()
    }

    pub fn is_active(&self) -> bool {
        self.output_manager.device().is_active()
    }

    pub fn set_dpms(&mut self, on: bool) {
        let off = !on;
        if self.dpms_off == off {
            return;
        }
        self.dpms_off = off;
        if !self.output_manager.device().is_active() {
            return;
        }
        for out in &mut self.outputs {
            if off {
                if let Err(error) = out.surface.with_compositor(|compositor| compositor.clear()) {
                    log::warn!("DRM DPMS off failed for {}: {error:?}", out.output.name());
                } else {
                    out.frame_pending = false;
                }
            } else if let Err(error) = out
                .surface
                .with_compositor(|compositor| compositor.reset_state())
            {
                log::warn!("DRM DPMS on reset failed for {}: {error:?}", out.output.name());
            }
        }
    }

    pub fn set_gamma_gains(&mut self, gains: [f32; 3]) {
        if !self.output_manager.device().is_active() {
            return;
        }
        let dev = self.output_manager.device();
        for out in &self.outputs {
            let Ok(crtc_info) = dev.get_crtc(out.crtc) else {
                continue;
            };
            let len = crtc_info.gamma_length() as usize;
            if len < 2 {
                continue;
            }
            let denom = (len - 1) as f32;
            let build = |gain: f32| -> Vec<u16> {
                (0..len)
                    .map(|i| ((i as f32 / denom) * gain * 65535.0).round().clamp(0.0, 65535.0) as u16)
                    .collect()
            };
            let r = build(gains[0]);
            let g = build(gains[1]);
            let b = build(gains[2]);
            let _ = dev.set_gamma(out.crtc, &r, &g, &b);
        }
    }

    /// Re-scan DRM connectors after udev hotplug events, adding newly connected
    /// monitors and removing disconnected ones. Returns `true` if the active
    /// output set changed.
    pub fn sync_connectors(&mut self, dh: &DisplayHandle) -> Result<bool> {
        if !self.output_manager.device().is_active() {
            return Ok(false);
        }
        let resources = self
            .output_manager
            .device()
            .resource_handles()
            .context("failed to query DRM resources during hotplug")?;

        let mut connected_set = HashSet::new();
        for &handle in resources.connectors() {
            if let Ok(info) = self.output_manager.device().get_connector(handle, true) {
                if info.state() == connector::State::Connected && !info.modes().is_empty() {
                    connected_set.insert(handle);
                }
            }
        }

        let mut changed = false;
        let mut idx = 0;
        while idx < self.outputs.len() {
            if !connected_set.contains(&self.outputs[idx].connector) {
                let removed = self.outputs.remove(idx);
                log::info!("DRM output {} disconnected", removed.output.name());
                if let Some(global) = removed.output_global {
                    dh.remove_global::<crate::wayland::WaylandState>(global);
                }
                changed = true;
            } else {
                idx += 1;
            }
        }

        let before = self.outputs.len();
        init_connected_outputs(&mut self.output_manager, &mut self.renderer, &mut self.outputs)?;
        if self.outputs.len() != before {
            self.register_output_globals(dh);
            changed = true;
        }

        if changed {
            recompute_horizontal_layout(&mut self.outputs);
        }
        Ok(changed)
    }

    pub(crate) fn present_output(
        &mut self,
        index: usize,
        elements: &[SurfaceElement],
    ) -> Result<(bool, bool)> {
        if !self.output_manager.device().is_active() {
            return Ok((false, false));
        }
        let Some(out) = self.outputs.get_mut(index) else {
            return Ok((false, false));
        };
        if out.frame_pending {
            return Ok((false, false));
        }
        let result = out
            .surface
            .render_frame(
                &mut self.renderer,
                elements,
                [0.157, 0.161, 0.137, 1.0],
                FrameFlags::DEFAULT,
            )
            .map_err(|error| anyhow!("DRM frame rendering failed: {error:?}"))?;
        if result.is_empty {
            return Ok((false, false));
        }
        let is_direct_scanout = matches!(result.primary_element, PrimaryPlaneElement::Element(_));
        // Keep the swapchain sync wait for correctness when the driver does not pass
        // explicit KMS acquire fences; direct scanout frames bypass this branch.
        if result.needs_sync() {
            if let PrimaryPlaneElement::Swapchain(element) = result.primary_element {
                element
                    .sync
                    .wait()
                    .map_err(|error| anyhow!("failed to synchronize DRM frame: {error:?}"))?;
            }
        }
        out.surface
            .queue_frame(())
            .map_err(|error| anyhow!("failed to queue DRM frame: {error:?}"))?;
        out.frame_pending = true;
        Ok((true, is_direct_scanout))
    }

    pub fn frame_submitted(&mut self, crtc: control::crtc::Handle) -> Result<()> {
        let Some(out) = self
            .outputs
            .iter_mut()
            .find(|out| out.surface.crtc() == crtc && out.frame_pending)
        else {
            return Ok(());
        };
        out.surface
            .frame_submitted()
            .map_err(|error| anyhow!("failed to finish DRM frame: {error:?}"))?;
        out.frame_pending = false;
        Ok(())
    }

    pub fn handle_drm_event(&mut self, event: DrmEvent) -> Result<()> {
        match event {
            DrmEvent::VBlank(crtc) => self.frame_submitted(crtc),
            DrmEvent::Error(error) => Err(anyhow!("DRM event error: {error:?}")),
        }
    }

    pub fn pause(&mut self) {
        self.input_context.suspend();
        self.output_manager.pause();
        for out in &mut self.outputs {
            out.frame_pending = false;
        }
    }

    pub fn resume(&mut self) -> Result<()> {
        self.input_context
            .resume()
            .map_err(|_| anyhow!("libinput failed to resume after VT activation"))?;
        self.output_manager
            .device_mut()
            .activate(false)
            .context("failed to reactivate DRM device")?;
        for out in &mut self.outputs {
            out.frame_pending = false;
        }
        Ok(())
    }
}

impl Drop for PhysicalBackend {
    fn drop(&mut self) {
        if self.output_manager.device().is_active() {
            log::info!("Releasing active DRM outputs without replaying Smithay's saved KMS state");
            // Smithay 0.7 replays every saved property in AtomicDrmDevice::drop.
            // The kernel rejects immutable properties from that snapshot with EINVAL.
            // Pausing makes surface/device teardown skip those ioctls; the DRM
            // device performs its normal cleanup when the final fd is closed.
            self.output_manager.pause();
            for out in &mut self.outputs {
                out.frame_pending = false;
            }
        }
    }
}

fn init_connected_outputs(
    output_manager: &mut GbmOutputManager,
    renderer: &mut GlesRenderer,
    outputs: &mut Vec<PhysicalOutput>,
) -> Result<()> {
    let resources = output_manager
        .device()
        .resource_handles()
        .context("failed to query DRM resources")?;
    let mut used_connectors: HashSet<_> = outputs.iter().map(|o| o.connector).collect();
    let mut used_crtcs: HashSet<_> = outputs.iter().map(|o| o.crtc).collect();

    for &connector_handle in resources.connectors() {
        if used_connectors.contains(&connector_handle) {
            continue;
        }
        let Ok(info) = output_manager.device().get_connector(connector_handle, true) else {
            continue;
        };
        if info.state() != connector::State::Connected || info.modes().is_empty() {
            continue;
        }
        let mode = info
            .modes()
            .iter()
            .find(|mode| mode.mode_type().contains(ModeTypeFlags::PREFERRED))
            .copied()
            .unwrap_or(info.modes()[0]);

        let mut selected_crtc = None;
        for &encoder_handle in info.encoders() {
            let Ok(encoder) = output_manager.device().get_encoder(encoder_handle) else {
                continue;
            };
            if let Some(crtc) = resources
                .filter_crtcs(encoder.possible_crtcs())
                .into_iter()
                .find(|crtc| {
                    !used_crtcs.contains(crtc)
                        && output_manager
                            .device()
                            .planes(crtc)
                            .is_ok_and(|planes| !planes.primary.is_empty())
                })
            {
                selected_crtc = Some(crtc);
                break;
            }
        }
        let Some(crtc) = selected_crtc else {
            continue;
        };

        let mode_size = mode.size();
        let connector_name = format!("{}-{}", info.interface().as_str(), info.interface_id());
        let (physical_width, physical_height) = info.size().unwrap_or((0, 0));
        let output = Output::new(
            connector_name,
            PhysicalProperties {
                size: (physical_width as i32, physical_height as i32).into(),
                subpixel: info.subpixel().into(),
                make: "Unknown".to_string(),
                model: "DRM output".to_string(),
            },
        );
        let wayland_mode = WaylandMode::from(mode);
        output.set_preferred(wayland_mode);
        output.change_current_state(
            Some(wayland_mode),
            Some(Transform::Normal),
            Some(Scale::Integer(1)),
            Some((0, 0).into()),
        );

        let planes = output_manager
            .device()
            .planes(&crtc)
            .context("failed to query DRM planes for output")?;
        let empty = DrmOutputRenderElements::<GlesRenderer, SurfaceElement>::default();
        let surface = match output_manager.initialize_output::<_, SurfaceElement>(
            crtc,
            mode,
            &[info.handle()],
            &output,
            Some(planes),
            renderer,
            &empty,
        ) {
            Ok(surf) => surf,
            Err(error) => {
                log::warn!(
                    "Skipping DRM output {} due to initialization failure: {error:?}",
                    output.name()
                );
                continue;
            }
        };

        log::info!(
            "DRM output {} initialized at {}x{}",
            output.name(),
            mode_size.0,
            mode_size.1
        );
        used_connectors.insert(connector_handle);
        used_crtcs.insert(crtc);
        outputs.push(PhysicalOutput {
            connector: connector_handle,
            crtc,
            output,
            output_global: None,
            surface,
            frame_pending: false,
            location: (0, 0),
            size: (mode_size.0 as i32, mode_size.1 as i32),
        });
    }

    recompute_horizontal_layout(outputs);
    Ok(())
}

fn recompute_horizontal_layout(outputs: &mut [PhysicalOutput]) {
    let mut x_cursor = 0i32;
    for out in outputs {
        out.location = (x_cursor, 0);
        out.output.change_current_state(
            None,
            None,
            None,
            Some((x_cursor, 0).into()),
        );
        x_cursor += out.size.0.max(1);
    }
}
