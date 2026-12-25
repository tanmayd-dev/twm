//! Low-level software rasterization primitives, SDF shapes, bitmap font, and surface cache.

use crate::wayland::drm::SurfaceElement;
use smithay::{
    backend::{
        allocator::Fourcc,
        renderer::{
            element::{
                memory::{MemoryRenderBuffer, MemoryRenderBufferRenderElement},
                solid::SolidColorBuffer,
                Kind,
            },
            gles::GlesRenderer,
        },
    },
    utils::{Rectangle, Transform},
};
use std::cell::RefCell;
use std::collections::HashMap;

pub(super) struct CachedSurface {
    pub(super) key: u64,
    width: i32,
    height: i32,
    pub(super) buffer: MemoryRenderBuffer,
}

impl CachedSurface {
    pub(super) fn new(width: i32, height: i32) -> Self {
        let w = width.max(1);
        let h = height.max(1);
        Self {
            key: 0,
            width: w,
            height: h,
            buffer: MemoryRenderBuffer::new(
                Fourcc::Abgr8888,
                (w, h),
                1,
                Transform::Normal,
                None,
            ),
        }
    }

    pub(super) fn update_if_dirty<F>(&mut self, key: u64, width: i32, height: i32, draw: F)
    where
        F: FnOnce(&mut [u8], i32, i32),
    {
        let w = width.max(1);
        let h = height.max(1);
        if self.key == key && self.width == w && self.height == h {
            return;
        }
        if self.width != w || self.height != h {
            self.buffer =
                MemoryRenderBuffer::new(Fourcc::Abgr8888, (w, h), 1, Transform::Normal, None);
            self.width = w;
            self.height = h;
        }
        self.key = key;
        let mut ctx = self.buffer.render();
        let _ = ctx.draw(|pixels| {
            pixels.fill(0);
            draw(pixels, w, h);
            Result::<_, ()>::Ok(vec![Rectangle::from_size((w, h).into())])
        });
    }

    pub(super) fn element(
        &self,
        renderer: &mut GlesRenderer,
        x: i32,
        y: i32,
        alpha: f32,
    ) -> Option<SurfaceElement> {
        MemoryRenderBufferRenderElement::from_buffer(
            renderer,
            (x as f64, y as f64),
            &self.buffer,
            Some(alpha.clamp(0.0, 1.0)),
            None,
            None,
            Kind::Unspecified,
        )
        .ok()
        .map(SurfaceElement::Memory)
    }
}

pub(super) struct UiCaches {
    pub(super) wallpaper: Option<CachedSurface>,
    pub(super) wordle: Option<CachedSurface>,
    pub(super) mpris_card: Option<CachedSurface>,
    pub(super) type_sprint: Option<CachedSurface>,
    pub(super) scratch_board: Option<CachedSurface>,
    pub(super) bar: Option<CachedSurface>,
    pub(super) dock: Option<CachedSurface>,
    pub(super) spotlight: Option<CachedSurface>,
    pub(super) radial: Option<CachedSurface>,
    pub(super) osk: Option<CachedSurface>,
    pub(super) sysmenu: Option<CachedSurface>,
    pub(super) clipboard: Option<CachedSurface>,
    pub(super) screenshot: Option<CachedSurface>,
    pub(super) emoji: Option<CachedSurface>,
    pub(super) file_picker: Option<CachedSurface>,
    pub(super) share_picker: Option<CachedSurface>,
    pub(super) volume_popup: Option<CachedSurface>,
    pub(super) brightness_popup: Option<CachedSurface>,
    pub(super) night_light_popup: Option<CachedSurface>,
    pub(super) battery_popup: Option<CachedSurface>,
    pub(super) clock_popup: Option<CachedSurface>,
    pub(super) network_popup: Option<CachedSurface>,
    pub(super) bt_popup: Option<CachedSurface>,
    pub(super) sysmon_popup: Option<CachedSurface>,
    pub(super) polkit_prompt: Option<CachedSurface>,
    pub(super) lockscreen: Option<CachedSurface>,
    pub(super) notifications: Option<CachedSurface>,
    pub(super) battery_edges: [SolidColorBuffer; 4],
    pub(super) window_borders: HashMap<u32, [SolidColorBuffer; 4]>,
}

impl Default for UiCaches {
    fn default() -> Self {
        Self {
            wallpaper: None,
            wordle: None,
            mpris_card: None,
            type_sprint: None,
            scratch_board: None,
            bar: None,
            dock: None,
            spotlight: None,
            radial: None,
            osk: None,
            sysmenu: None,
            clipboard: None,
            screenshot: None,
            emoji: None,
            file_picker: None,
            share_picker: None,
            volume_popup: None,
            brightness_popup: None,
            night_light_popup: None,
            battery_popup: None,
            clock_popup: None,
            network_popup: None,
            bt_popup: None,
            sysmon_popup: None,
            polkit_prompt: None,
            lockscreen: None,
            notifications: None,
            battery_edges: std::array::from_fn(|_| SolidColorBuffer::default()),
            window_borders: HashMap::new(),
        }
    }
}

thread_local! {
    pub(super) static UI_CACHES: RefCell<UiCaches> = RefCell::new(UiCaches::default());
}

#[inline]
pub(super) fn hash_bytes(mut h: u64, bytes: &[u8]) -> u64 {
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

#[inline]
pub(super) fn hash_u32(h: u64, v: u32) -> u64 {
    hash_bytes(h, &v.to_le_bytes())
}

#[inline]
pub(super) fn hash_i32(h: u64, v: i32) -> u64 {
    hash_bytes(h, &v.to_le_bytes())
}

#[inline]
pub(super) fn hash_u64(h: u64, v: u64) -> u64 {
    hash_bytes(h, &v.to_le_bytes())
}

pub(super) fn lerp_rgba(a: [u8; 4], b: [u8; 4], t: f32) -> [u8; 4] {
    let t = t.clamp(0.0, 1.0);
    [
        (a[0] as f32 + (b[0] as f32 - a[0] as f32) * t).round() as u8,
        (a[1] as f32 + (b[1] as f32 - a[1] as f32) * t).round() as u8,
        (a[2] as f32 + (b[2] as f32 - a[2] as f32) * t).round() as u8,
        (a[3] as f32 + (b[3] as f32 - a[3] as f32) * t).round() as u8,
    ]
}

#[inline]
pub(super) fn lighten_rgba(c: [u8; 4], amt: f32) -> [u8; 4] {
    lerp_rgba(c, [0xf8, 0xf8, 0xf2, c[3]], amt)
}

#[inline]
fn div255(x: u32) -> u8 {
    ((x + 1 + (x >> 8)) >> 8) as u8
}

#[inline]
fn blend_pixel_slice(dst: &mut [u8], src_straight: [u8; 4], sa_u8: u8) {
    if sa_u8 == 0 {
        return;
    }
    if sa_u8 == 255 {
        dst[0] = src_straight[0];
        dst[1] = src_straight[1];
        dst[2] = src_straight[2];
        dst[3] = 255;
        return;
    }
    let sa = sa_u8 as u32;
    let inv = 255 - sa;
    dst[0] = div255(src_straight[0] as u32 * sa + dst[0] as u32 * inv);
    dst[1] = div255(src_straight[1] as u32 * sa + dst[1] as u32 * inv);
    dst[2] = div255(src_straight[2] as u32 * sa + dst[2] as u32 * inv);
    dst[3] = div255(sa * 255 + dst[3] as u32 * inv);
}

#[inline]
pub(super) fn rounded_rect_sdf(px: f32, py: f32, cx: f32, cy: f32, hx: f32, hy: f32, r: f32) -> f32 {
    let qx = (px - cx).abs() - (hx - r);
    let qy = (py - cy).abs() - (hy - r);
    let dx = qx.max(0.0);
    let dy = qy.max(0.0);
    (dx * dx + dy * dy).sqrt() + qx.max(qy).min(0.0) - r
}

#[allow(clippy::too_many_arguments)]
fn fill_sdf_box(
    buffer: &mut [u8],
    sw: usize,
    sh: usize,
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
    cx: f32,
    cy: f32,
    hx: f32,
    hy: f32,
    r: f32,
    color: [u8; 4],
) {
    let x0 = x0.max(0);
    let y0 = y0.max(0);
    let x1 = x1.min(sw as i32);
    let y1 = y1.min(sh as i32);
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    for py in y0..y1 {
        let fy = py as f32 + 0.5;
        let row_off = (py as usize * sw + x0 as usize) * 4;
        let row = &mut buffer[row_off..row_off + (x1 - x0) as usize * 4];
        for (i, px) in (x0..x1).enumerate() {
            let fx = px as f32 + 0.5;
            let dist = rounded_rect_sdf(fx, fy, cx, cy, hx, hy, r);
            if dist < 0.75 {
                let cov = (0.5 - dist).clamp(0.0, 1.0);
                let sa = ((color[3] as f32) * cov + 0.5).min(255.0) as u8;
                blend_pixel_slice(&mut row[i * 4..i * 4 + 4], color, sa);
            }
        }
    }
}

pub(super) fn fill_rounded_rect(
    buffer: &mut [u8],
    screen_size: (u32, u32),
    rect: [i32; 4],
    radius: f32,
    color: [u8; 4],
) {
    let [x, y, w, h] = rect;
    if w <= 0 || h <= 0 || color[3] == 0 {
        return;
    }
    let sw = screen_size.0 as usize;
    let sh = screen_size.1 as usize;
    let r = radius.min(w as f32 * 0.5).min(h as f32 * 0.5).max(0.0);
    if r <= 0.01 {
        fill_rect(buffer, screen_size, rect, color);
        return;
    }
    let ri = (r.ceil() as i32 + 1).min(w / 2).min(h / 2);
    let cx = x as f32 + w as f32 * 0.5;
    let cy = y as f32 + h as f32 * 0.5;
    let hx = w as f32 * 0.5;
    let hy = h as f32 * 0.5;

    if ri > 0 && 2 * ri < w && 2 * ri < h {
        // Interior spans (zero SDF evaluations)
        fill_rect(buffer, screen_size, [x + ri, y, w - 2 * ri, ri], color);
        fill_rect(buffer, screen_size, [x, y + ri, w, h - 2 * ri], color);
        fill_rect(buffer, screen_size, [x + ri, y + h - ri, w - 2 * ri, ri], color);
        // Four corner quadrants only
        fill_sdf_box(buffer, sw, sh, x, y, x + ri, y + ri, cx, cy, hx, hy, r, color);
        fill_sdf_box(buffer, sw, sh, x + w - ri, y, x + w, y + ri, cx, cy, hx, hy, r, color);
        fill_sdf_box(buffer, sw, sh, x, y + h - ri, x + ri, y + h, cx, cy, hx, hy, r, color);
        fill_sdf_box(buffer, sw, sh, x + w - ri, y + h - ri, x + w, y + h, cx, cy, hx, hy, r, color);
    } else {
        fill_sdf_box(buffer, sw, sh, x, y, x + w, y + h, cx, cy, hx, hy, r, color);
    }
}

#[allow(clippy::too_many_arguments)]
fn stroke_sdf_box(
    buffer: &mut [u8],
    sw: usize,
    sh: usize,
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
    cx: f32,
    cy: f32,
    hx: f32,
    hy: f32,
    r: f32,
    thickness: f32,
    color: [u8; 4],
) {
    let x0 = x0.max(0);
    let y0 = y0.max(0);
    let x1 = x1.min(sw as i32);
    let y1 = y1.min(sh as i32);
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    for py in y0..y1 {
        let fy = py as f32 + 0.5;
        let row_off = (py as usize * sw + x0 as usize) * 4;
        let row = &mut buffer[row_off..row_off + (x1 - x0) as usize * 4];
        for (i, px) in (x0..x1).enumerate() {
            let fx = px as f32 + 0.5;
            let dist = rounded_rect_sdf(fx, fy, cx, cy, hx, hy, r);
            if dist < 0.75 && dist > -(thickness + 0.75) {
                let outer = (0.5 - dist).clamp(0.0, 1.0);
                let inner = (dist + thickness + 0.5).clamp(0.0, 1.0);
                let cov = outer.min(inner);
                if cov > 0.005 {
                    let sa = ((color[3] as f32) * cov + 0.5).min(255.0) as u8;
                    blend_pixel_slice(&mut row[i * 4..i * 4 + 4], color, sa);
                }
            }
        }
    }
}

pub(super) fn stroke_rounded_rect(
    buffer: &mut [u8],
    screen_size: (u32, u32),
    rect: [i32; 4],
    radius: f32,
    thickness: f32,
    color: [u8; 4],
) {
    let [x, y, w, h] = rect;
    if w <= 0 || h <= 0 || thickness <= 0.0 || color[3] == 0 {
        return;
    }
    let sw = screen_size.0 as usize;
    let sh = screen_size.1 as usize;
    let r = radius.min(w as f32 * 0.5).min(h as f32 * 0.5).max(0.0);
    let cx = x as f32 + w as f32 * 0.5;
    let cy = y as f32 + h as f32 * 0.5;
    let hx = w as f32 * 0.5;
    let hy = h as f32 * 0.5;
    let corner = ((r + thickness).ceil() as i32 + 1).min(w / 2).min(h / 2);

    if corner > 0 && 2 * corner < w && 2 * corner < h {
        let band = (thickness.ceil() as i32 + 1).min(corner);
        // Top & bottom straight edge strips (1D coverage per row)
        for py in y..(y + band) {
            let dist = (py as f32 + 0.5 - cy).abs() - hy;
            let cov = (0.5 - dist).clamp(0.0, 1.0).min((dist + thickness + 0.5).clamp(0.0, 1.0));
            if cov > 0.005 {
                let a = ((color[3] as f32) * cov + 0.5).min(255.0) as u8;
                fill_rect(buffer, screen_size, [x + corner, py, w - 2 * corner, 1], [color[0], color[1], color[2], a]);
            }
        }
        for py in (y + h - band)..(y + h) {
            let dist = (py as f32 + 0.5 - cy).abs() - hy;
            let cov = (0.5 - dist).clamp(0.0, 1.0).min((dist + thickness + 0.5).clamp(0.0, 1.0));
            if cov > 0.005 {
                let a = ((color[3] as f32) * cov + 0.5).min(255.0) as u8;
                fill_rect(buffer, screen_size, [x + corner, py, w - 2 * corner, 1], [color[0], color[1], color[2], a]);
            }
        }
        // Left & right straight edge strips (1D coverage per column)
        for px in x..(x + band) {
            let dist = (px as f32 + 0.5 - cx).abs() - hx;
            let cov = (0.5 - dist).clamp(0.0, 1.0).min((dist + thickness + 0.5).clamp(0.0, 1.0));
            if cov > 0.005 {
                let a = ((color[3] as f32) * cov + 0.5).min(255.0) as u8;
                fill_rect(buffer, screen_size, [px, y + corner, 1, h - 2 * corner], [color[0], color[1], color[2], a]);
            }
        }
        for px in (x + w - band)..(x + w) {
            let dist = (px as f32 + 0.5 - cx).abs() - hx;
            let cov = (0.5 - dist).clamp(0.0, 1.0).min((dist + thickness + 0.5).clamp(0.0, 1.0));
            if cov > 0.005 {
                let a = ((color[3] as f32) * cov + 0.5).min(255.0) as u8;
                fill_rect(buffer, screen_size, [px, y + corner, 1, h - 2 * corner], [color[0], color[1], color[2], a]);
            }
        }
        // Four corner quadrants
        stroke_sdf_box(buffer, sw, sh, x, y, x + corner, y + corner, cx, cy, hx, hy, r, thickness, color);
        stroke_sdf_box(buffer, sw, sh, x + w - corner, y, x + w, y + corner, cx, cy, hx, hy, r, thickness, color);
        stroke_sdf_box(buffer, sw, sh, x, y + h - corner, x + corner, y + h, cx, cy, hx, hy, r, thickness, color);
        stroke_sdf_box(buffer, sw, sh, x + w - corner, y + h - corner, x + w, y + h, cx, cy, hx, hy, r, thickness, color);
    } else {
        stroke_sdf_box(buffer, sw, sh, x, y, x + w, y + h, cx, cy, hx, hy, r, thickness, color);
    }
}

#[allow(clippy::too_many_arguments)]
fn shadow_sdf_box(
    buffer: &mut [u8],
    sw: usize,
    sh: usize,
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
    cx: f32,
    cy: f32,
    hx: f32,
    hy: f32,
    r: f32,
    sp: f32,
    max_alpha: u8,
) {
    let x0 = x0.max(0);
    let y0 = y0.max(0);
    let x1 = x1.min(sw as i32);
    let y1 = y1.min(sh as i32);
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    for py in y0..y1 {
        let fy = py as f32 + 0.5;
        let row_off = (py as usize * sw + x0 as usize) * 4;
        let row = &mut buffer[row_off..row_off + (x1 - x0) as usize * 4];
        for (i, px) in (x0..x1).enumerate() {
            let fx = px as f32 + 0.5;
            let dist = rounded_rect_sdf(fx, fy, cx, cy, hx, hy, r);
            if dist > -1.0 && dist < sp {
                let t = (1.0 - (dist.max(0.0) / sp)).clamp(0.0, 1.0);
                let falloff = t * t;
                let sa = ((max_alpha as f32) * falloff + 0.5).min(255.0) as u8;
                blend_pixel_slice(&mut row[i * 4..i * 4 + 4], [0, 0, 0, max_alpha], sa);
            }
        }
    }
}

pub(super) fn draw_soft_shadow(
    buffer: &mut [u8],
    screen_size: (u32, u32),
    rect: [i32; 4],
    radius: f32,
    spread: i32,
    max_alpha: u8,
) {
    let [x, y, w, h] = rect;
    if w <= 0 || h <= 0 || spread <= 0 || max_alpha == 0 {
        return;
    }
    let sw = screen_size.0 as usize;
    let sh = screen_size.1 as usize;
    let r = radius.min(w as f32 * 0.5).min(h as f32 * 0.5).max(0.0);
    let cx = x as f32 + w as f32 * 0.5;
    let cy = y as f32 + h as f32 * 0.5 + 1.5; // slight natural downward cast
    let hx = w as f32 * 0.5;
    let hy = h as f32 * 0.5;
    let sp = spread as f32;
    let x0 = x - spread;
    let y0 = y - spread;
    let x1 = x + w + spread;
    let y1 = y + h + spread + 2;
    let ri = (r.ceil() as i32 + 1).min(w / 2).min(h / 2);

    if 2 * ri < w && 2 * ri < h {
        let mid_x0 = x + ri;
        let mid_x1 = x + w - ri;
        let mid_y0 = y + ri;
        let mid_y1 = y + h - ri;

        // Top & bottom straight bands (1D falloff per row, skip interior!)
        for py in y0..(y + 2) {
            let dist = (py as f32 + 0.5 - cy).abs() - hy;
            if dist > -1.0 && dist < sp {
                let t = (1.0 - (dist.max(0.0) / sp)).clamp(0.0, 1.0);
                let a = ((max_alpha as f32) * (t * t) + 0.5).min(255.0) as u8;
                fill_rect(buffer, screen_size, [mid_x0, py, mid_x1 - mid_x0, 1], [0, 0, 0, a]);
            }
        }
        for py in (y + h - 1)..y1 {
            let dist = (py as f32 + 0.5 - cy).abs() - hy;
            if dist > -1.0 && dist < sp {
                let t = (1.0 - (dist.max(0.0) / sp)).clamp(0.0, 1.0);
                let a = ((max_alpha as f32) * (t * t) + 0.5).min(255.0) as u8;
                fill_rect(buffer, screen_size, [mid_x0, py, mid_x1 - mid_x0, 1], [0, 0, 0, a]);
            }
        }
        // Left & right straight bands (1D falloff per column)
        for px in x0..(x + 2) {
            let dist = (px as f32 + 0.5 - cx).abs() - hx;
            if dist > -1.0 && dist < sp {
                let t = (1.0 - (dist.max(0.0) / sp)).clamp(0.0, 1.0);
                let a = ((max_alpha as f32) * (t * t) + 0.5).min(255.0) as u8;
                fill_rect(buffer, screen_size, [px, mid_y0, 1, mid_y1 - mid_y0], [0, 0, 0, a]);
            }
        }
        for px in (x + w - 1)..x1 {
            let dist = (px as f32 + 0.5 - cx).abs() - hx;
            if dist > -1.0 && dist < sp {
                let t = (1.0 - (dist.max(0.0) / sp)).clamp(0.0, 1.0);
                let a = ((max_alpha as f32) * (t * t) + 0.5).min(255.0) as u8;
                fill_rect(buffer, screen_size, [px, mid_y0, 1, mid_y1 - mid_y0], [0, 0, 0, a]);
            }
        }
        // Four corner regions
        shadow_sdf_box(buffer, sw, sh, x0, y0, mid_x0, mid_y0, cx, cy, hx, hy, r, sp, max_alpha);
        shadow_sdf_box(buffer, sw, sh, mid_x1, y0, x1, mid_y0, cx, cy, hx, hy, r, sp, max_alpha);
        shadow_sdf_box(buffer, sw, sh, x0, mid_y1, mid_x0, y1, cx, cy, hx, hy, r, sp, max_alpha);
        shadow_sdf_box(buffer, sw, sh, mid_x1, mid_y1, x1, y1, cx, cy, hx, hy, r, sp, max_alpha);
    } else {
        shadow_sdf_box(buffer, sw, sh, x0, y0, x1, y1, cx, cy, hx, hy, r, sp, max_alpha);
    }
}

pub(super) fn draw_top_specular(
    buffer: &mut [u8],
    screen_size: (u32, u32),
    rect: [i32; 4],
    radius: f32,
    alpha: u8,
) {
    let [x, y, w, h] = rect;
    let inset_x = (radius.ceil() as i32).max(2).min(w / 3);
    let line_w = (w - inset_x * 2).max(0);
    let py = y + 1;
    let sw = screen_size.0 as i32;
    let sh = screen_size.1 as i32;
    if line_w <= 0 || h <= 4 || alpha == 0 || py < 0 || py >= sh {
        return;
    }
    let x_start = x + inset_x;
    let x0 = x_start.max(0);
    let x1 = (x_start + line_w).min(sw);
    if x0 >= x1 {
        return;
    }
    let inv_w = std::f32::consts::PI / line_w as f32;
    let alpha_f = alpha as f32;
    let row_off = (py as usize * screen_size.0 as usize + x0 as usize) * 4;
    let row = &mut buffer[row_off..row_off + (x1 - x0) as usize * 4];
    for (i, px) in (x0..x1).enumerate() {
        let t = (px - x_start) as f32 * inv_w;
        // `sqrt(sin(t))` closely matches `sin(t).powf(0.45)` at a fraction of the cost.
        let edge_fade = t.sin().max(0.0).sqrt();
        let sa = (alpha_f * edge_fade + 0.5).min(255.0) as u8;
        blend_pixel_slice(&mut row[i * 4..i * 4 + 4], [255, 255, 255, alpha], sa);
    }
}

pub(super) fn fill_circle_aa(
    buffer: &mut [u8],
    screen_size: (u32, u32),
    cx: f32,
    cy: f32,
    r: f32,
    color: [u8; 4],
) {
    if color[3] == 0 {
        return;
    }
    let sw = screen_size.0 as usize;
    let sh = screen_size.1 as usize;
    let x0 = (cx - r - 1.0).floor().max(0.0) as i32;
    let y0 = (cy - r - 1.0).floor().max(0.0) as i32;
    let x1 = (cx + r + 1.0).ceil().min(sw as f32) as i32;
    let y1 = (cy + r + 1.0).ceil().min(sh as f32) as i32;
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let outer_r = r + 0.75;
    let outer_r_sq = outer_r * outer_r;
    let inner_r = (r - 0.5).max(0.0);
    let inner_r_sq = inner_r * inner_r;
    let alpha_f = color[3] as f32;
    for py in y0..y1 {
        let dy = py as f32 + 0.5 - cy;
        let dy2 = dy * dy;
        let row_off = (py as usize * sw + x0 as usize) * 4;
        let row = &mut buffer[row_off..row_off + (x1 - x0) as usize * 4];
        for (i, px) in (x0..x1).enumerate() {
            let dx = px as f32 + 0.5 - cx;
            let d2 = dx * dx + dy2;
            if d2 >= outer_r_sq {
                continue;
            }
            let sa_u8 = if d2 <= inner_r_sq {
                color[3]
            } else {
                let dist = d2.sqrt() - r;
                let cov = (0.5 - dist).clamp(0.0, 1.0);
                (alpha_f * cov + 0.5).min(255.0) as u8
            };
            blend_pixel_slice(&mut row[i * 4..i * 4 + 4], color, sa_u8);
        }
    }
}

pub(super) fn stroke_circle_aa(
    buffer: &mut [u8],
    screen_size: (u32, u32),
    cx: f32,
    cy: f32,
    r: f32,
    thickness: f32,
    color: [u8; 4],
) {
    if color[3] == 0 {
        return;
    }
    let sw = screen_size.0 as usize;
    let sh = screen_size.1 as usize;
    let half_t = thickness * 0.5;
    let x0 = (cx - r - thickness - 1.0).floor().max(0.0) as i32;
    let y0 = (cy - r - thickness - 1.0).floor().max(0.0) as i32;
    let x1 = (cx + r + thickness + 1.0).ceil().min(sw as f32) as i32;
    let y1 = (cy + r + thickness + 1.0).ceil().min(sh as f32) as i32;
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let outer_r = r + half_t + 0.75;
    let outer_r_sq = outer_r * outer_r;
    let inner_r = (r - half_t - 0.75).max(0.0);
    let inner_r_sq = inner_r * inner_r;
    let alpha_f = color[3] as f32;
    for py in y0..y1 {
        let dy = py as f32 + 0.5 - cy;
        let dy2 = dy * dy;
        let row_off = (py as usize * sw + x0 as usize) * 4;
        let row = &mut buffer[row_off..row_off + (x1 - x0) as usize * 4];
        for (i, px) in (x0..x1).enumerate() {
            let dx = px as f32 + 0.5 - cx;
            let d2 = dx * dx + dy2;
            if d2 >= outer_r_sq || d2 <= inner_r_sq {
                continue;
            }
            let dist = (d2.sqrt() - r).abs() - half_t;
            if dist < 0.75 {
                let cov = (0.5 - dist).clamp(0.0, 1.0);
                let sa_u8 = (alpha_f * cov + 0.5).min(255.0) as u8;
                blend_pixel_slice(&mut row[i * 4..i * 4 + 4], color, sa_u8);
            }
        }
    }
}

pub(super) fn blend_rect_alpha(
    buffer: &mut [u8],
    screen_size: (u32, u32),
    rect: [i32; 4],
    color: [u8; 4],
) {
    if color[3] == 0 {
        return;
    }
    let (screen_w, screen_h) = screen_size;
    let [x, y, w, h] = rect;
    let x0 = x.clamp(0, screen_w as i32) as usize;
    let x1 = (x + w).clamp(0, screen_w as i32) as usize;
    let y0 = y.clamp(0, screen_h as i32) as usize;
    let y1 = (y + h).clamp(0, screen_h as i32) as usize;
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let sa = color[3] as u32;
    let inv = 255 - sa;
    let sr = color[0] as u32 * sa;
    let sg = color[1] as u32 * sa;
    let sb = color[2] as u32 * sa;
    let sa_255 = sa * 255;
    let stride = screen_w as usize * 4;
    let row_len = (x1 - x0) * 4;
    let x_off = x0 * 4;

    for py in y0..y1 {
        let row_start = py * stride + x_off;
        for p in buffer[row_start..row_start + row_len].as_chunks_mut::<4>().0.iter_mut() {
            p[0] = div255(sr + p[0] as u32 * inv);
            p[1] = div255(sg + p[1] as u32 * inv);
            p[2] = div255(sb + p[2] as u32 * inv);
            p[3] = div255(sa_255 + p[3] as u32 * inv);
        }
    }
}

// ---------------------------------------------------------------------------
// Fast RGBA Buffer Rasterizers
// ---------------------------------------------------------------------------


pub(super) fn draw_text(
    buffer: &mut [u8],
    screen_size: (u32, u32),
    value: &str,
    mut x: i32,
    y: i32,
    scale: i32,
    color: [u8; 4],
) {
    if color[3] == 0 {
        return;
    }
    let scale = scale.max(1);
    let sw = screen_size.0 as i32;
    let sh = screen_size.1 as i32;
    let stride = screen_size.0 as usize * 4;
    let opaque = color[3] == 255;
    let sa = color[3];
    for ch in value.chars() {
        let rows = glyph(ch);
        if x + 5 * scale > 0 && x < sw {
            for (row_idx, &bits) in rows.iter().enumerate() {
                if bits == 0 {
                    continue;
                }
                let py_base = y + row_idx as i32 * scale;
                let sy0 = (-py_base).max(0);
                let sy1 = scale.min(sh - py_base);
                if sy0 >= sy1 {
                    continue;
                }
                for col in 0..5 {
                    if bits & (1 << (4 - col)) == 0 {
                        continue;
                    }
                    let px_base = x + col * scale;
                    let sx0 = px_base.max(0);
                    let sx1 = (px_base + scale).min(sw);
                    if sx0 >= sx1 {
                        continue;
                    }
                    let span_bytes = (sx1 - sx0) as usize * 4;
                    let x_off = sx0 as usize * 4;
                    if opaque {
                        for sy in sy0..sy1 {
                            let row_start = (py_base + sy) as usize * stride + x_off;
                            let bytes = &mut buffer[row_start..row_start + span_bytes];
                            for p in bytes.as_chunks_mut::<4>().0.iter_mut() {
                                p.copy_from_slice(&color);
                            }
                        }
                    } else {
                        for sy in sy0..sy1 {
                            let row_start = (py_base + sy) as usize * stride + x_off;
                            let bytes = &mut buffer[row_start..row_start + span_bytes];
                            for p in bytes.as_chunks_mut::<4>().0.iter_mut() {
                                blend_pixel_slice(p, color, sa);
                            }
                        }
                    }
                }
            }
        }
        x += 6 * scale;
        if x >= sw {
            break;
        }
    }
}


pub(super) fn glyph(character: char) -> [u8; 7] {
    match character {
        '0' => [14, 17, 19, 21, 25, 17, 14],
        '1' => [4, 12, 4, 4, 4, 4, 14],
        '2' => [14, 17, 1, 2, 4, 8, 31],
        '3' => [30, 1, 1, 14, 1, 1, 30],
        '4' => [2, 6, 10, 18, 31, 2, 2],
        '5' => [31, 16, 16, 30, 1, 1, 30],
        '6' => [14, 16, 16, 30, 17, 17, 14],
        '7' => [31, 1, 2, 4, 8, 8, 8],
        '8' => [14, 17, 17, 14, 17, 17, 14],
        '9' => [14, 17, 17, 15, 1, 1, 14],
        'A' => [14, 17, 17, 31, 17, 17, 17],
        'B' => [30, 17, 17, 30, 17, 17, 30],
        'C' => [14, 17, 16, 16, 16, 17, 14],
        'D' => [30, 17, 17, 17, 17, 17, 30],
        'E' => [31, 16, 16, 30, 16, 16, 31],
        'F' => [31, 16, 16, 30, 16, 16, 16],
        'G' => [14, 17, 16, 23, 17, 17, 15],
        'H' => [17, 17, 17, 31, 17, 17, 17],
        'I' => [14, 4, 4, 4, 4, 4, 14],
        'J' => [7, 2, 2, 2, 2, 18, 12],
        'K' => [17, 18, 20, 24, 20, 18, 17],
        'L' => [16, 16, 16, 16, 16, 16, 31],
        'M' => [17, 27, 21, 21, 17, 17, 17],
        'N' => [17, 25, 21, 19, 17, 17, 17],
        'O' => [14, 17, 17, 17, 17, 17, 14],
        'P' => [30, 17, 17, 30, 16, 16, 16],
        'Q' => [14, 17, 17, 17, 21, 18, 13],
        'R' => [30, 17, 17, 30, 20, 18, 17],
        'S' => [15, 16, 16, 14, 1, 1, 30],
        'T' => [31, 4, 4, 4, 4, 4, 4],
        'U' => [17, 17, 17, 17, 17, 17, 14],
        'V' => [17, 17, 17, 17, 17, 10, 4],
        'W' => [17, 17, 17, 21, 21, 21, 10],
        'X' => [17, 17, 10, 4, 10, 17, 17],
        'Y' => [17, 17, 10, 4, 4, 4, 4],
        'Z' => [31, 1, 2, 4, 8, 16, 31],
        'a' => [0, 0, 14, 1, 15, 17, 15],
        'b' => [16, 16, 30, 17, 17, 17, 30],
        'c' => [0, 0, 14, 17, 16, 17, 14],
        'd' => [1, 1, 15, 17, 17, 17, 15],
        'e' => [0, 0, 14, 17, 31, 16, 14],
        'f' => [6, 9, 8, 28, 8, 8, 8],
        'g' => [0, 15, 17, 17, 15, 1, 14],
        'h' => [16, 16, 30, 17, 17, 17, 17],
        'i' => [4, 0, 12, 4, 4, 4, 14],
        'j' => [2, 0, 6, 2, 2, 18, 12],
        'k' => [16, 16, 18, 20, 24, 20, 18],
        'l' => [12, 4, 4, 4, 4, 4, 14],
        'm' => [0, 0, 26, 21, 21, 17, 17],
        'n' => [0, 0, 30, 17, 17, 17, 17],
        'o' => [0, 0, 14, 17, 17, 17, 14],
        'p' => [0, 30, 17, 17, 30, 16, 16],
        'q' => [0, 15, 17, 17, 15, 1, 1],
        'r' => [0, 0, 22, 25, 16, 16, 16],
        's' => [0, 0, 15, 16, 14, 1, 30],
        't' => [8, 8, 28, 8, 8, 9, 6],
        'u' => [0, 0, 17, 17, 17, 19, 13],
        'v' => [0, 0, 17, 17, 17, 10, 4],
        'w' => [0, 0, 17, 17, 21, 21, 10],
        'x' => [0, 0, 17, 10, 4, 10, 17],
        'y' => [0, 17, 17, 15, 1, 2, 12],
        'z' => [0, 0, 31, 2, 4, 8, 31],
        '-' => [0, 0, 0, 31, 0, 0, 0],
        '_' => [0, 0, 0, 0, 0, 0, 31],
        '+' => [0, 4, 4, 31, 4, 4, 0],
        '=' => [0, 0, 31, 0, 31, 0, 0],
        ':' => [0, 4, 4, 0, 4, 4, 0],
        ';' => [0, 4, 4, 0, 4, 4, 8],
        '.' => [0, 0, 0, 0, 0, 12, 12],
        ',' => [0, 0, 0, 0, 4, 4, 8],
        '\'' => [4, 4, 8, 0, 0, 0, 0],
        '"' => [10, 10, 20, 0, 0, 0, 0],
        '`' => [8, 4, 2, 0, 0, 0, 0],
        '/' => [1, 2, 2, 4, 8, 8, 16],
        '\\' => [16, 8, 8, 4, 2, 2, 1],
        '[' => [14, 8, 8, 8, 8, 8, 14],
        ']' => [14, 2, 2, 2, 2, 2, 14],
        '{' => [6, 8, 8, 16, 8, 8, 6],
        '}' => [12, 2, 2, 1, 2, 2, 12],
        '(' => [2, 4, 8, 8, 8, 4, 2],
        ')' => [8, 4, 2, 2, 2, 4, 8],
        '<' => [2, 4, 8, 16, 8, 4, 2],
        '>' => [8, 4, 2, 1, 2, 4, 8],
        '%' => [25, 25, 2, 4, 8, 19, 19],
        '#' => [10, 31, 10, 10, 31, 10, 0],
        '&' => [12, 18, 20, 8, 21, 18, 13],
        '$' => [4, 15, 20, 14, 5, 30, 4],
        '^' => [4, 10, 17, 0, 0, 0, 0],
        '@' => [14, 17, 23, 21, 23, 16, 14],
        '*' => [0, 21, 14, 31, 14, 21, 0],
        '!' => [4, 4, 4, 4, 4, 0, 4],
        '?' => [14, 17, 2, 4, 4, 0, 4],
        '|' => [4, 4, 4, 4, 4, 4, 4],
        '~' => [0, 0, 10, 21, 0, 0, 0],
        // 5x7 icons for status widgets (brightness sun, audio note, mute, bolt, battery, clock)
        '\u{2600}' => [4, 21, 14, 31, 14, 21, 4],
        '\u{266a}' => [6, 5, 4, 4, 12, 28, 12],
        '\u{00d7}' => [0, 17, 10, 4, 10, 17, 0],
        '\u{26a1}' => [6, 12, 30, 6, 12, 24, 16],
        '\u{25ae}' => [4, 14, 10, 14, 14, 14, 14],
        '\u{25f7}' => [14, 21, 21, 23, 17, 17, 14],
        '\u{2022}' => [0, 0, 14, 14, 14, 0, 0],
        '\u{2026}' => [0, 0, 0, 0, 0, 0, 21],
        '\u{2013}' | '\u{2014}' => [0, 0, 0, 31, 0, 0, 0],
        '\u{2190}' => [0, 4, 8, 31, 8, 4, 0],
        '\u{2192}' => [0, 4, 2, 31, 2, 4, 0],
        '\u{2191}' => [4, 14, 21, 4, 4, 4, 4],
        '\u{2193}' => [4, 4, 4, 4, 21, 14, 4],
        '\u{2713}' => [0, 1, 2, 4, 20, 8, 0],
        ' ' => [0; 7],
        _ => [0, 14, 17, 17, 17, 14, 0],
    }
}

pub(super) fn blit_premul(
    dst: &mut [u8],
    dst_size: (u32, u32),
    src: &[u8],
    src_w: i32,
    src_h: i32,
    dst_x: i32,
    dst_y: i32,
) {
    let dw = dst_size.0 as i32;
    let dh = dst_size.1 as i32;
    let sy0 = (-dst_y).max(0);
    let sy1 = src_h.min(dh - dst_y);
    let sx0 = (-dst_x).max(0);
    let sx1 = src_w.min(dw - dst_x);
    if sy0 >= sy1 || sx0 >= sx1 {
        return;
    }
    let span = (sx1 - sx0) as usize * 4;
    let src_stride = src_w as usize * 4;
    let dst_stride = dw as usize * 4;
    let sx_off = sx0 as usize * 4;
    let dx_off = (dst_x + sx0) as usize * 4;

    for sy in sy0..sy1 {
        let s_start = sy as usize * src_stride + sx_off;
        let d_start = (dst_y + sy) as usize * dst_stride + dx_off;
        let s_row = &src[s_start..s_start + span];
        let d_row = &mut dst[d_start..d_start + span];
        for (sp, dp) in s_row
            .as_chunks::<4>()
            .0
            .iter()
            .zip(d_row.as_chunks_mut::<4>().0.iter_mut())
        {
            let sa = sp[3];
            if sa == 0 {
                continue;
            }
            if sa == 255 {
                dp.copy_from_slice(sp);
            } else {
                let inv = (255 - sa) as u32;
                dp[0] = (sp[0] as u32 + ((dp[0] as u32 * inv + 128) >> 8)).min(255) as u8;
                dp[1] = (sp[1] as u32 + ((dp[1] as u32 * inv + 128) >> 8)).min(255) as u8;
                dp[2] = (sp[2] as u32 + ((dp[2] as u32 * inv + 128) >> 8)).min(255) as u8;
                dp[3] = 255;
            }
        }
    }
}

pub(super) fn fill_rect(buffer: &mut [u8], screen_size: (u32, u32), rect: [i32; 4], color: [u8; 4]) {
    if color[3] < 255 {
        blend_rect_alpha(buffer, screen_size, rect, color);
        return;
    }
    let (screen_w, screen_h) = screen_size;
    let [x, y, w, h] = rect;
    let x0 = x.clamp(0, screen_w as i32) as usize;
    let x1 = (x + w).clamp(0, screen_w as i32) as usize;
    let y0 = y.clamp(0, screen_h as i32) as usize;
    let y1 = (y + h).clamp(0, screen_h as i32) as usize;
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let stride = screen_w as usize * 4;
    let row_len = (x1 - x0) * 4;
    let x_off = x0 * 4;
    let packed = u32::from_ne_bytes(color);

    for py in y0..y1 {
        let row_start = py * stride + x_off;
        let row = &mut buffer[row_start..row_start + row_len];
        // SAFETY: `align_to_mut::<u32>` checks alignment at runtime and is sound for `u8` -> `u32`.
        let (prefix, middle, suffix) = unsafe { row.align_to_mut::<u32>() };
        if prefix.is_empty() && suffix.is_empty() {
            middle.fill(packed);
        } else {
            for px in row.as_chunks_mut::<4>().0.iter_mut() {
                px.copy_from_slice(&color);
            }
        }
    }
}

pub(super) fn draw_border(
    buffer: &mut [u8],
    screen_size: (u32, u32),
    rect: [i32; 4],
    thickness: i32,
    color: [u8; 4],
) {
    if thickness <= 0 {
        return;
    }
    let [x, y, w, h] = rect;
    if w <= 0 || h <= 0 {
        return;
    }
    fill_rect(buffer, screen_size, [x, y, w, thickness], color);
    fill_rect(
        buffer,
        screen_size,
        [x, y + h - thickness, w, thickness],
        color,
    );
    fill_rect(buffer, screen_size, [x, y, thickness, h], color);
    fill_rect(
        buffer,
        screen_size,
        [x + w - thickness, y, thickness, h],
        color,
    );
}
