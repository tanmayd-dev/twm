//! Cached GPU UI Surface Rasterization & Headless Screenshot Capture (`twm-shell/src/ui/render.rs`)
//!
//! Renders internal compositor UI (status bar, dock, Spotlight HUD, radial menu,
//! OSK, and battery perimeter alert) into cached `MemoryRenderBuffer` textures
//! only when state changes, emitting 1 GPU element per component instead of
//! hundreds of per-frame solid rectangles.

use anyhow::{Context, Result};
use smithay::{
    backend::{
        allocator::Fourcc,
        renderer::{
            element::{
                memory::{MemoryRenderBuffer, MemoryRenderBufferRenderElement},
                solid::{SolidColorBuffer, SolidColorRenderElement},
                Kind,
            },
            gles::GlesRenderer,
            Color32F,
        },
    },
    utils::{Rectangle, Transform},
};
use std::cell::RefCell;
use std::collections::HashMap;
use std::fs::File;
use std::io::Write;
use std::path::Path;

use crate::ui::anim::HoverTarget;
use crate::wayland::drm::SurfaceElement;

const SHADOW_PAD: i32 = 6;

struct CachedSurface {
    key: u64,
    width: i32,
    height: i32,
    buffer: MemoryRenderBuffer,
}

impl CachedSurface {
    fn new(width: i32, height: i32) -> Self {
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

    fn update_if_dirty<F>(&mut self, key: u64, width: i32, height: i32, draw: F)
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

    fn element(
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

struct UiCaches {
    bar: Option<CachedSurface>,
    dock: Option<CachedSurface>,
    spotlight: Option<CachedSurface>,
    radial: Option<CachedSurface>,
    osk: Option<CachedSurface>,
    sysmenu: Option<CachedSurface>,
    battery_edges: [SolidColorBuffer; 4],
    window_borders: HashMap<u32, [SolidColorBuffer; 4]>,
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
    static UI_CACHES: RefCell<UiCaches> = RefCell::new(UiCaches::default());
}

#[inline]
fn hash_bytes(mut h: u64, bytes: &[u8]) -> u64 {
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

#[inline]
fn hash_u32(h: u64, v: u32) -> u64 {
    hash_bytes(h, &v.to_le_bytes())
}

#[inline]
fn hash_i32(h: u64, v: i32) -> u64 {
    hash_bytes(h, &v.to_le_bytes())
}

#[inline]
fn hash_u64(h: u64, v: u64) -> u64 {
    hash_bytes(h, &v.to_le_bytes())
}

/// Emit 4 border rectangles around `bounds` (`[x, y, w, h]`) using Smithay
/// `SolidColorBuffer` so CommitCounter only increments on size or color change.
pub(crate) fn render_window_border(
    elements: &mut Vec<SurfaceElement>,
    window_id: u32,
    bounds: [i32; 4],
    border_width: i32,
    color_rgba: [f32; 4],
    alpha: f32,
) {
    let [x, y, w, h] = bounds;
    if border_width <= 0 || w <= 0 || h <= 0 || alpha <= 0.01 {
        return;
    }
    let color = Color32F::new(color_rgba[0], color_rgba[1], color_rgba[2], color_rgba[3]);
    let sides = [
        [x, y, w, border_width],
        [x, y + h - border_width, w, border_width],
        [x, y + border_width, border_width, (h - 2 * border_width).max(0)],
        [
            x + w - border_width,
            y + border_width,
            border_width,
            (h - 2 * border_width).max(0),
        ],
    ];
    UI_CACHES.with(|caches| {
        let mut caches = caches.borrow_mut();
        let buffers = caches
            .window_borders
            .entry(window_id)
            .or_insert_with(|| std::array::from_fn(|_| SolidColorBuffer::default()));
        for (buf, side) in buffers.iter_mut().zip(sides) {
            if side[2] > 0 && side[3] > 0 {
                buf.update((side[2], side[3]), color);
                elements.push(
                    SolidColorRenderElement::from_buffer(
                        buf,
                        (side[0], side[1]),
                        1.0,
                        alpha.clamp(0.0, 1.0),
                        Kind::Unspecified,
                    )
                    .into(),
                );
            }
        }
    });
}

#[inline]
fn settle_offset_y(visible: bool, alpha: f32, travel_px: f32) -> i32 {
    if visible {
        ((1.0 - alpha) * travel_px).round() as i32
    } else {
        ((1.0 - alpha) * (travel_px * 0.7)).round() as i32
    }
}

/// Build foreground overlays (battery perimeter alert, Spotlight HUD, Radial Menu, OSK, SysMenu)
/// in front-to-back order.
pub(crate) fn render_foreground_overlays(
    renderer: &mut GlesRenderer,
    state: &crate::ShellState,
    width: i32,
    height: i32,
    now: std::time::Instant,
) -> Vec<SurfaceElement> {
    let mut elements = Vec::new();
    let scale = state.anim_scale();
    let anim = &state.ui_anim;

    UI_CACHES.with(|caches| {
        let mut caches = caches.borrow_mut();

        let bat_alpha = anim.battery_alert.alpha(now, scale);
        if anim.battery_alert.should_draw(now, scale) && bat_alpha > 0.01 {
            let t = (state.battery.perimeter_border.thickness_px as i32).max(1);
            let red = Color32F::new(0.98, 0.15, 0.45, 1.0);
            let sides = [
                [0, 0, width, t],
                [0, height - t, width, t],
                [0, 0, t, height],
                [width - t, 0, t, height],
            ];
            for (buf, side) in caches.battery_edges.iter_mut().zip(sides) {
                if side[2] > 0 && side[3] > 0 {
                    buf.update((side[2], side[3]), red);
                    elements.push(
                        SolidColorRenderElement::from_buffer(
                            buf,
                            (side[0], side[1]),
                            1.0,
                            bat_alpha,
                            Kind::Unspecified,
                        )
                        .into(),
                    );
                }
            }
        }

        if anim.spotlight.should_draw(now, scale) {
            let [sx, sy, sw, sh] = state.spotlight.geometry;
            let alpha = anim.spotlight.alpha(now, scale);
            let dy = settle_offset_y(state.spotlight.visible, alpha, 8.0);
            if state.spotlight.visible {
                let bw = sw + SHADOW_PAD * 2;
                let bh = sh + SHADOW_PAD * 2;
                let sel_y_q = (anim.spotlight_sel.sample(now, scale) * 40.0).round() as i32;
                let mut key = 0xcbf29ce484222325u64;
                key = hash_i32(key, sw);
                key = hash_i32(key, sh);
                key = hash_u32(key, state.spotlight.selected_index as u32);
                key = hash_i32(key, sel_y_q);
                key = hash_u64(key, anim.interactive_cache_token(now, scale));
                key = hash_bytes(key, state.spotlight.query.as_bytes());
                for c in state.spotlight.candidates.iter().take(6) {
                    key = hash_bytes(key, c.name.as_bytes());
                    key = hash_bytes(key, c.kind.as_bytes());
                    if let Some(ref desc) = c.description {
                        key = hash_bytes(key, desc.as_bytes());
                    }
                }
                let surface = caches
                    .spotlight
                    .get_or_insert_with(|| CachedSurface::new(bw, bh));
                surface.update_if_dirty(key, bw, bh, |buf, w, h| {
                    rasterize_spotlight(buf, w, h, SHADOW_PAD, state, now);
                });
            }
            if let Some(surface) = caches.spotlight.as_ref() {
                if let Some(el) = surface.element(renderer, sx - SHADOW_PAD, sy - SHADOW_PAD + dy, alpha) {
                    elements.push(el);
                }
            }
        }

        if anim.radial.should_draw(now, scale) {
            let r = (state.radial_menu.radius as i32).max(60);
            let rw = r * 2;
            let rh = r * 2;
            let rx = state.radial_menu.center[0] - r;
            let ry = state.radial_menu.center[1] - r;
            let alpha = anim.radial.alpha(now, scale);
            let dy = settle_offset_y(state.radial_menu.visible, alpha, 5.0);
            if state.radial_menu.visible {
                let bw = rw + SHADOW_PAD * 2;
                let bh = rh + SHADOW_PAD * 2;
                let mut key = 0xcbf29ce484222325u64;
                key = hash_i32(key, rw);
                key = hash_u32(key, state.radial_menu.selected_slice.unwrap_or(999));
                let surface = caches
                    .radial
                    .get_or_insert_with(|| CachedSurface::new(bw, bh));
                surface.update_if_dirty(key, bw, bh, |buf, w, h| {
                    rasterize_radial(buf, w, h, SHADOW_PAD, &state.radial_menu);
                });
            }
            if let Some(surface) = caches.radial.as_ref() {
                if let Some(el) = surface.element(renderer, rx - SHADOW_PAD, ry - SHADOW_PAD + dy, alpha) {
                    elements.push(el);
                }
            }
        }

        if anim.osk.should_draw(now, scale) {
            let [ox, oy, ow, oh] = state.osk.geometry;
            let alpha = anim.osk.alpha(now, scale);
            let dy = settle_offset_y(state.osk.visible, alpha, 10.0);
            if state.osk.visible {
                let bw = ow + SHADOW_PAD * 2;
                let bh = oh + SHADOW_PAD * 2;
                let mut key = 0xcbf29ce484222325u64;
                key = hash_i32(key, ow);
                key = hash_i32(key, oh);
                key = hash_u32(key, state.osk.selected_key[0] as u32);
                key = hash_u32(key, state.osk.selected_key[1] as u32);
                let surface = caches.osk.get_or_insert_with(|| CachedSurface::new(bw, bh));
                surface.update_if_dirty(key, bw, bh, |buf, w, h| {
                    rasterize_osk(buf, w, h, SHADOW_PAD, &state.osk);
                });
            }
            if let Some(surface) = caches.osk.as_ref() {
                if let Some(el) = surface.element(renderer, ox - SHADOW_PAD, oy - SHADOW_PAD + dy, alpha) {
                    elements.push(el);
                }
            }
        }

        if anim.sysmenu.should_draw(now, scale) {
            let [mx, my, mw, mh] = state.sysmenu.geometry;
            let alpha = anim.sysmenu.alpha(now, scale);
            let dy = settle_offset_y(state.sysmenu.visible, alpha, 8.0);
            if state.sysmenu.visible {
                let bw = mw + SHADOW_PAD * 2;
                let bh = mh + SHADOW_PAD * 2;
                let sel_y_q = (anim.sysmenu_sel.sample(now, scale)
                    * crate::ui::sysmenu::SysMenuState::row_height() as f32)
                    .round() as i32;
                let mut key = 0xcbf29ce484222325u64;
                key = hash_i32(key, mw);
                key = hash_i32(key, mh);
                key = hash_u32(key, state.sysmenu.selected_index as u32);
                key = hash_i32(key, sel_y_q);
                key = hash_u64(key, anim.interactive_cache_token(now, scale));
                key = hash_u32(key, state.active_tags);
                key = hash_bytes(key, state.layout.as_bytes());
                key = hash_bytes(key, state.power_mode.as_bytes());
                key = hash_u32(key, state.battery.percent);
                key = hash_u32(key, state.bar.visible as u32);
                let surface = caches
                    .sysmenu
                    .get_or_insert_with(|| CachedSurface::new(bw, bh));
                surface.update_if_dirty(key, bw, bh, |buf, w, h| {
                    rasterize_sysmenu(buf, w, h, SHADOW_PAD, state, now);
                });
            }
            if let Some(surface) = caches.sysmenu.as_ref() {
                if let Some(el) = surface.element(renderer, mx - SHADOW_PAD, my - SHADOW_PAD + dy, alpha) {
                    elements.push(el);
                }
            }
        }
    });
    elements
}

/// Build the integrated status bar and empty-workspace dock in front-to-back order.
pub(crate) fn render_bar_and_dock(
    renderer: &mut GlesRenderer,
    state: &crate::ShellState,
    width: i32,
    now: std::time::Instant,
) -> Vec<SurfaceElement> {
    let mut elements = Vec::new();
    let scale = state.anim_scale();
    let anim = &state.ui_anim;
    let any_fullscreen = state
        .windows
        .iter()
        .any(|window| window.fullscreen && window.visible);

    UI_CACHES.with(|caches| {
        let mut caches = caches.borrow_mut();

        if anim.bar.should_draw(now, scale) && !any_fullscreen {
            let bh = state.runtime_config.bar_height as i32;
            let bar_alpha = anim.bar.alpha(now, scale);
            let bar_dy = -((1.0 - bar_alpha) * (bh as f32 * 0.45)).round() as i32;

            let mut occupied_mask = 0u32;
            for w in &state.windows {
                if !w.scratchpad {
                    occupied_mask |= w.tag;
                }
            }
            let focused_title = state
                .windows
                .iter()
                .find(|w| w.id == state.focused_id)
                .map(|w| w.title.as_str())
                .unwrap_or("");

            let mut key = 0xcbf29ce484222325u64;
            key = hash_i32(key, width);
            key = hash_i32(key, bh);
            key = hash_u32(key, state.active_tags);
            key = hash_u32(key, occupied_mask);
            key = hash_u32(key, state.focused_id);
            key = hash_u64(key, anim.interactive_cache_token(now, scale));
            key = hash_bytes(key, state.layout.as_bytes());
            key = hash_bytes(key, focused_title.as_bytes());
            for widget in &state.bar.widgets {
                key = hash_bytes(key, widget.id.as_bytes());
                key = hash_bytes(key, widget.text.as_bytes());
            }

            let surface = caches.bar.get_or_insert_with(|| CachedSurface::new(width, bh));
            surface.update_if_dirty(key, width, bh, |buf, w, h| {
                rasterize_bar(buf, w, h, state, focused_title, now);
            });
            if let Some(el) = surface.element(renderer, 0, bar_dy, bar_alpha) {
                elements.push(el);
            }
        }

        let visible_windows = state
            .windows
            .iter()
            .filter(|window| crate::wm::is_entry_visible(window, state.active_tags))
            .count();
        let dock_visible_now = state.dock.is_visible(visible_windows);

        if anim.dock.should_draw(now, scale) {
            let [dx, dy, dw, dh] = state.dock.geometry;
            let dock_alpha = anim.dock.alpha(now, scale);
            let slide_y = settle_offset_y(dock_visible_now, dock_alpha, 12.0);
            if dock_visible_now {
                let bw = dw + SHADOW_PAD * 2;
                let bh = dh + SHADOW_PAD * 2;
                let mut key = 0xcbf29ce484222325u64;
                key = hash_i32(key, dw);
                key = hash_i32(key, dh);
                key = hash_u32(key, state.sysmenu.visible as u32);
                key = hash_u64(key, anim.interactive_cache_token(now, scale));
                for item in &state.dock.items {
                    key = hash_bytes(key, item.name.as_bytes());
                    key = hash_bytes(key, item.exec.as_bytes());
                }
                let surface = caches.dock.get_or_insert_with(|| CachedSurface::new(bw, bh));
                surface.update_if_dirty(key, bw, bh, |buf, w, h| {
                    rasterize_dock(buf, w, h, SHADOW_PAD, state, now);
                });
            }
            if let Some(surface) = caches.dock.as_ref() {
                if let Some(el) =
                    surface.element(renderer, dx - SHADOW_PAD, dy - SHADOW_PAD + slide_y, dock_alpha)
                {
                    elements.push(el);
                }
            }
        }
    });
    elements
}

// ---------------------------------------------------------------------------
// Anti-Aliased Premultiplied RGBA Rasterization Primitives
// ---------------------------------------------------------------------------

#[inline]
fn lerp_rgba(a: [u8; 4], b: [u8; 4], t: f32) -> [u8; 4] {
    let t = t.clamp(0.0, 1.0);
    [
        (a[0] as f32 + (b[0] as f32 - a[0] as f32) * t).round() as u8,
        (a[1] as f32 + (b[1] as f32 - a[1] as f32) * t).round() as u8,
        (a[2] as f32 + (b[2] as f32 - a[2] as f32) * t).round() as u8,
        (a[3] as f32 + (b[3] as f32 - a[3] as f32) * t).round() as u8,
    ]
}

#[inline]
fn lighten_rgba(c: [u8; 4], amt: f32) -> [u8; 4] {
    lerp_rgba(c, [0xf8, 0xf8, 0xf2, c[3]], amt)
}

#[inline]
fn darken_rgba(c: [u8; 4], amt: f32) -> [u8; 4] {
    lerp_rgba(c, [0x14, 0x15, 0x11, c[3]], amt)
}

#[inline]
fn blend_pixel_premul(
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
fn rounded_rect_sdf(px: f32, py: f32, cx: f32, cy: f32, hx: f32, hy: f32, r: f32) -> f32 {
    let qx = (px - cx).abs() - (hx - r);
    let qy = (py - cy).abs() - (hy - r);
    qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - r
}

fn fill_rounded_rect(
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

fn stroke_rounded_rect(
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

fn draw_soft_shadow(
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

fn draw_top_specular(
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

fn fill_circle_aa(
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

fn stroke_circle_aa(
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

fn blend_rect_alpha(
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

fn widget_palette(widget: &crate::ui::bar::BarWidget, index: usize) -> ([u8; 4], [u8; 4], [u8; 4]) {
    // Returns (pill_bg, accent, value_fg) in the Unokai palette.
    let fg = [0xf8, 0xf8, 0xf2, 0xff];
    match widget.id.as_str() {
        "twm-volume" => {
            if widget.text.contains("MUTE") || widget.text.starts_with('\u{00d7}') {
                ([0x40, 0x24, 0x2d, 0xff], [0xf9, 0x26, 0x72, 0xff], [0xf8, 0xc8, 0xd8, 0xff])
            } else {
                ([0x23, 0x35, 0x39, 0xff], [0x66, 0xd9, 0xef, 0xff], fg)
            }
        }
        "twm-backlight" => ([0x39, 0x2f, 0x22, 0xff], [0xfd, 0x97, 0x1f, 0xff], fg),
        "twm-battery" => {
            let pct = widget
                .text
                .split_whitespace()
                .find_map(|tok| tok.trim_end_matches('%').parse::<u32>().ok())
                .unwrap_or(100);
            let charging = widget.text.starts_with('\u{26a1}');
            if !charging && pct <= 20 {
                ([0x44, 0x22, 0x2b, 0xff], [0xf9, 0x26, 0x72, 0xff], [0xff, 0xd8, 0xe0, 0xff])
            } else if !charging && pct <= 45 {
                ([0x38, 0x34, 0x22, 0xff], [0xe6, 0xdb, 0x74, 0xff], fg)
            } else {
                ([0x2a, 0x37, 0x22, 0xff], [0xa6, 0xe2, 0x2e, 0xff], fg)
            }
        }
        "twm-clock" => ([0x37, 0x34, 0x24, 0xff], [0xe6, 0xdb, 0x74, 0xff], fg),
        _ => {
            let accents = [
                ([0x32, 0x2b, 0x41, 0xff], [0xae, 0x81, 0xff, 0xff]),
                ([0x22, 0x37, 0x35, 0xff], [0xa1, 0xef, 0xe4, 0xff]),
                ([0x3a, 0x29, 0x39, 0xff], [0xfd, 0x5f, 0xf0, 0xff]),
            ];
            let (bg, acc) = accents[index % accents.len()];
            (bg, acc, fg)
        }
    }
}

fn rasterize_bar(
    buf: &mut [u8],
    w: i32,
    h: i32,
    state: &crate::ShellState,
    focused_title: &str,
    now: std::time::Instant,
) {
    let size = (w as u32, h as u32);
    let scale = state.anim_scale();
    let anim = &state.ui_anim;

    // Subtle vertical depth across the bar surface + crisp 1px rule
    fill_rect(buf, size, [0, 0, w, h], [0x26, 0x27, 0x21, 0xff]);
    fill_rect(buf, size, [0, 0, w, 1], [0x31, 0x32, 0x2b, 0xff]);
    fill_rect(buf, size, [0, h - 1, w, 1], [0x3c, 0x3b, 0x32, 0xff]);

    let tag_y = ((h - 18) / 2).max(1);
    let text_y = ((h - 7) / 2).max(1);

    for (index, tag) in state
        .bar
        .tag_indicators(state.active_tags, &state.windows)
        .iter()
        .enumerate()
    {
        let [x, ty, tw, th] = crate::ui::bar::tag_pill_rect(h, index);
        let hov = anim.hover_amount(HoverTarget::BarTag(index as u32), now, scale);
        let prs = anim.press_amount(HoverTarget::BarTag(index as u32), now, scale);

        let mut bg = if tag.active {
            [0xa6, 0xe2, 0x2e, 0xff]
        } else if tag.urgent {
            [0xf9, 0x26, 0x72, 0xff]
        } else if tag.occupied {
            [0x36, 0x35, 0x2c, 0xff]
        } else {
            [0x2b, 0x2c, 0x25, 0xb0]
        };
        if hov > 0.01 && !tag.active {
            bg = lerp_rgba(bg, [0x45, 0x44, 0x38, 0xff], hov * 0.75);
        }
        if prs > 0.01 {
            bg = lighten_rgba(bg, prs * 0.25);
        }
        fill_rounded_rect(buf, size, [x, ty, tw, th], 4.5, bg);

        if tag.occupied && !tag.active {
            fill_rounded_rect(
                buf,
                size,
                [x + 6, ty + th - 3, 8, 2],
                1.0,
                [0x66, 0xd9, 0xef, 0xe0],
            );
        } else if hov > 0.05 && !tag.active {
            fill_rounded_rect(
                buf,
                size,
                [x + 7, ty + th - 3, 6, 2],
                1.0,
                [0x66, 0xd9, 0xef, (hov * 140.0) as u8],
            );
        }

        let fg = if tag.active {
            [0x1a, 0x1b, 0x16, 0xff]
        } else if tag.urgent {
            [0xff, 0xff, 0xff, 0xff]
        } else if tag.occupied {
            [0xf8, 0xf8, 0xf2, 0xff]
        } else {
            lerp_rgba([0x74, 0x70, 0x5d, 0xff], [0xc8, 0xc4, 0xae, 0xff], hov)
        };
        draw_text(buf, size, &tag.tag.to_string(), x + 7, text_y, 1, fg);
    }

    // Layout pill (Unokai purple accent)
    let layout_rect = crate::ui::bar::layout_pill_rect(h);
    let layout_hov = anim.hover_amount(HoverTarget::BarLayout, now, scale);
    let layout_prs = anim.press_amount(HoverTarget::BarLayout, now, scale);
    let mut layout_bg = lerp_rgba([0x33, 0x2b, 0x42, 0xff], [0x41, 0x37, 0x54, 0xff], layout_hov);
    if layout_prs > 0.01 {
        layout_bg = lighten_rgba(layout_bg, layout_prs * 0.22);
    }
    let layout_sym = state
        .layout
        .parse::<crate::wm::LayoutKind>()
        .map(|k| k.symbol())
        .unwrap_or_else(|_| crate::ui::bar::BarState::layout_symbol(&state.layout));
    fill_rounded_rect(buf, size, layout_rect, 4.5, layout_bg);
    fill_rounded_rect(
        buf,
        size,
        [layout_rect[0] + 1, layout_rect[1] + 3, 2, layout_rect[3] - 6],
        1.0,
        [0xae, 0x81, 0xff, 0xff],
    );
    draw_text(
        buf,
        size,
        layout_sym,
        layout_rect[0] + 9,
        text_y,
        1,
        lerp_rgba([0xae, 0x81, 0xff, 0xff], [0xc8, 0xa8, 0xff, 0xff], layout_hov),
    );

    // Focused title (auto-clipped cleanly before widgets so they never collide)
    let widgets_x = crate::ui::bar::widgets_start_x(w, &state.bar.widgets);
    if !focused_title.is_empty() {
        let title_x = 272;
        let max_chars = ((widgets_x - title_x - 10) / 6).max(0) as usize;
        if max_chars >= 4 {
            let char_count = focused_title.chars().count();
            let title_trimmed = if char_count > max_chars {
                let mut s: String = focused_title.chars().take(max_chars.saturating_sub(2)).collect();
                s.push_str("..");
                s
            } else {
                focused_title.to_string()
            };
            draw_text(
                buf,
                size,
                &title_trimmed,
                title_x,
                text_y,
                1,
                [0xe8, 0xe8, 0xe0, 0xff],
            );
        }
    }

    // Right-aligned colorful Unokai status widgets
    for (idx, w_rect) in crate::ui::bar::widget_rects(w, h, &state.bar.widgets) {
        let widget = &state.bar.widgets[idx];
        let label = crate::ui::bar::widget_label(widget);
        let (mut pill_bg, accent, value_fg) = widget_palette(widget, idx);
        let hov = anim.hover_amount(HoverTarget::BarWidget(idx), now, scale);
        let prs = anim.press_amount(HoverTarget::BarWidget(idx), now, scale);
        if hov > 0.01 {
            pill_bg = lighten_rgba(pill_bg, hov * 0.14);
        }
        if prs > 0.01 {
            pill_bg = lighten_rgba(pill_bg, prs * 0.2);
        }
        fill_rounded_rect(buf, size, w_rect, 4.5, pill_bg);
        fill_rounded_rect(
            buf,
            size,
            [w_rect[0] + 1, w_rect[1] + 3, 2, w_rect[3] - 6],
            1.0,
            accent,
        );
        let mut chars = label.chars();
        if let Some(first) = chars.next() {
            let icon_or_first = !first.is_ascii_alphanumeric()
                || widget.id == "twm-volume"
                || widget.id == "twm-backlight"
                || widget.id == "twm-battery"
                || widget.id == "twm-clock";
            if icon_or_first {
                let mut first_buf = [0u8; 4];
                let first_str = first.encode_utf8(&mut first_buf);
                draw_text(buf, size, first_str, w_rect[0] + 6, text_y, 1, accent);
                let rest = chars.as_str();
                if !rest.is_empty() {
                    draw_text(buf, size, rest, w_rect[0] + 12, text_y, 1, value_fg);
                }
            } else {
                draw_text(buf, size, &label, w_rect[0] + 6, text_y, 1, accent);
            }
        }
    }

    // Close [X] button (Unokai pink/crimson `#f92672`)
    let close_hov = anim.hover_amount(HoverTarget::BarClose, now, scale);
    let close_prs = anim.press_amount(HoverTarget::BarClose, now, scale);
    let mut close_bg = lerp_rgba([0x3e, 0x20, 0x2b, 0xff], [0x5c, 0x26, 0x38, 0xff], close_hov);
    if close_prs > 0.01 {
        close_bg = lerp_rgba(close_bg, [0xf9, 0x26, 0x72, 0xff], close_prs * 0.45);
    }
    let close_rect = [w - 25, tag_y, 20, 18];
    fill_rounded_rect(buf, size, close_rect, 4.5, close_bg);
    fill_rounded_rect(
        buf,
        size,
        [w - 21, tag_y + 15, 12, 2],
        1.0,
        [0xf9, 0x26, 0x72, (170.0 + close_hov * 85.0) as u8],
    );
    draw_text(
        buf,
        size,
        "X",
        w - 18,
        text_y,
        1,
        lerp_rgba([0xf9, 0x26, 0x72, 0xff], [0xff, 0xc8, 0xd8, 0xff], close_hov * 0.5),
    );
}

fn draw_dock_menu_glyph(buf: &mut [u8], size: (u32, u32), cx: i32, cy: i32, active: bool, hov: f32) {
    let accent = if active {
        [0x66, 0xd9, 0xef, 0xff]
    } else {
        lerp_rgba([0xa6, 0xe2, 0x2e, 0xff], [0x66, 0xd9, 0xef, 0xff], hov)
    };
    let line_col = lerp_rgba([0xd8, 0xd8, 0xd0, 0xff], [0xf8, 0xf8, 0xf2, 0xff], hov);
    fill_rounded_rect(buf, size, [cx - 7, cy - 5, 14, 2], 1.0, accent);
    fill_rounded_rect(buf, size, [cx - 7, cy - 1, 14, 2], 1.0, line_col);
    fill_rounded_rect(buf, size, [cx - 7, cy + 3, 10, 2], 1.0, line_col);
}

fn draw_dock_app_glyph(buf: &mut [u8], size: (u32, u32), exec: &str, cx: i32, cy: i32, hov: f32) {
    let lower = exec.to_ascii_lowercase();
    if lower.contains("foot") || lower.contains("term") || lower.contains("kitty") || lower.contains("alacritty") {
        // Crisp terminal badge
        fill_rounded_rect(buf, size, [cx - 9, cy - 7, 18, 14], 3.0, [0x1c, 0x1d, 0x18, 0xff]);
        stroke_rounded_rect(
            buf,
            size,
            [cx - 9, cy - 7, 18, 14],
            3.0,
            1.0,
            lerp_rgba([0x5c, 0x5b, 0x4e, 0xff], [0xa6, 0xe2, 0x2e, 0xff], hov * 0.7),
        );
        draw_text(buf, size, ">", cx - 6, cy - 3, 1, [0xa6, 0xe2, 0x2e, 0xff]);
        fill_rect(buf, size, [cx + 1, cy + 2, 5, 2], [0x66, 0xd9, 0xef, 0xff]);
    } else if lower.contains("zen") || lower.contains("firefox") || lower.contains("browser") {
        // Crisp concentric Zen rings
        let outer = lerp_rgba([0x66, 0xd9, 0xef, 0xff], [0x8c, 0xe6, 0xf8, 0xff], hov);
        stroke_circle_aa(buf, size, cx as f32, cy as f32, 6.5, 1.8, outer);
        stroke_circle_aa(buf, size, cx as f32, cy as f32, 3.3, 1.2, [0xfd, 0x97, 0x1f, 0xe8]);
        fill_circle_aa(buf, size, cx as f32, cy as f32, 1.3, [0xf8, 0xf8, 0xf2, 0xff]);
    } else {
        // Minimalist app diamond/squircle
        fill_rounded_rect(buf, size, [cx - 7, cy - 7, 14, 14], 4.0, [0xae, 0x81, 0xff, 0xd0]);
        fill_circle_aa(buf, size, cx as f32, cy as f32, 2.5, [0xf8, 0xf8, 0xf2, 0xff]);
    }
}

fn rasterize_dock(
    buf: &mut [u8],
    bw: i32,
    bh: i32,
    pad: i32,
    state: &crate::ShellState,
    now: std::time::Instant,
) {
    let size = (bw as u32, bh as u32);
    let dock = &state.dock;
    let [dx, dy, dw, dh] = dock.geometry;
    let scale = state.anim_scale();
    let anim = &state.ui_anim;

    let panel_rect = [pad, pad, dw, dh];
    draw_soft_shadow(buf, size, panel_rect, 12.0, pad, 56);
    fill_rounded_rect(buf, size, panel_rect, 12.0, [0x24, 0x25, 0x1f, 0xf2]);
    stroke_rounded_rect(buf, size, panel_rect, 12.0, 1.0, [0x4c, 0x4b, 0x40, 0xee]);
    draw_top_specular(buf, size, panel_rect, 12.0, 22);

    // Left-side Menu button
    let [mx, my, mw, mh] = dock.menu_button_rect();
    let mrx = pad + (mx - dx);
    let mry = pad + (my - dy);
    let menu_hov = anim.hover_amount(HoverTarget::DockMenu, now, scale);
    let menu_prs = anim.press_amount(HoverTarget::DockMenu, now, scale);
    let menu_active = state.sysmenu.visible;
    let lift_y = if menu_prs > 0.05 {
        1
    } else {
        -(menu_hov * 1.5).round() as i32
    };
    let mut menu_bg = if menu_active {
        [0x2b, 0x3c, 0x40, 0xff]
    } else {
        lerp_rgba([0x31, 0x32, 0x2a, 0xff], [0x3d, 0x3f, 0x35, 0xff], menu_hov)
    };
    if menu_prs > 0.01 {
        menu_bg = darken_rgba(menu_bg, menu_prs * 0.2);
    }
    let menu_border = if menu_active {
        [0x66, 0xd9, 0xef, 0xd0]
    } else {
        lerp_rgba([0x46, 0x45, 0x3b, 0xc0], [0xa6, 0xe2, 0x2e, 0xd0], menu_hov)
    };
    fill_rounded_rect(buf, size, [mrx, mry + lift_y, mw, mh], 8.0, menu_bg);
    stroke_rounded_rect(buf, size, [mrx, mry + lift_y, mw, mh], 8.0, 1.0, menu_border);
    draw_dock_menu_glyph(
        buf,
        size,
        mrx + mw / 2,
        mry + lift_y + 17,
        menu_active,
        menu_hov,
    );
    let menu_label = "Menu";
    let label_w = menu_label.len() as i32 * 6;
    draw_text(
        buf,
        size,
        menu_label,
        mrx + (mw - label_w) / 2,
        mry + lift_y + 32,
        1,
        if menu_active {
            [0x66, 0xd9, 0xef, 0xff]
        } else {
            lerp_rgba([0xd8, 0xd8, 0xd0, 0xff], [0xf8, 0xf8, 0xf2, 0xff], menu_hov)
        },
    );
    if menu_active || menu_hov > 0.05 {
        let ind_a = if menu_active { 230 } else { (menu_hov * 170.0) as u8 };
        let ind_col = if menu_active {
            [0x66, 0xd9, 0xef, ind_a]
        } else {
            [0xa6, 0xe2, 0x2e, ind_a]
        };
        fill_rounded_rect(
            buf,
            size,
            [mrx + (mw - 16) / 2, mry + lift_y + mh - 4, 16, 2],
            1.0,
            ind_col,
        );
    }

    // Subtle hairline separator
    if let Some(div_x) = dock.divider_x() {
        let rx = pad + (div_x - dx);
        for py in (pad + 15)..(pad + dh - 15) {
            let t = ((py - (pad + 15)) as f32 / ((dh - 30).max(1) as f32)) * std::f32::consts::PI;
            blend_pixel_premul(
                buf,
                bw as usize,
                bh as usize,
                rx,
                py,
                [0x68, 0x67, 0x58, 0xb0],
                t.sin().powf(0.4),
            );
        }
    }

    // Pinned app cards
    for (index, item) in dock.items.iter().enumerate() {
        if let Some([ix, iy, iw, ih]) = dock.item_rect(index) {
            let rx = pad + (ix - dx);
            let ry = pad + (iy - dy);
            let hov = anim.hover_amount(HoverTarget::DockItem(index), now, scale);
            let prs = anim.press_amount(HoverTarget::DockItem(index), now, scale);
            let lift = if prs > 0.05 {
                1
            } else {
                -(hov * 1.5).round() as i32
            };

            let mut card_bg = lerp_rgba([0x31, 0x32, 0x2a, 0xff], [0x3d, 0x3f, 0x35, 0xff], hov);
            if prs > 0.01 {
                card_bg = lerp_rgba(card_bg, [0x66, 0xd9, 0xef, 0xff], prs * 0.22);
            }
            let card_border = lerp_rgba([0x46, 0x45, 0x3b, 0xc0], [0x66, 0xd9, 0xef, 0xd8], hov);

            fill_rounded_rect(buf, size, [rx, ry + lift, iw, ih], 8.0, card_bg);
            stroke_rounded_rect(buf, size, [rx, ry + lift, iw, ih], 8.0, 1.0, card_border);

            draw_dock_app_glyph(buf, size, &item.exec, rx + iw / 2, ry + lift + 17, hov);

            let label: String = item.name.chars().take(18).collect();
            let text_w = label.chars().count() as i32 * 6;
            let text_x = rx + ((iw - text_w) / 2).max(6);
            draw_text(
                buf,
                size,
                &label,
                text_x,
                ry + lift + 32,
                1,
                lerp_rgba([0xe6, 0xe6, 0xde, 0xff], [0xff, 0xff, 0xf8, 0xff], hov),
            );

            if hov > 0.05 || prs > 0.05 {
                let ind_a = ((hov.max(prs)) * 190.0).clamp(0.0, 255.0) as u8;
                fill_rounded_rect(
                    buf,
                    size,
                    [rx + (iw - 20) / 2, ry + lift + ih - 4, 20, 2],
                    1.0,
                    [0x66, 0xd9, 0xef, ind_a],
                );
            }
        }
    }
}

fn rasterize_spotlight(
    buf: &mut [u8],
    bw: i32,
    bh: i32,
    pad: i32,
    state: &crate::ShellState,
    now: std::time::Instant,
) {
    let size = (bw as u32, bh as u32);
    let spot = &state.spotlight;
    let [_, _, w, h] = spot.geometry;
    let scale = state.anim_scale();
    let anim = &state.ui_anim;

    let panel_rect = [pad, pad, w, h];
    draw_soft_shadow(buf, size, panel_rect, 10.0, pad, 62);
    fill_rounded_rect(buf, size, panel_rect, 10.0, [0x24, 0x25, 0x1f, 0xf6]);
    stroke_rounded_rect(buf, size, panel_rect, 10.0, 1.0, [0x50, 0x4f, 0x43, 0xf0]);
    draw_top_specular(buf, size, panel_rect, 10.0, 24);

    // Recessed search input box
    let input_rect = [pad + 14, pad + 14, w - 28, 36];
    fill_rounded_rect(buf, size, input_rect, 6.0, [0x1c, 0x1d, 0x18, 0xff]);
    stroke_rounded_rect(buf, size, input_rect, 6.0, 1.0, [0x4c, 0x4b, 0x40, 0xff]);
    fill_rounded_rect(
        buf,
        size,
        [pad + 15, pad + 20, 2, 24],
        1.0,
        [0xa6, 0xe2, 0x2e, 0xd0],
    );
    draw_text(buf, size, ">", pad + 25, pad + 24, 2, [0xa6, 0xe2, 0x2e, 0xff]);

    let query_txt: String = spot.query.chars().take(42).collect();
    let display_query = if query_txt.is_empty() {
        "Type to search apps, windows, or math..."
    } else {
        query_txt.as_str()
    };
    let q_color = if query_txt.is_empty() {
        [0x74, 0x70, 0x5d, 0xff]
    } else {
        [0xf8, 0xf8, 0xf2, 0xff]
    };
    draw_text(
        buf,
        size,
        display_query,
        pad + 46,
        if query_txt.is_empty() { pad + 28 } else { pad + 24 },
        if query_txt.is_empty() { 1 } else { 2 },
        q_color,
    );
    if !query_txt.is_empty() {
        let caret_x = pad + 46 + (query_txt.chars().count() as i32 * 12).min(w - 96);
        fill_rounded_rect(buf, size, [caret_x, pad + 22, 2, 18], 1.0, [0x66, 0xd9, 0xef, 0xd8]);
    }

    // Subtle hairline separator under search input
    fill_rect(buf, size, [pad + 14, pad + 56, w - 28, 1], [0x38, 0x37, 0x2e, 0xd0]);

    let max_rows = 6;
    let start_idx = spot.selected_index.saturating_sub(max_rows - 1);
    let visible_sel_row = (anim.spotlight_sel.sample(now, scale) - start_idx as f32)
        .clamp(0.0, (max_rows - 1) as f32);
    if !spot.candidates.is_empty() {
        let glide_y = pad + 64 + (visible_sel_row * 40.0).round() as i32;
        fill_rounded_rect(buf, size, [pad + 14, glide_y, w - 28, 34], 6.0, [0x37, 0x36, 0x2d, 0xff]);
        fill_rounded_rect(buf, size, [pad + 15, glide_y + 5, 3, 24], 1.5, [0x66, 0xd9, 0xef, 0xff]);
    }

    for (row, candidate) in spot
        .candidates
        .iter()
        .skip(start_idx)
        .take(max_rows)
        .enumerate()
    {
        let idx = start_idx + row;
        let ry = pad + 64 + row as i32 * 40;
        let selected = idx == spot.selected_index;
        let hov = anim.hover_amount(HoverTarget::SpotlightItem(idx), now, scale);
        if !selected && hov > 0.02 {
            fill_rounded_rect(
                buf,
                size,
                [pad + 14, ry, w - 28, 34],
                6.0,
                [0x31, 0x30, 0x28, (hov * 180.0) as u8],
            );
        }
        let name: String = candidate.name.chars().take(42).collect();
        draw_text(
            buf,
            size,
            &name,
            pad + 26,
            ry + 6,
            1,
            if selected {
                [0x66, 0xd9, 0xef, 0xff]
            } else {
                lerp_rgba([0xe8, 0xe8, 0xe0, 0xff], [0xff, 0xff, 0xf8, 0xff], hov)
            },
        );
        if let Some(ref desc) = candidate.description {
            let d: String = desc.chars().take(58).collect();
            draw_text(buf, size, &d, pad + 26, ry + 19, 1, [0x9c, 0x99, 0x88, 0xff]);
        }
        let badge = match candidate.kind.as_str() {
            "window" => "WIN",
            "calculator" => "CALC",
            _ => "APP",
        };
        let badge_w = badge.len() as i32 * 6 + 10;
        let bx = pad + w - 22 - badge_w;
        fill_rounded_rect(buf, size, [bx, ry + 9, badge_w, 15], 4.0, [0x2a, 0x2b, 0x24, 0xd0]);
        draw_text(
            buf,
            size,
            badge,
            bx + 5,
            ry + 13,
            1,
            if selected {
                [0xa6, 0xe2, 0x2e, 0xe0]
            } else {
                [0x74, 0x70, 0x5d, 0xff]
            },
        );
    }
}

fn rasterize_radial(
    buf: &mut [u8],
    bw: i32,
    bh: i32,
    pad: i32,
    radial: &crate::ui::radial::RadialMenuState,
) {
    let size = (bw as u32, bh as u32);
    let w = bw - pad * 2;
    let h = bh - pad * 2;
    let cx = bw as f32 * 0.5;
    let cy = bh as f32 * 0.5;
    let disc_r = (w.min(h) as f32 * 0.5 - 4.0).max(40.0);

    // True circular translucent disc with subtle outer ring
    fill_circle_aa(buf, size, cx, cy + 2.0, disc_r + 3.0, [0, 0, 0, 48]);
    fill_circle_aa(buf, size, cx, cy, disc_r, [0x24, 0x25, 0x1f, 0xee]);
    stroke_circle_aa(buf, size, cx, cy, disc_r, 1.5, [0x50, 0x4f, 0x43, 0xf0]);
    stroke_circle_aa(buf, size, cx, cy, disc_r * 0.34, 1.0, [0x3d, 0x3c, 0x32, 0xb0]);
    fill_circle_aa(buf, size, cx, cy, 4.0, [0xfd, 0x97, 0x1f, 0xd0]);

    let ring_r = (w.min(h) as f64) * 0.34;
    for (idx, label) in radial.slices.iter().enumerate() {
        let angle = (idx as f64) * (std::f64::consts::PI / 4.0);
        let sx = cx as i32 + (angle.cos() * ring_r).round() as i32 - 38;
        let sy = cy as i32 + (angle.sin() * ring_r).round() as i32 - 12;
        let selected = radial.selected_slice == Some(idx as u32);
        let bg = if selected {
            [0x66, 0xd9, 0xef, 0xff]
        } else {
            [0x34, 0x35, 0x2c, 0xf0]
        };
        let fg = if selected {
            [0x1a, 0x1b, 0x16, 0xff]
        } else {
            [0xf8, 0xf8, 0xf2, 0xff]
        };
        fill_rounded_rect(buf, size, [sx, sy, 76, 24], 6.0, bg);
        if !selected {
            stroke_rounded_rect(buf, size, [sx, sy, 76, 24], 6.0, 1.0, [0x4c, 0x4b, 0x40, 0xc0]);
        }
        let tw = label.chars().count() as i32 * 6;
        draw_text(buf, size, label, sx + ((76 - tw) / 2).max(4), sy + 8, 1, fg);
    }
}

fn rasterize_osk(
    buf: &mut [u8],
    bw: i32,
    bh: i32,
    pad: i32,
    osk: &crate::ui::osk::OskState,
) {
    let size = (bw as u32, bh as u32);
    let w = bw - pad * 2;
    let h = bh - pad * 2;
    let panel_rect = [pad, pad, w, h];
    draw_soft_shadow(buf, size, panel_rect, 10.0, pad, 56);
    fill_rounded_rect(buf, size, panel_rect, 10.0, [0x24, 0x25, 0x1f, 0xf4]);
    stroke_rounded_rect(buf, size, panel_rect, 10.0, 1.0, [0x50, 0x4f, 0x43, 0xf0]);
    draw_top_specular(buf, size, panel_rect, 10.0, 22);

    let rows = osk.keys.len().max(1) as i32;
    let row_h = (h - 20) / rows;
    for (r_idx, row) in osk.keys.iter().enumerate() {
        let cols = row.len().max(1) as i32;
        let col_w = (w - 20) / cols;
        for (c_idx, label) in row.iter().enumerate() {
            let kx = pad + 10 + c_idx as i32 * col_w + 3;
            let ky = pad + 10 + r_idx as i32 * row_h + 3;
            let kw = (col_w - 6).max(16);
            let kh = (row_h - 6).max(16);
            let selected = osk.selected_key == [r_idx, c_idx];
            let bg = if selected {
                [0xae, 0x81, 0xff, 0xff]
            } else {
                [0x34, 0x35, 0x2c, 0xff]
            };
            let fg = if selected {
                [0x1a, 0x1b, 0x16, 0xff]
            } else {
                [0xf8, 0xf8, 0xf2, 0xff]
            };
            fill_rounded_rect(buf, size, [kx, ky, kw, kh], 5.0, bg);
            stroke_rounded_rect(
                buf,
                size,
                [kx, ky, kw, kh],
                5.0,
                1.0,
                if selected {
                    [0xc8, 0xa8, 0xff, 0xff]
                } else {
                    [0x49, 0x48, 0x3e, 0xd0]
                },
            );
            let lw = label.chars().count() as i32 * 6;
            draw_text(
                buf,
                size,
                label,
                kx + ((kw - lw) / 2).max(4),
                ky + (kh - 7) / 2,
                1,
                fg,
            );
        }
    }
}

fn draw_text(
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

fn rasterize_sysmenu(
    buf: &mut [u8],
    bw: i32,
    bh: i32,
    pad: i32,
    state: &crate::ShellState,
    now: std::time::Instant,
) {
    let size = (bw as u32, bh as u32);
    let [_, _, w, h] = state.sysmenu.geometry;
    let scale = state.anim_scale();
    let anim = &state.ui_anim;

    let panel_rect = [pad, pad, w, h];
    draw_soft_shadow(buf, size, panel_rect, 10.0, pad, 62);
    fill_rounded_rect(buf, size, panel_rect, 10.0, [0x24, 0x25, 0x1f, 0xf8]);
    stroke_rounded_rect(buf, size, panel_rect, 10.0, 1.0, [0x50, 0x4f, 0x43, 0xf0]);
    draw_top_specular(buf, size, panel_rect, 10.0, 24);

    // Clean header with hairline rule
    draw_text(
        buf,
        size,
        "twm SYSTEM",
        pad + 16,
        pad + 14,
        2,
        [0xa6, 0xe2, 0x2e, 0xff],
    );
    let badge = format!(
        "{} {}%{}",
        state.layout.to_ascii_uppercase(),
        state.battery.percent,
        if state.power_mode == "game" { " GAME" } else { "" }
    );
    let badge_w = badge.chars().count() as i32 * 6 + 12;
    let badge_x = (pad + w - badge_w - 14).max(pad + 160);
    fill_rounded_rect(buf, size, [badge_x, pad + 12, badge_w, 17], 4.5, [0x23, 0x35, 0x39, 0xff]);
    draw_text(
        buf,
        size,
        &badge,
        badge_x + 6,
        pad + 17,
        1,
        [0x66, 0xd9, 0xef, 0xff],
    );
    fill_rect(buf, size, [pad + 14, pad + 39, w - 28, 1], [0x38, 0x37, 0x2e, 0xd0]);

    let hdr_h = crate::ui::sysmenu::SysMenuState::header_height();
    let row_h = crate::ui::sysmenu::SysMenuState::row_height();
    let footer_h = crate::ui::sysmenu::SysMenuState::footer_height();

    // Smoothly gliding selection highlight
    let sel_row_f = anim.sysmenu_sel.sample(now, scale);
    let glide_ry = pad + hdr_h + (sel_row_f * row_h as f32).round() as i32;
    if glide_ry + row_h <= pad + h - footer_h {
        fill_rounded_rect(
            buf,
            size,
            [pad + 12, glide_ry + 2, w - 24, row_h - 4],
            6.0,
            [0x37, 0x36, 0x2d, 0xff],
        );
        fill_rounded_rect(
            buf,
            size,
            [pad + 13, glide_ry + 7, 3, row_h - 14],
            1.5,
            [0x66, 0xd9, 0xef, 0xff],
        );
    }

    for (idx, item) in state.sysmenu.items.iter().enumerate() {
        let ry = pad + hdr_h + idx as i32 * row_h;
        if ry + row_h > pad + h - footer_h {
            break;
        }
        let selected = idx == state.sysmenu.selected_index;
        let hov = anim.hover_amount(HoverTarget::SysMenuItem(idx), now, scale);
        if !selected && hov > 0.02 {
            fill_rounded_rect(
                buf,
                size,
                [pad + 12, ry + 2, w - 24, row_h - 4],
                6.0,
                [0x31, 0x30, 0x28, (hov * 180.0) as u8],
            );
        }
        let fg = if selected {
            [0x66, 0xd9, 0xef, 0xff]
        } else {
            lerp_rgba([0xf0, 0xf0, 0xe8, 0xff], [0xff, 0xff, 0xf8, 0xff], hov)
        };
        let num = format!("{:>2}.", idx + 1);
        draw_text(buf, size, &num, pad + 20, ry + 13, 1, [0x74, 0x70, 0x5d, 0xff]);
        draw_text(buf, size, &item.label, pad + 44, ry + 13, 1, fg);
        let hint_len = item.hint.chars().count() as i32 * 6;
        let hint_x = (pad + w - hint_len - 20).max(pad + 200);
        draw_text(
            buf,
            size,
            &item.hint,
            hint_x,
            ry + 13,
            1,
            if selected {
                [0xe6, 0xdb, 0x74, 0xff]
            } else {
                [0x8f, 0x89, 0x62, 0xff]
            },
        );
    }

    fill_rect(buf, size, [pad + 14, pad + h - 27, w - 28, 1], [0x38, 0x37, 0x2e, 0xd0]);
    draw_text(
        buf,
        size,
        "[j/k] Move   [Enter] Run   [Esc] Close",
        pad + 18,
        pad + h - 18,
        1,
        [0x7c, 0x78, 0x64, 0xff],
    );
}

fn glyph(character: char) -> [u8; 7] {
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

fn blit_premul(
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

/// Render the complete scene graph to an RGBA pixel buffer (for headless screenshots).
pub fn render_frame(state: &crate::ShellState, width: u32, height: u32) -> Vec<u8> {
    let mut buffer = vec![0u8; (width * height * 4) as usize];
    let size = (width, height);
    let now = std::time::Instant::now();

    fill_rect(
        &mut buffer,
        size,
        [0, 0, width as i32, height as i32],
        [0x28, 0x29, 0x23, 0xff],
    );

    for w in &state.windows {
        if crate::wm::is_entry_visible(w, state.active_tags) {
            let [wx, wy, ww, wh] = w.geometry;
            fill_rect(
                &mut buffer,
                size,
                [wx, wy, ww, wh],
                [0x1e, 0x1f, 0x1a, 0xff],
            );

            let border_color = if w.focused {
                [0x66, 0xd9, 0xef, 0xff]
            } else {
                [0x49, 0x48, 0x3e, 0xff]
            };
            draw_border(
                &mut buffer,
                size,
                [wx, wy, ww, wh],
                state.runtime_config.border_width as i32,
                border_color,
            );
        }
    }

    if state.bar.visible {
        let [_, _, bw, bh] = state.bar.geometry;
        let focused_title = state
            .windows
            .iter()
            .find(|w| w.id == state.focused_id)
            .map(|w| w.title.as_str())
            .unwrap_or("");
        rasterize_bar(
            &mut buffer,
            bw.min(width as i32),
            bh.min(height as i32),
            state,
            focused_title,
            now,
        );
    }

    let visible_windows_count = state
        .windows
        .iter()
        .filter(|w| crate::wm::is_entry_visible(w, state.active_tags))
        .count();

    if state.dock.is_visible(visible_windows_count) {
        let [dx, dy, dw, dh] = state.dock.geometry;
        let bw = dw + SHADOW_PAD * 2;
        let bh = dh + SHADOW_PAD * 2;
        let mut sub = vec![0u8; (bw * bh * 4) as usize];
        rasterize_dock(&mut sub, bw, bh, SHADOW_PAD, state, now);
        blit_premul(&mut buffer, size, &sub, bw, bh, dx - SHADOW_PAD, dy - SHADOW_PAD);
    }

    if state.spotlight.visible {
        let [sx, sy, sw, sh] = state.spotlight.geometry;
        let bw = sw + SHADOW_PAD * 2;
        let bh = sh + SHADOW_PAD * 2;
        let mut sub = vec![0u8; (bw * bh * 4) as usize];
        rasterize_spotlight(&mut sub, bw, bh, SHADOW_PAD, state, now);
        blit_premul(&mut buffer, size, &sub, bw, bh, sx - SHADOW_PAD, sy - SHADOW_PAD);
    }

    if state.sysmenu.visible {
        let [mx, my, mw, mh] = state.sysmenu.geometry;
        let bw = mw + SHADOW_PAD * 2;
        let bh = mh + SHADOW_PAD * 2;
        let mut sub = vec![0u8; (bw * bh * 4) as usize];
        rasterize_sysmenu(&mut sub, bw, bh, SHADOW_PAD, state, now);
        blit_premul(&mut buffer, size, &sub, bw, bh, mx - SHADOW_PAD, my - SHADOW_PAD);
    }

    if state.battery.perimeter_border.active {
        let thickness = state.battery.perimeter_border.thickness_px as i32;
        let red = [0xf9, 0x26, 0x72, 0xff];
        draw_border(
            &mut buffer,
            size,
            [0, 0, width as i32, height as i32],
            thickness,
            red,
        );
    }

    if state.radial_menu.visible {
        let [cx, cy] = state.radial_menu.center;
        let r = (state.radial_menu.radius as i32).max(60);
        let bw = r * 2 + SHADOW_PAD * 2;
        let bh = r * 2 + SHADOW_PAD * 2;
        let mut sub = vec![0u8; (bw * bh * 4) as usize];
        rasterize_radial(&mut sub, bw, bh, SHADOW_PAD, &state.radial_menu);
        blit_premul(
            &mut buffer,
            size,
            &sub,
            bw,
            bh,
            cx - r - SHADOW_PAD,
            cy - r - SHADOW_PAD,
        );
    }

    if state.osk.visible {
        let [ox, oy, ow, oh] = state.osk.geometry;
        let bw = ow + SHADOW_PAD * 2;
        let bh = oh + SHADOW_PAD * 2;
        let mut sub = vec![0u8; (bw * bh * 4) as usize];
        rasterize_osk(&mut sub, bw, bh, SHADOW_PAD, &state.osk);
        blit_premul(&mut buffer, size, &sub, bw, bh, ox - SHADOW_PAD, oy - SHADOW_PAD);
    }

    buffer
}

/// Capture screenshot to PNG file.
pub fn capture_screenshot(state: &crate::ShellState, output_path: &Path) -> Result<()> {
    let width = state.output_size[0].max(1) as u32;
    let height = state.output_size[1].max(1) as u32;
    let buffer = render_frame(state, width, height);

    if let Some(parent) = output_path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("creating directory {}", parent.display()))?;
    }

    write_png_rgba(width, height, &buffer, output_path)
}

fn fill_rect(buffer: &mut [u8], screen_size: (u32, u32), rect: [i32; 4], color: [u8; 4]) {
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

fn draw_border(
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

/// Encode raw RGBA pixels into standard PNG format.
pub fn write_png_rgba(width: u32, height: u32, rgba_data: &[u8], path: &Path) -> Result<()> {
    let mut file = File::create(path).with_context(|| format!("creating {}", path.display()))?;

    file.write_all(&[137, 80, 78, 71, 13, 10, 26, 10])?;

    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.push(8);
    ihdr.push(6);
    ihdr.push(0);
    ihdr.push(0);
    ihdr.push(0);
    write_chunk(&mut file, b"IHDR", &ihdr)?;

    let w_bytes = (width * 4) as usize;
    let mut raw_data = Vec::with_capacity((height as usize) * (1 + w_bytes));
    for y in 0..height as usize {
        raw_data.push(0);
        let row_start = y * w_bytes;
        raw_data.extend_from_slice(&rgba_data[row_start..row_start + w_bytes]);
    }

    let mut zlib_stream = Vec::new();
    zlib_stream.push(0x78);
    zlib_stream.push(0x01);

    let mut offset = 0;
    while offset < raw_data.len() {
        let chunk_size = (raw_data.len() - offset).min(65535);
        let is_final = (offset + chunk_size) == raw_data.len();
        zlib_stream.push(if is_final { 0x01 } else { 0x00 });
        let len = chunk_size as u16;
        let nlen = !len;
        zlib_stream.extend_from_slice(&len.to_le_bytes());
        zlib_stream.extend_from_slice(&nlen.to_le_bytes());
        zlib_stream.extend_from_slice(&raw_data[offset..offset + chunk_size]);
        offset += chunk_size;
    }

    let adler = adler32(&raw_data);
    zlib_stream.extend_from_slice(&adler.to_be_bytes());
    write_chunk(&mut file, b"IDAT", &zlib_stream)?;

    write_chunk(&mut file, b"IEND", &[])?;
    file.flush()?;

    Ok(())
}

fn write_chunk(file: &mut File, chunk_type: &[u8; 4], data: &[u8]) -> Result<()> {
    let len = data.len() as u32;
    file.write_all(&len.to_be_bytes())?;
    file.write_all(chunk_type)?;
    file.write_all(data)?;

    let mut crc = crc32_init();
    crc = crc32_update(crc, chunk_type);
    crc = crc32_update(crc, data);
    let crc_val = crc32_finalize(crc);
    file.write_all(&crc_val.to_be_bytes())?;
    Ok(())
}

fn adler32(data: &[u8]) -> u32 {
    let mut s1 = 1u32;
    let mut s2 = 0u32;
    for &b in data {
        s1 = (s1 + b as u32) % 65521;
        s2 = (s2 + s1) % 65521;
    }
    (s2 << 16) | s1
}

fn crc32_init() -> u32 {
    0xffff_ffff
}

fn crc32_update(mut crc: u32, data: &[u8]) -> u32 {
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            if crc & 1 != 0 {
                crc = (crc >> 1) ^ 0xedb8_8320;
            } else {
                crc >>= 1;
            }
        }
    }
    crc
}

fn crc32_finalize(crc: u32) -> u32 {
    !crc
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_png_encoder_produces_valid_png() {
        let tmp = tempfile::NamedTempFile::new().unwrap();
        let rgba = vec![
            255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255,
        ];
        write_png_rgba(2, 2, &rgba, tmp.path()).unwrap();

        let bytes = std::fs::read(tmp.path()).unwrap();
        assert_eq!(&bytes[..8], &[137, 80, 78, 71, 13, 10, 26, 10]);
        assert_eq!(&bytes[12..16], b"IHDR");
        let w = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
        let h = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
        assert_eq!(w, 2);
        assert_eq!(h, 2);
    }
}
