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
    pub(super) bar: Option<CachedSurface>,
    pub(super) dock: Option<CachedSurface>,
    pub(super) spotlight: Option<CachedSurface>,
    pub(super) radial: Option<CachedSurface>,
    pub(super) osk: Option<CachedSurface>,
    pub(super) sysmenu: Option<CachedSurface>,
    pub(super) battery_edges: [SolidColorBuffer; 4],
    pub(super) window_borders: HashMap<u32, [SolidColorBuffer; 4]>,
}

impl Default for UiCaches {
    fn default() -> Self {
        Self {
            bar: None,
            dock: None,
            spotlight: None,
            radial: None,
            osk: None,
            sysmenu: None,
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
pub(super) fn darken_rgba(c: [u8; 4], amt: f32) -> [u8; 4] {
    lerp_rgba(c, [0x14, 0x15, 0x11, c[3]], amt)
}

#[inline]
pub(super) fn blend_pixel_premul(
    buffer: &mut [u8],
    screen_w: usize,
    screen_h: usize,
    px: i32,
    py: i32,
    src_straight: [u8; 4],
    cov: f32,
) {
    if px < 0 || py < 0 || px >= screen_w as i32 || py >= screen_h as i32 {
        return;
    }
    let sa = (src_straight[3] as f32 / 255.0) * cov.clamp(0.0, 1.0);
    if sa <= 0.001 {
        return;
    }
    let offset = (py as usize * screen_w + px as usize) * 4;
    if sa >= 0.999 {
        buffer[offset] = src_straight[0];
        buffer[offset + 1] = src_straight[1];
        buffer[offset + 2] = src_straight[2];
        buffer[offset + 3] = 255;
        return;
    }
    let sr = src_straight[0] as f32 * sa;
    let sg = src_straight[1] as f32 * sa;
    let sb = src_straight[2] as f32 * sa;
    let inv = 1.0 - sa;
    buffer[offset] = (sr + buffer[offset] as f32 * inv).round().clamp(0.0, 255.0) as u8;
    buffer[offset + 1] = (sg + buffer[offset + 1] as f32 * inv).round().clamp(0.0, 255.0) as u8;
    buffer[offset + 2] = (sb + buffer[offset + 2] as f32 * inv).round().clamp(0.0, 255.0) as u8;
    buffer[offset + 3] = (sa * 255.0 + buffer[offset + 3] as f32 * inv)
        .round()
        .clamp(0.0, 255.0) as u8;
}

#[inline]
pub(super) fn rounded_rect_sdf(px: f32, py: f32, cx: f32, cy: f32, hx: f32, hy: f32, r: f32) -> f32 {
    let qx = (px - cx).abs() - (hx - r);
    let qy = (py - cy).abs() - (hy - r);
    qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - r
}

pub(super) fn fill_rounded_rect(
    buffer: &mut [u8],
    screen_size: (u32, u32),
    rect: [i32; 4],
    radius: f32,
    color: [u8; 4],
) {
    let [x, y, w, h] = rect;
    if w <= 0 || h <= 0 {
        return;
    }
    let sw = screen_size.0 as usize;
    let sh = screen_size.1 as usize;
    let r = radius.min(w as f32 * 0.5).min(h as f32 * 0.5).max(0.0);
    if r <= 0.01 && color[3] == 255 {
        fill_rect(buffer, screen_size, rect, color);
        return;
    }
    let cx = x as f32 + w as f32 * 0.5;
    let cy = y as f32 + h as f32 * 0.5;
    let hx = w as f32 * 0.5;
    let hy = h as f32 * 0.5;
    let x0 = x.max(0);
    let y0 = y.max(0);
    let x1 = (x + w).min(sw as i32);
    let y1 = (y + h).min(sh as i32);

    for py in y0..y1 {
        let fy = py as f32 + 0.5;
        for px in x0..x1 {
            let fx = px as f32 + 0.5;
            let dist = rounded_rect_sdf(fx, fy, cx, cy, hx, hy, r);
            if dist < 0.75 {
                let cov = (0.5 - dist).clamp(0.0, 1.0);
                blend_pixel_premul(buffer, sw, sh, px, py, color, cov);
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
    if w <= 0 || h <= 0 || thickness <= 0.0 {
        return;
    }
    let sw = screen_size.0 as usize;
    let sh = screen_size.1 as usize;
    let r = radius.min(w as f32 * 0.5).min(h as f32 * 0.5).max(0.0);
    let cx = x as f32 + w as f32 * 0.5;
    let cy = y as f32 + h as f32 * 0.5;
    let hx = w as f32 * 0.5;
    let hy = h as f32 * 0.5;
    let x0 = x.max(0);
    let y0 = y.max(0);
    let x1 = (x + w).min(sw as i32);
    let y1 = (y + h).min(sh as i32);

    for py in y0..y1 {
        let fy = py as f32 + 0.5;
        for px in x0..x1 {
            let fx = px as f32 + 0.5;
            let dist = rounded_rect_sdf(fx, fy, cx, cy, hx, hy, r);
            if dist < 0.75 && dist > -(thickness + 0.75) {
                let outer = (0.5 - dist).clamp(0.0, 1.0);
                let inner = (dist + thickness + 0.5).clamp(0.0, 1.0);
                let cov = outer.min(inner);
                if cov > 0.005 {
                    blend_pixel_premul(buffer, sw, sh, px, py, color, cov);
                }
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
    if w <= 0 || h <= 0 || spread <= 0 {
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
    let x0 = (x - spread).max(0);
    let y0 = (y - spread).max(0);
    let x1 = (x + w + spread).min(sw as i32);
    let y1 = (y + h + spread + 2).min(sh as i32);

    for py in y0..y1 {
        let fy = py as f32 + 0.5;
        for px in x0..x1 {
            let fx = px as f32 + 0.5;
            let dist = rounded_rect_sdf(fx, fy, cx, cy, hx, hy, r);
            if dist > -1.0 && dist < sp {
                let t = (1.0 - (dist.max(0.0) / sp)).clamp(0.0, 1.0);
                let falloff = t * t;
                blend_pixel_premul(buffer, sw, sh, px, py, [0, 0, 0, max_alpha], falloff);
            }
        }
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
    if line_w <= 0 || h <= 4 {
        return;
    }
    let sw = screen_size.0 as usize;
    let sh = screen_size.1 as usize;
    for px in (x + inset_x)..(x + inset_x + line_w) {
        let t = ((px - x - inset_x) as f32 / line_w as f32) * std::f32::consts::PI;
        let edge_fade = t.sin().powf(0.45);
        blend_pixel_premul(buffer, sw, sh, px, y + 1, [255, 255, 255, alpha], edge_fade);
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
    let sw = screen_size.0 as usize;
    let sh = screen_size.1 as usize;
    let x0 = (cx - r - 1.0).floor().max(0.0) as i32;
    let y0 = (cy - r - 1.0).floor().max(0.0) as i32;
    let x1 = (cx + r + 1.0).ceil().min(sw as f32) as i32;
    let y1 = (cy + r + 1.0).ceil().min(sh as f32) as i32;
    for py in y0..y1 {
        let dy = py as f32 + 0.5 - cy;
        for px in x0..x1 {
            let dx = px as f32 + 0.5 - cx;
            let dist = dx.hypot(dy) - r;
            if dist < 0.75 {
                let cov = (0.5 - dist).clamp(0.0, 1.0);
                blend_pixel_premul(buffer, sw, sh, px, py, color, cov);
            }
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
    let sw = screen_size.0 as usize;
    let sh = screen_size.1 as usize;
    let x0 = (cx - r - thickness - 1.0).floor().max(0.0) as i32;
    let y0 = (cy - r - thickness - 1.0).floor().max(0.0) as i32;
    let x1 = (cx + r + thickness + 1.0).ceil().min(sw as f32) as i32;
    let y1 = (cy + r + thickness + 1.0).ceil().min(sh as f32) as i32;
    for py in y0..y1 {
        let dy = py as f32 + 0.5 - cy;
        for px in x0..x1 {
            let dx = px as f32 + 0.5 - cx;
            let dist = (dx.hypot(dy) - r).abs() - thickness * 0.5;
            if dist < 0.75 {
                let cov = (0.5 - dist).clamp(0.0, 1.0);
                blend_pixel_premul(buffer, sw, sh, px, py, color, cov);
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
    let (screen_w, screen_h) = screen_size;
    let [x, y, w, h] = rect;
    let x0 = x.clamp(0, screen_w as i32);
    let x1 = (x + w).clamp(0, screen_w as i32);
    let y0 = y.clamp(0, screen_h as i32);
    let y1 = (y + h).clamp(0, screen_h as i32);
    for py in y0..y1 {
        for px in x0..x1 {
            blend_pixel_premul(buffer, screen_w as usize, screen_h as usize, px, py, color, 1.0);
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
    let scale = scale.max(1);
    let sw = screen_size.0 as usize;
    let sh = screen_size.1 as usize;
    for ch in value.chars() {
        let rows = glyph(ch);
        for (row_idx, &bits) in rows.iter().enumerate() {
            for col in 0..5 {
                if bits & (1 << (4 - col)) != 0 {
                    for sy in 0..scale {
                        for sx in 0..scale {
                            blend_pixel_premul(
                                buffer,
                                sw,
                                sh,
                                x + col * scale + sx,
                                y + row_idx as i32 * scale + sy,
                                color,
                                1.0,
                            );
                        }
                    }
                }
            }
        }
        x += 6 * scale;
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
    for sy in 0..src_h {
        let py = dst_y + sy;
        if py < 0 || py >= dh {
            continue;
        }
        for sx in 0..src_w {
            let px = dst_x + sx;
            if px < 0 || px >= dw {
                continue;
            }
            let so = ((sy * src_w + sx) * 4) as usize;
            let sa = src[so + 3] as f32 / 255.0;
            if sa <= 0.001 {
                continue;
            }
            let doff = ((py * dw + px) * 4) as usize;
            if sa >= 0.999 {
                dst[doff..doff + 4].copy_from_slice(&src[so..so + 4]);
            } else {
                let inv = 1.0 - sa;
                dst[doff] = (src[so] as f32 + dst[doff] as f32 * inv).round().clamp(0.0, 255.0) as u8;
                dst[doff + 1] = (src[so + 1] as f32 + dst[doff + 1] as f32 * inv).round().clamp(0.0, 255.0) as u8;
                dst[doff + 2] = (src[so + 2] as f32 + dst[doff + 2] as f32 * inv).round().clamp(0.0, 255.0) as u8;
                dst[doff + 3] = 255;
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

    for py in y0..y1 {
        let row_start = (py * screen_w as usize) * 4;
        for px in x0..x1 {
            let offset = row_start + px * 4;
            buffer[offset..offset + 4].copy_from_slice(&color);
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
