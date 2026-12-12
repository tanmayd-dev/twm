//! `ext_image_copy_capture_v1` and `ext_image_capture_source_v1` implementation
//! for PipeWire / `xdg-desktop-portal-wlr` screen sharing and recording.

use smithay::{
    output::Output,
    reexports::wayland_server::{
        backend::{ClientId, GlobalId},
        protocol::{wl_buffer::WlBuffer, wl_output, wl_shm},
        Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource, WEnum,
    },
    utils::{Logical, Physical, Rectangle, Size},
};
use std::sync::{Arc, Mutex};
use wayland_protocols::ext::{
    image_capture_source::v1::server::{
        ext_image_capture_source_v1::{self, ExtImageCaptureSourceV1},
        ext_output_image_capture_source_manager_v1::{
            self, ExtOutputImageCaptureSourceManagerV1,
        },
    },
    image_copy_capture::v1::server::{
        ext_image_copy_capture_cursor_session_v1::{
            self, ExtImageCopyCaptureCursorSessionV1,
        },
        ext_image_copy_capture_frame_v1::{self, ExtImageCopyCaptureFrameV1, FailureReason},
        ext_image_copy_capture_manager_v1::{self, ExtImageCopyCaptureManagerV1, Options},
        ext_image_copy_capture_session_v1::{self, ExtImageCopyCaptureSessionV1},
    },
};

use super::{drm::SurfaceElement, screencopy};

pub struct ExtImageCopyCaptureState {
    _source_global: GlobalId,
    _manager_global: GlobalId,
}

#[derive(Debug, Clone)]
pub struct PendingExtCapture {
    pub frame: ExtImageCopyCaptureFrameV1,
    pub buffer: WlBuffer,
    pub output: Option<Output>,
    pub overlay_cursor: bool,
}

pub struct ExtCaptureSourceData {
    output: Option<Output>,
}

pub struct ExtCaptureSessionData {
    output: Option<Output>,
    paint_cursors: bool,
    active_frame: Arc<Mutex<bool>>,
}

pub struct ExtCaptureCursorSessionData {
    got_session: Mutex<bool>,
}

pub struct ExtCaptureFrameData {
    output: Option<Output>,
    paint_cursors: bool,
    session_active_frame: Arc<Mutex<bool>>,
    buffer: Mutex<Option<WlBuffer>>,
    captured: Mutex<bool>,
}

pub trait ExtImageCopyCaptureHandler: Sized {
    fn output_size(&self, output: Option<&Output>) -> Size<i32, Logical>;
    fn queue_ext_capture(&mut self, request: PendingExtCapture);
}

impl ExtImageCopyCaptureState {
    pub fn new<D>(display: &DisplayHandle) -> Self
    where
        D: GlobalDispatch<ExtOutputImageCaptureSourceManagerV1, ()>
            + Dispatch<ExtOutputImageCaptureSourceManagerV1, ()>
            + Dispatch<ExtImageCaptureSourceV1, ExtCaptureSourceData>
            + GlobalDispatch<ExtImageCopyCaptureManagerV1, ()>
            + Dispatch<ExtImageCopyCaptureManagerV1, ()>
            + Dispatch<ExtImageCopyCaptureSessionV1, ExtCaptureSessionData>
            + Dispatch<ExtImageCopyCaptureCursorSessionV1, ExtCaptureCursorSessionData>
            + Dispatch<ExtImageCopyCaptureFrameV1, ExtCaptureFrameData>
            + ExtImageCopyCaptureHandler
            + 'static,
    {
        let _source_global =
            display.create_global::<D, ExtOutputImageCaptureSourceManagerV1, _>(1, ());
        let _manager_global =
            display.create_global::<D, ExtImageCopyCaptureManagerV1, _>(1, ());
        Self {
            _source_global,
            _manager_global,
        }
    }
}

impl<D> GlobalDispatch<ExtOutputImageCaptureSourceManagerV1, (), D> for ExtImageCopyCaptureState
where
    D: GlobalDispatch<ExtOutputImageCaptureSourceManagerV1, ()>
        + Dispatch<ExtOutputImageCaptureSourceManagerV1, ()>
        + Dispatch<ExtImageCaptureSourceV1, ExtCaptureSourceData>
        + 'static,
{
    fn bind(
        _state: &mut D,
        _handle: &DisplayHandle,
        _client: &Client,
        resource: New<ExtOutputImageCaptureSourceManagerV1>,
        _global_data: &(),
        data_init: &mut DataInit<'_, D>,
    ) {
        data_init.init(resource, ());
    }
}

impl<D> Dispatch<ExtOutputImageCaptureSourceManagerV1, (), D> for ExtImageCopyCaptureState
where
    D: Dispatch<ExtOutputImageCaptureSourceManagerV1, ()>
        + Dispatch<ExtImageCaptureSourceV1, ExtCaptureSourceData>
        + 'static,
{
    fn request(
        _state: &mut D,
        _client: &Client,
        _resource: &ExtOutputImageCaptureSourceManagerV1,
        request: ext_output_image_capture_source_manager_v1::Request,
        _data: &(),
        _dhandle: &DisplayHandle,
        data_init: &mut DataInit<'_, D>,
    ) {
        match request {
            ext_output_image_capture_source_manager_v1::Request::CreateSource {
                source,
                output,
            } => {
                let output_ref = Output::from_resource(&output);
                data_init.init(source, ExtCaptureSourceData { output: output_ref });
            }
            ext_output_image_capture_source_manager_v1::Request::Destroy => {}
            _ => unreachable!(),
        }
    }
}

impl<D> Dispatch<ExtImageCaptureSourceV1, ExtCaptureSourceData, D> for ExtImageCopyCaptureState
where
    D: Dispatch<ExtImageCaptureSourceV1, ExtCaptureSourceData> + 'static,
{
    fn request(
        _state: &mut D,
        _client: &Client,
        _resource: &ExtImageCaptureSourceV1,
        request: ext_image_capture_source_v1::Request,
        _data: &ExtCaptureSourceData,
        _dhandle: &DisplayHandle,
        _data_init: &mut DataInit<'_, D>,
    ) {
        match request {
            ext_image_capture_source_v1::Request::Destroy => {}
            _ => unreachable!(),
        }
    }
}

impl<D> GlobalDispatch<ExtImageCopyCaptureManagerV1, (), D> for ExtImageCopyCaptureState
where
    D: GlobalDispatch<ExtImageCopyCaptureManagerV1, ()>
        + Dispatch<ExtImageCopyCaptureManagerV1, ()>
        + Dispatch<ExtImageCopyCaptureSessionV1, ExtCaptureSessionData>
        + Dispatch<ExtImageCopyCaptureCursorSessionV1, ExtCaptureCursorSessionData>
        + Dispatch<ExtImageCopyCaptureFrameV1, ExtCaptureFrameData>
        + ExtImageCopyCaptureHandler
        + 'static,
{
    fn bind(
        _state: &mut D,
        _handle: &DisplayHandle,
        _client: &Client,
        resource: New<ExtImageCopyCaptureManagerV1>,
        _global_data: &(),
        data_init: &mut DataInit<'_, D>,
    ) {
        data_init.init(resource, ());
    }
}

impl<D> Dispatch<ExtImageCopyCaptureManagerV1, (), D> for ExtImageCopyCaptureState
where
    D: Dispatch<ExtImageCopyCaptureManagerV1, ()>
        + Dispatch<ExtImageCopyCaptureSessionV1, ExtCaptureSessionData>
        + Dispatch<ExtImageCopyCaptureCursorSessionV1, ExtCaptureCursorSessionData>
        + Dispatch<ExtImageCopyCaptureFrameV1, ExtCaptureFrameData>
        + ExtImageCopyCaptureHandler
        + 'static,
{
    fn request(
        state: &mut D,
        _client: &Client,
        resource: &ExtImageCopyCaptureManagerV1,
        request: ext_image_copy_capture_manager_v1::Request,
        _data: &(),
        _dhandle: &DisplayHandle,
        data_init: &mut DataInit<'_, D>,
    ) {
        match request {
            ext_image_copy_capture_manager_v1::Request::CreateSession {
                session,
                source,
                options,
            } => {
                let paint_cursors = match options {
                    WEnum::Value(opts) => opts.contains(Options::PaintCursors),
                    WEnum::Unknown(raw) => {
                        resource.post_error(
                            ext_image_copy_capture_manager_v1::Error::InvalidOption,
                            format!("invalid capture options: {raw}"),
                        );
                        return;
                    }
                };
                let output = source
                    .data::<ExtCaptureSourceData>()
                    .and_then(|d| d.output.clone());
                let size = state.output_size(output.as_ref());
                let w = size.w.max(1) as u32;
                let h = size.h.max(1) as u32;
                let session_obj = data_init.init(
                    session,
                    ExtCaptureSessionData {
                        output,
                        paint_cursors,
                        active_frame: Arc::new(Mutex::new(false)),
                    },
                );
                session_obj.buffer_size(w, h);
                session_obj.shm_format(wl_shm::Format::Argb8888);
                session_obj.shm_format(wl_shm::Format::Xrgb8888);
                session_obj.done();
            }
            ext_image_copy_capture_manager_v1::Request::CreatePointerCursorSession {
                session,
                source: _,
                pointer: _,
            } => {
                data_init.init(
                    session,
                    ExtCaptureCursorSessionData {
                        got_session: Mutex::new(false),
                    },
                );
            }
            ext_image_copy_capture_manager_v1::Request::Destroy => {}
            _ => unreachable!(),
        }
    }
}

impl<D> Dispatch<ExtImageCopyCaptureCursorSessionV1, ExtCaptureCursorSessionData, D>
    for ExtImageCopyCaptureState
where
    D: Dispatch<ExtImageCopyCaptureCursorSessionV1, ExtCaptureCursorSessionData>
        + Dispatch<ExtImageCopyCaptureSessionV1, ExtCaptureSessionData>
        + 'static,
{
    fn request(
        _state: &mut D,
        _client: &Client,
        resource: &ExtImageCopyCaptureCursorSessionV1,
        request: ext_image_copy_capture_cursor_session_v1::Request,
        data: &ExtCaptureCursorSessionData,
        _dhandle: &DisplayHandle,
        data_init: &mut DataInit<'_, D>,
    ) {
        match request {
            ext_image_copy_capture_cursor_session_v1::Request::GetCaptureSession { session } => {
                let mut got = data.got_session.lock().unwrap();
                if *got {
                    resource.post_error(
                        ext_image_copy_capture_cursor_session_v1::Error::DuplicateSession,
                        "get_capture_session was already called",
                    );
                    return;
                }
                *got = true;
                let session_obj = data_init.init(
                    session,
                    ExtCaptureSessionData {
                        output: None,
                        paint_cursors: false,
                        active_frame: Arc::new(Mutex::new(false)),
                    },
                );
                session_obj.stopped();
            }
            ext_image_copy_capture_cursor_session_v1::Request::Destroy => {}
            _ => unreachable!(),
        }
    }
}

impl<D> Dispatch<ExtImageCopyCaptureSessionV1, ExtCaptureSessionData, D>
    for ExtImageCopyCaptureState
where
    D: Dispatch<ExtImageCopyCaptureSessionV1, ExtCaptureSessionData>
        + Dispatch<ExtImageCopyCaptureFrameV1, ExtCaptureFrameData>
        + 'static,
{
    fn request(
        _state: &mut D,
        _client: &Client,
        resource: &ExtImageCopyCaptureSessionV1,
        request: ext_image_copy_capture_session_v1::Request,
        data: &ExtCaptureSessionData,
        _dhandle: &DisplayHandle,
        data_init: &mut DataInit<'_, D>,
    ) {
        match request {
            ext_image_copy_capture_session_v1::Request::CreateFrame { frame } => {
                let mut active = data.active_frame.lock().unwrap();
                if *active {
                    resource.post_error(
                        ext_image_copy_capture_session_v1::Error::DuplicateFrame,
                        "session already has an undestroyed frame",
                    );
                    return;
                }
                *active = true;
                data_init.init(
                    frame,
                    ExtCaptureFrameData {
                        output: data.output.clone(),
                        paint_cursors: data.paint_cursors,
                        session_active_frame: Arc::clone(&data.active_frame),
                        buffer: Mutex::new(None),
                        captured: Mutex::new(false),
                    },
                );
            }
            ext_image_copy_capture_session_v1::Request::Destroy => {}
            _ => unreachable!(),
        }
    }
}

impl<D> Dispatch<ExtImageCopyCaptureFrameV1, ExtCaptureFrameData, D> for ExtImageCopyCaptureState
where
    D: Dispatch<ExtImageCopyCaptureFrameV1, ExtCaptureFrameData>
        + ExtImageCopyCaptureHandler
        + 'static,
{
    fn request(
        state: &mut D,
        _client: &Client,
        resource: &ExtImageCopyCaptureFrameV1,
        request: ext_image_copy_capture_frame_v1::Request,
        data: &ExtCaptureFrameData,
        _dhandle: &DisplayHandle,
        _data_init: &mut DataInit<'_, D>,
    ) {
        match request {
            ext_image_copy_capture_frame_v1::Request::AttachBuffer { buffer } => {
                if *data.captured.lock().unwrap() {
                    resource.post_error(
                        ext_image_copy_capture_frame_v1::Error::AlreadyCaptured,
                        "capture request was already sent",
                    );
                    return;
                }
                *data.buffer.lock().unwrap() = Some(buffer);
            }
            ext_image_copy_capture_frame_v1::Request::DamageBuffer {
                x,
                y,
                width,
                height,
            } => {
                if *data.captured.lock().unwrap() {
                    resource.post_error(
                        ext_image_copy_capture_frame_v1::Error::AlreadyCaptured,
                        "capture request was already sent",
                    );
                    return;
                }
                if x < 0 || y < 0 || width <= 0 || height <= 0 {
                    resource.post_error(
                        ext_image_copy_capture_frame_v1::Error::InvalidBufferDamage,
                        "invalid buffer damage coordinates",
                    );
                }
            }
            ext_image_copy_capture_frame_v1::Request::Capture => {
                let mut captured = data.captured.lock().unwrap();
                if *captured {
                    resource.post_error(
                        ext_image_copy_capture_frame_v1::Error::AlreadyCaptured,
                        "capture request was already sent",
                    );
                    return;
                }
                let Some(buffer) = data.buffer.lock().unwrap().take() else {
                    resource.post_error(
                        ext_image_copy_capture_frame_v1::Error::NoBuffer,
                        "capture sent without attach_buffer",
                    );
                    return;
                };
                *captured = true;
                state.queue_ext_capture(PendingExtCapture {
                    frame: resource.clone(),
                    buffer,
                    output: data.output.clone(),
                    overlay_cursor: data.paint_cursors,
                });
            }
            ext_image_copy_capture_frame_v1::Request::Destroy => {
                *data.session_active_frame.lock().unwrap() = false;
            }
            _ => unreachable!(),
        }
    }

    fn destroyed(
        _state: &mut D,
        _client: ClientId,
        _resource: &ExtImageCopyCaptureFrameV1,
        data: &ExtCaptureFrameData,
    ) {
        *data.session_active_frame.lock().unwrap() = false;
    }
}

/// Render `elements` into an offscreen GLES texture and copy to the attached `wl_shm` buffer.
pub(crate) fn complete_ext_capture(
    renderer: &mut smithay::backend::renderer::gles::GlesRenderer,
    output_size: Size<i32, Physical>,
    elements: &[SurfaceElement],
    pending: &PendingExtCapture,
    timestamp: std::time::Duration,
) {
    let w = output_size.w.max(1);
    let h = output_size.h.max(1);
    let region: Rectangle<i32, Logical> = Rectangle::from_size((w, h).into());
    if let Err(error) = screencopy::render_and_copy_to_shm_buffer(
        renderer,
        output_size,
        elements,
        region,
        &pending.buffer,
    ) {
        log::warn!("ext_image_copy_capture failed: {error:#}");
        pending.frame.failed(FailureReason::BufferConstraints);
        return;
    }

    pending.frame.transform(wl_output::Transform::Normal);
    pending.frame.damage(0, 0, w, h);
    let (secs, nsec) = screencopy::monotonic_now()
        .unwrap_or_else(|| (timestamp.as_secs(), timestamp.subsec_nanos()));
    pending
        .frame
        .presentation_time((secs >> 32) as u32, (secs & 0xffff_ffff) as u32, nsec);
    pending.frame.ready();
}
