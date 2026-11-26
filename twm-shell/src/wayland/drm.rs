//! Single-output DRM/KMS renderer used by standalone TTY sessions.

use anyhow::{anyhow, Context, Result};
use smithay::{
    backend::{
        allocator::{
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
                render_elements, solid::SolidColorRenderElement,
                surface::WaylandSurfaceRenderElement,
            },
            gles::GlesRenderer,
            ImportAll,
        },
        session::{libseat::LibSeatSession, Session},
        udev::UdevBackend,
    },
    output::{Mode as WaylandMode, Output, PhysicalProperties, Scale},
    reexports::{
        drm::control::{self, connector, Device as ControlDevice, ModeTypeFlags},
        input::Libinput,
        rustix::fs::OFlags,
    },
    utils::{DeviceFd, Transform},
};

type GbmOutput =
    DrmOutput<GbmAllocator<DrmDeviceFd>, GbmFramebufferExporter<DrmDeviceFd>, (), DrmDeviceFd>;
type GbmOutputManager = DrmOutputManager<
    GbmAllocator<DrmDeviceFd>,
    GbmFramebufferExporter<DrmDeviceFd>,
    (),
    DrmDeviceFd,
>;
render_elements! {
    pub(crate) TwmRenderElement<R> where R: ImportAll;
    Surface=WaylandSurfaceRenderElement<R>,
    Solid=SolidColorRenderElement,
}
pub(crate) type SurfaceElement = TwmRenderElement<GlesRenderer>;

/// Owns the resources required to render one physical output.
pub struct PhysicalBackend {
    session_notifier: Option<smithay::backend::session::libseat::LibSeatSessionNotifier>,
    drm_notifier: Option<DrmDeviceNotifier>,
    output: Output,
    output_surface: GbmOutput,
    output_manager: GbmOutputManager,
    pub(crate) renderer: GlesRenderer,
    frame_pending: bool,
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

        let (connector_info, mode, crtc) = choose_output(&device)?;
        let gbm = GbmDevice::new(drm_fd.clone()).context("failed to initialize GBM")?;
        let egl_display = unsafe { EGLDisplay::new(gbm.clone()) }
            .context("failed to initialize EGL display for GBM")?;
        let egl_context =
            EGLContext::new(&egl_display).context("failed to initialize EGL context")?;
        let mut renderer = unsafe { GlesRenderer::new(egl_context) }
            .context("failed to initialize GLES renderer")?;

        let mode_size = mode.size();
        let connector_name = format!(
            "{}-{}",
            connector_info.interface().as_str(),
            connector_info.interface_id()
        );
        let (physical_width, physical_height) = connector_info.size().unwrap_or((0, 0));
        let output = Output::new(
            connector_name,
            PhysicalProperties {
                size: (physical_width as i32, physical_height as i32).into(),
                subpixel: connector_info.subpixel().into(),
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
        let planes = output_manager
            .device()
            .planes(&crtc)
            .context("failed to query DRM planes for the selected output")?;
        let empty = DrmOutputRenderElements::<GlesRenderer, SurfaceElement>::default();
        let output_surface = output_manager
            .initialize_output::<_, SurfaceElement>(
                crtc,
                mode,
                &[connector_info.handle()],
                &output,
                Some(planes),
                &mut renderer,
                &empty,
            )
            .map_err(|error| anyhow!("failed to initialize DRM output: {error:?}"))?;

        log::info!(
            "DRM output {} selected at {}x{}",
            output.name(),
            mode_size.0,
            mode_size.1
        );
        Ok(Self {
            session_notifier: Some(session_notifier),
            drm_notifier: Some(drm_notifier),
            output,
            output_manager,
            output_surface,
            renderer,
            frame_pending: false,
            input_context,
        })
    }

    pub fn output(&self) -> &Output {
        &self.output
    }

    pub fn size(&self) -> (i32, i32) {
        self.output
            .current_mode()
            .map(|mode| (mode.size.w, mode.size.h))
            .unwrap_or((0, 0))
    }

    pub fn take_drm_notifier(&mut self) -> Option<DrmDeviceNotifier> {
        self.drm_notifier.take()
    }

    pub fn take_session_notifier(
        &mut self,
    ) -> Option<smithay::backend::session::libseat::LibSeatSessionNotifier> {
        self.session_notifier.take()
    }

    pub fn input_backend(&self) -> LibinputInputBackend {
        LibinputInputBackend::new(self.input_context.clone())
    }

    pub(crate) fn frame_ready(&self) -> bool {
        !self.frame_pending && self.output_manager.device().is_active()
    }

    pub(crate) fn present(&mut self, elements: &[SurfaceElement]) -> Result<bool> {
        if self.frame_pending || !self.output_manager.device().is_active() {
            return Ok(false);
        }
        let result = self
            .output_surface
            .render_frame(
                &mut self.renderer,
                elements,
                [0.08, 0.10, 0.14, 1.0],
                FrameFlags::DEFAULT,
            )
            .map_err(|error| anyhow!("DRM frame rendering failed: {error:?}"))?;
        if result.is_empty {
            return Ok(false);
        }
        if result.needs_sync() {
            if let PrimaryPlaneElement::Swapchain(element) = result.primary_element {
                element
                    .sync
                    .wait()
                    .map_err(|error| anyhow!("failed to synchronize DRM frame: {error:?}"))?;
            }
        }
        self.output_surface
            .queue_frame(())
            .map_err(|error| anyhow!("failed to queue DRM frame: {error:?}"))?;
        self.frame_pending = true;
        Ok(true)
    }

    pub fn frame_submitted(&mut self, crtc: control::crtc::Handle) -> Result<()> {
        if crtc != self.output_surface.crtc() || !self.frame_pending {
            return Ok(());
        }
        self.output_surface
            .frame_submitted()
            .map_err(|error| anyhow!("failed to finish DRM frame: {error:?}"))?;
        self.frame_pending = false;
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
        self.frame_pending = false;
    }

    pub fn resume(&mut self) -> Result<()> {
        self.input_context
            .resume()
            .map_err(|_| anyhow!("libinput failed to resume after VT activation"))?;
        self.output_manager
            .device_mut()
            .activate(false)
            .context("failed to reactivate DRM device")?;
        self.frame_pending = false;
        Ok(())
    }
}

impl Drop for PhysicalBackend {
    fn drop(&mut self) {
        if self.output_manager.device().is_active() {
            log::info!("Releasing active DRM output without replaying Smithay's saved KMS state");
            // Smithay 0.7 replays every saved property in AtomicDrmDevice::drop.
            // The kernel rejects immutable properties from that snapshot with EINVAL.
            // Pausing makes surface/device teardown skip those ioctls; the DRM
            // device performs its normal cleanup when the final fd is closed.
            // Do not suspend libinput here; it is dropped immediately afterward.
            // DrmDeviceFd also attempts to drop master when its final Arc drops.
            self.output_manager.pause();
            self.frame_pending = false;
        }
    }
}

fn choose_output(
    device: &DrmDevice,
) -> Result<(connector::Info, control::Mode, control::crtc::Handle)> {
    let resources = device
        .resource_handles()
        .context("failed to query DRM resources")?;
    for &connector_handle in resources.connectors() {
        let info = device
            .get_connector(connector_handle, true)
            .with_context(|| format!("failed to query connector {connector_handle:?}"))?;
        if info.state() != connector::State::Connected || info.modes().is_empty() {
            continue;
        }
        let mode = info
            .modes()
            .iter()
            .find(|mode| mode.mode_type().contains(ModeTypeFlags::PREFERRED))
            .copied()
            .unwrap_or(info.modes()[0]);
        for &encoder_handle in info.encoders() {
            let encoder = device
                .get_encoder(encoder_handle)
                .with_context(|| format!("failed to query encoder {encoder_handle:?}"))?;
            if let Some(crtc) = resources
                .filter_crtcs(encoder.possible_crtcs())
                .into_iter()
                .find(|crtc| {
                    device
                        .planes(crtc)
                        .is_ok_and(|planes| !planes.primary.is_empty())
                })
            {
                return Ok((info, mode, crtc));
            }
        }
    }
    Err(anyhow!(
        "no connected DRM output with a compatible CRTC was found"
    ))
}
