//! `zwlr_screencopy_manager_v1` implementation for Wayland screen capture.

use smithay::{
    backend::{
        allocator::Fourcc,
        renderer::{
            gles::GlesTexture, utils::draw_render_elements, Bind, Color32F, ExportMem, Frame,
            Offscreen, Renderer,
        },
    },
    output::Output,
    reexports::wayland_server::{
        backend::GlobalId,
        protocol::{wl_buffer::WlBuffer, wl_shm},
        Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource,
    },
    utils::{Buffer as BufferCoord, Logical, Physical, Rectangle, Size, Transform},
    wayland::shm::with_buffer_contents_mut,
};
use std::cell::RefCell;
use std::sync::{Arc, Mutex};

type CachedCaptureTex = Option<(Size<i32, BufferCoord>, Fourcc, GlesTexture)>;

thread_local! {
    static CAPTURE_TEX_CACHE: RefCell<CachedCaptureTex> = const { RefCell::new(None) };
}

fn with_cached_capture_texture<T, F>(
    renderer: &mut smithay::backend::renderer::gles::GlesRenderer,
    format: Fourcc,
    buf_size: Size<i32, BufferCoord>,
    f: F,
) -> anyhow::Result<T>
where
    F: FnOnce(&mut smithay::backend::renderer::gles::GlesRenderer, &mut GlesTexture) -> anyhow::Result<T>,
{
    let mut cached = CAPTURE_TEX_CACHE.with(|cell| cell.borrow_mut().take());
    let needs_alloc = match cached.as_ref() {
        Some((sz, fmt, _)) => *sz != buf_size || *fmt != format,
        None => true,
    };
    if needs_alloc {
        let tex: GlesTexture = renderer
            .create_buffer(format, buf_size)
            .map_err(|e| anyhow::anyhow!("create_buffer failed: {e:?}"))?;
        cached = Some((buf_size, format, tex));
    }
    let result = {
        let (_, _, tex) = cached.as_mut().unwrap();
        f(renderer, tex)
    };
    CAPTURE_TEX_CACHE.with(|cell| {
        *cell.borrow_mut() = cached;
    });
    result
}
use wayland_protocols_wlr::screencopy::v1::server::{
    zwlr_screencopy_frame_v1::{self, Flags, ZwlrScreencopyFrameV1},
    zwlr_screencopy_manager_v1::{self, ZwlrScreencopyManagerV1},
};

use super::drm::SurfaceElement;

pub struct ScreencopyManagerState {
    _global: GlobalId,
}

#[derive(Debug, Clone)]
pub struct PendingScreencopy {
    pub frame: ZwlrScreencopyFrameV1,
    pub buffer: WlBuffer,
    pub output: Option<Output>,
    pub region: Rectangle<i32, Logical>,
    pub overlay_cursor: bool,
    pub with_damage: bool,
}

pub struct ScreencopyFrameData {
    output: Option<Output>,
    region: Rectangle<i32, Logical>,
    overlay_cursor: bool,
    copied: Arc<Mutex<bool>>,
}

pub trait ScreencopyHandler: Sized {
    fn output_size(&self, output: Option<&Output>) -> Size<i32, Logical>;
    fn queue_screencopy(&mut self, request: PendingScreencopy);
}

impl ScreencopyManagerState {
    pub fn new<D>(display: &DisplayHandle) -> Self
    where
        D: GlobalDispatch<ZwlrScreencopyManagerV1, ()>
            + Dispatch<ZwlrScreencopyManagerV1, ()>
            + Dispatch<ZwlrScreencopyFrameV1, ScreencopyFrameData>
            + ScreencopyHandler
            + 'static,
    {
        let _global = display.create_global::<D, ZwlrScreencopyManagerV1, _>(3, ());
        Self { _global }
    }
}

impl<D> GlobalDispatch<ZwlrScreencopyManagerV1, (), D> for ScreencopyManagerState
where
    D: GlobalDispatch<ZwlrScreencopyManagerV1, ()>
        + Dispatch<ZwlrScreencopyManagerV1, ()>
        + Dispatch<ZwlrScreencopyFrameV1, ScreencopyFrameData>
        + ScreencopyHandler
        + 'static,
{
    fn bind(
        _state: &mut D,
        _handle: &DisplayHandle,
        _client: &Client,
        resource: New<ZwlrScreencopyManagerV1>,
        _global_data: &(),
        data_init: &mut DataInit<'_, D>,
    ) {
        data_init.init(resource, ());
    }
}

impl<D> Dispatch<ZwlrScreencopyManagerV1, (), D> for ScreencopyManagerState
where
    D: Dispatch<ZwlrScreencopyManagerV1, ()>
        + Dispatch<ZwlrScreencopyFrameV1, ScreencopyFrameData>
        + ScreencopyHandler
        + 'static,
{
    fn request(
        state: &mut D,
        _client: &Client,
        _resource: &ZwlrScreencopyManagerV1,
        request: zwlr_screencopy_manager_v1::Request,
        _data: &(),
        _dhandle: &DisplayHandle,
        data_init: &mut DataInit<'_, D>,
    ) {
        match request {
            zwlr_screencopy_manager_v1::Request::CaptureOutput {
                frame,
                overlay_cursor,
                output,
            } => {
                let output_ref = Output::from_resource(&output);
                let size = state.output_size(output_ref.as_ref());
                let region = Rectangle::from_size(size);
                init_frame(frame, output_ref, region, overlay_cursor != 0, data_init);
            }
            zwlr_screencopy_manager_v1::Request::CaptureOutputRegion {
                frame,
                overlay_cursor,
                output,
                x,
                y,
                width,
                height,
            } => {
                let output_ref = Output::from_resource(&output);
                let out_size = state.output_size(output_ref.as_ref());
                let full = Rectangle::from_size(out_size);
                let requested = Rectangle::new((x, y).into(), (width, height).into());
                let region = full.intersection(requested).unwrap_or_default();
                init_frame(frame, output_ref, region, overlay_cursor != 0, data_init);
            }
            zwlr_screencopy_manager_v1::Request::Destroy => {}
            _ => unreachable!(),
        }
    }
}

fn init_frame<D>(
    frame: New<ZwlrScreencopyFrameV1>,
    output: Option<Output>,
    region: Rectangle<i32, Logical>,
    overlay_cursor: bool,
    data_init: &mut DataInit<'_, D>,
) where
    D: Dispatch<ZwlrScreencopyFrameV1, ScreencopyFrameData> + 'static,
{
    let w = region.size.w.max(1) as u32;
    let h = region.size.h.max(1) as u32;
    let frame_obj = data_init.init(
        frame,
        ScreencopyFrameData {
            output,
            region,
            overlay_cursor,
            copied: Arc::new(Mutex::new(false)),
        },
    );
    frame_obj.buffer(wl_shm::Format::Argb8888, w, h, w * 4);
    if frame_obj.version() >= 3 {
        frame_obj.buffer_done();
    }
}

impl<D> Dispatch<ZwlrScreencopyFrameV1, ScreencopyFrameData, D> for ScreencopyManagerState
where
    D: Dispatch<ZwlrScreencopyFrameV1, ScreencopyFrameData> + ScreencopyHandler + 'static,
{
    fn request(
        state: &mut D,
        _client: &Client,
        resource: &ZwlrScreencopyFrameV1,
        request: zwlr_screencopy_frame_v1::Request,
        data: &ScreencopyFrameData,
        _dhandle: &DisplayHandle,
        _data_init: &mut DataInit<'_, D>,
    ) {
        match request {
            zwlr_screencopy_frame_v1::Request::Copy { buffer } => {
                queue_copy(state, resource, data, buffer, false);
            }
            zwlr_screencopy_frame_v1::Request::CopyWithDamage { buffer } => {
                queue_copy(state, resource, data, buffer, true);
            }
            zwlr_screencopy_frame_v1::Request::Destroy => {}
            _ => unreachable!(),
        }
    }
}

fn queue_copy<D: ScreencopyHandler>(
    state: &mut D,
    resource: &ZwlrScreencopyFrameV1,
    data: &ScreencopyFrameData,
    buffer: WlBuffer,
    with_damage: bool,
) {
    let mut copied = data.copied.lock().unwrap();
    if *copied {
        resource.post_error(
            zwlr_screencopy_frame_v1::Error::AlreadyUsed,
            "screencopy frame was already copied",
        );
        return;
    }
    *copied = true;
    if data.region.size.w <= 0 || data.region.size.h <= 0 {
        resource.failed();
        return;
    }
    state.queue_screencopy(PendingScreencopy {
        frame: resource.clone(),
        buffer,
        output: data.output.clone(),
        region: data.region,
        overlay_cursor: data.overlay_cursor,
        with_damage,
    });
}

/// Render `elements` into an offscreen GLES texture and copy `region` to `shm_buffer`.
pub(crate) fn render_and_copy_to_shm_buffer(
    renderer: &mut smithay::backend::renderer::gles::GlesRenderer,
    output_size: Size<i32, Physical>,
    elements: &[SurfaceElement],
    region: Rectangle<i32, Logical>,
    buffer: &WlBuffer,
) -> anyhow::Result<()> {
    let w = region.size.w.max(1);
    let h = region.size.h.max(1);
    let buf_size: Size<i32, BufferCoord> = (output_size.w, output_size.h).into();

    let copy_rect: Rectangle<i32, BufferCoord> =
        Rectangle::new((region.loc.x, region.loc.y).into(), (w, h).into());
    let damage_rect: Rectangle<i32, Physical> = Rectangle::new(
        (region.loc.x.max(0), region.loc.y.max(0)).into(),
        (
            w.min((output_size.w - region.loc.x.max(0)).max(1)),
            h.min((output_size.h - region.loc.y.max(0)).max(1)),
        )
            .into(),
    );

    with_cached_capture_texture(renderer, Fourcc::Argb8888, buf_size, |renderer, tex| {
        let mut target = renderer
            .bind(tex)
            .map_err(|e| anyhow::anyhow!("bind offscreen failed: {e:?}"))?;
        {
            let mut frame = renderer
                .render(&mut target, output_size, Transform::Normal)
                .map_err(|e| anyhow::anyhow!("render failed: {e:?}"))?;
            frame
                .clear(Color32F::new(0.157, 0.161, 0.137, 1.0), &[damage_rect])
                .map_err(|e| anyhow::anyhow!("clear failed: {e:?}"))?;
            let _ = draw_render_elements(&mut frame, 1.0, elements, &[damage_rect])
                .map_err(|e| anyhow::anyhow!("draw_render_elements failed: {e:?}"))?;
            let _ = frame
                .finish()
                .map_err(|e| anyhow::anyhow!("finish failed: {e:?}"))?;
        }
        let mapping = renderer
            .copy_framebuffer(&target, copy_rect, Fourcc::Argb8888)
            .map_err(|e| anyhow::anyhow!("copy_framebuffer failed: {e:?}"))?;
        let pixels = renderer
            .map_texture(&mapping)
            .map_err(|e| anyhow::anyhow!("map_texture failed: {e:?}"))?;

        with_buffer_contents_mut(buffer, |ptr, len, buf_data| {
            let needed = (buf_data.stride * h) as usize;
            if buf_data.width != w
                || buf_data.height != h
                || len < needed
                || !matches!(
                    buf_data.format,
                    wl_shm::Format::Argb8888 | wl_shm::Format::Xrgb8888
                )
            {
                return Err(anyhow::anyhow!("invalid shm buffer parameters"));
            }
            let row_bytes = (w * 4) as usize;
            let dst_stride = buf_data.stride as usize;
            // SAFETY: `ptr` is valid for `len` bytes per Smithay's SHM pool contract.
            let dst = unsafe { std::slice::from_raw_parts_mut(ptr, len) };
            if dst_stride == row_bytes && pixels.len() >= row_bytes * h as usize {
                dst[..row_bytes * h as usize].copy_from_slice(&pixels[..row_bytes * h as usize]);
            } else {
                for row in 0..h as usize {
                    let src_start = row * row_bytes;
                    let dst_start = row * dst_stride;
                    if src_start + row_bytes <= pixels.len() && dst_start + row_bytes <= dst.len() {
                        dst[dst_start..dst_start + row_bytes]
                            .copy_from_slice(&pixels[src_start..src_start + row_bytes]);
                    }
                }
            }
            Ok(())
        })
        .map_err(|e| anyhow::anyhow!("shm buffer lock failed: {e:?}"))??;

        Ok(())
    })
}

/// Render `elements` into an offscreen GLES texture and copy `region` to `shm_buffer`.
pub(crate) fn complete_screencopy(
    renderer: &mut smithay::backend::renderer::gles::GlesRenderer,
    output_size: Size<i32, Physical>,
    elements: &[SurfaceElement],
    pending: &PendingScreencopy,
    timestamp: std::time::Duration,
) {
    let region = pending.region;
    let w = region.size.w.max(1);
    let h = region.size.h.max(1);
    let copy_result =
        render_and_copy_to_shm_buffer(renderer, output_size, elements, region, &pending.buffer);

    if let Err(error) = copy_result {
        log::warn!("Screencopy failed: {error:#}");
        pending.frame.failed();
        return;
    }

    if pending.with_damage {
        pending.frame.damage(0, 0, w as u32, h as u32);
    }
    pending.frame.flags(Flags::empty());
    let (secs, nsec) = monotonic_now().unwrap_or_else(|| {
        (timestamp.as_secs(), timestamp.subsec_nanos())
    });
    pending
        .frame
        .ready((secs >> 32) as u32, (secs & 0xffff_ffff) as u32, nsec);
}

pub(crate) fn monotonic_now() -> Option<(u64, u32)> {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    let rc = unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
    if rc == 0 && ts.tv_sec >= 0 && ts.tv_nsec >= 0 {
        Some((ts.tv_sec as u64, ts.tv_nsec as u32))
    } else {
        None
    }
}

/// Render `elements` into an offscreen RGBA buffer and save as a PNG file.
pub(crate) fn capture_png_to_path(
    renderer: &mut smithay::backend::renderer::gles::GlesRenderer,
    output_size: Size<i32, Physical>,
    elements: &[SurfaceElement],
    path: &std::path::Path,
) -> anyhow::Result<(i32, i32)> {
    let w = output_size.w.max(1);
    let h = output_size.h.max(1);
    let buf_size: Size<i32, BufferCoord> = (w, h).into();
    let full_damage = Rectangle::from_size(output_size);
    let copy_rect: Rectangle<i32, BufferCoord> = Rectangle::from_size(buf_size);
    with_cached_capture_texture(renderer, Fourcc::Abgr8888, buf_size, |renderer, tex| {
        let mut target = renderer
            .bind(tex)
            .map_err(|e| anyhow::anyhow!("bind offscreen failed: {e:?}"))?;
        {
            let mut frame = renderer
                .render(&mut target, output_size, Transform::Normal)
                .map_err(|e| anyhow::anyhow!("render failed: {e:?}"))?;
            frame
                .clear(Color32F::new(0.157, 0.161, 0.137, 1.0), &[full_damage])
                .map_err(|e| anyhow::anyhow!("clear failed: {e:?}"))?;
            let _ = draw_render_elements(&mut frame, 1.0, elements, &[full_damage])
                .map_err(|e| anyhow::anyhow!("draw_render_elements failed: {e:?}"))?;
            let _ = frame
                .finish()
                .map_err(|e| anyhow::anyhow!("finish failed: {e:?}"))?;
        }
        let mapping = renderer
            .copy_framebuffer(&target, copy_rect, Fourcc::Abgr8888)
            .map_err(|e| anyhow::anyhow!("copy_framebuffer failed: {e:?}"))?;
        let pixels = renderer
            .map_texture(&mapping)
            .map_err(|e| anyhow::anyhow!("map_texture failed: {e:?}"))?;
        crate::ui::render::write_png_rgba(w as u32, h as u32, pixels, path)?;
        Ok((w, h))
    })
}

/// Render `elements` into an offscreen RGBA framebuffer and return owned pixels.
pub(crate) fn capture_rgba_frame(
    renderer: &mut smithay::backend::renderer::gles::GlesRenderer,
    output_size: Size<i32, Physical>,
    elements: &[SurfaceElement],
) -> anyhow::Result<(u32, u32, Vec<u8>)> {
    let w = output_size.w.max(1);
    let h = output_size.h.max(1);
    let buf_size: Size<i32, BufferCoord> = (w, h).into();
    let full_damage = Rectangle::from_size(output_size);
    let copy_rect: Rectangle<i32, BufferCoord> = Rectangle::from_size(buf_size);
    with_cached_capture_texture(renderer, Fourcc::Abgr8888, buf_size, |renderer, tex| {
        let mut target = renderer
            .bind(tex)
            .map_err(|e| anyhow::anyhow!("bind offscreen failed: {e:?}"))?;
        {
            let mut frame = renderer
                .render(&mut target, output_size, Transform::Normal)
                .map_err(|e| anyhow::anyhow!("render failed: {e:?}"))?;
            frame
                .clear(Color32F::new(0.157, 0.161, 0.137, 1.0), &[full_damage])
                .map_err(|e| anyhow::anyhow!("clear failed: {e:?}"))?;
            let _ = draw_render_elements(&mut frame, 1.0, elements, &[full_damage])
                .map_err(|e| anyhow::anyhow!("draw_render_elements failed: {e:?}"))?;
            let _ = frame
                .finish()
                .map_err(|e| anyhow::anyhow!("finish failed: {e:?}"))?;
        }
        let mapping = renderer
            .copy_framebuffer(&target, copy_rect, Fourcc::Abgr8888)
            .map_err(|e| anyhow::anyhow!("copy_framebuffer failed: {e:?}"))?;
        let pixels = renderer
            .map_texture(&mapping)
            .map_err(|e| anyhow::anyhow!("map_texture failed: {e:?}"))?;
        let expected = (w as usize) * (h as usize) * 4;
        let owned = if pixels.len() >= expected {
            pixels[..expected].to_vec()
        } else {
            pixels.to_vec()
        };
        Ok((w as u32, h as u32, owned))
    })
}
