//! Cached GPU UI Surface Rasterization & Headless Screenshot Capture (`twm-shell/src/ui/render/`)
//!
//! Renders internal compositor UI (status bar, dock, Spotlight HUD, radial menu,
//! OSK, and battery perimeter alert) into cached `MemoryRenderBuffer` textures
//! only when state changes, emitting 1 GPU element per component instead of
//! hundreds of per-frame solid rectangles.

pub mod overlays;
pub mod png;
pub mod png_decode;
pub mod primitives;

pub use png::{capture_screenshot, write_png_rgba};
pub use png_decode::{decode_png_rgba, downsample_rgba_premul};

use overlays::*;
use primitives::*;
use smithay::backend::renderer::{
        element::{
            solid::{SolidColorBuffer, SolidColorRenderElement},
            Kind,
        },
        gles::GlesRenderer,
        Color32F,
    };

use crate::wayland::drm::SurfaceElement;

const SHADOW_PAD: i32 = 6;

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

#[inline]
fn hash_panel_key(w: i32, h: i32) -> u64 {
    let key = hash_i32(0xcbf29ce484222325, w);
    hash_i32(key, h)
}

#[allow(clippy::too_many_arguments)]
fn push_animated_overlay<F>(
    elements: &mut Vec<SurfaceElement>,
    renderer: &mut GlesRenderer,
    slot: &mut Option<CachedSurface>,
    visible: bool,
    rect: [i32; 4],
    key: u64,
    alpha: f32,
    dy: i32,
    rasterize: F,
) where
    F: FnOnce(&mut [u8], i32, i32),
{
    let [x, y, w, h] = rect;
    if visible {
        let bw = w + SHADOW_PAD * 2;
        let bh = h + SHADOW_PAD * 2;
        let surface = slot.get_or_insert_with(|| CachedSurface::new(bw, bh));
        surface.update_if_dirty(key, bw, bh, rasterize);
    }
    if let Some(surface) = slot.as_ref() {
        if let Some(el) = surface.element(renderer, x - SHADOW_PAD, y - SHADOW_PAD + dy, alpha) {
            elements.push(el);
        }
    }
}

#[inline]
fn push_cached_overlay<F>(
    elements: &mut Vec<SurfaceElement>,
    renderer: &mut GlesRenderer,
    slot: &mut Option<CachedSurface>,
    rect: [i32; 4],
    key: u64,
    rasterize: F,
) where
    F: FnOnce(&mut [u8], i32, i32),
{
    push_animated_overlay(elements, renderer, slot, true, rect, key, 1.0, 0, rasterize);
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
            let key = if state.spotlight.visible {
                let sel_y_q = (anim.spotlight_sel.sample(now, scale) * 40.0).round() as i32;
                let mut key = hash_panel_key(sw, sh);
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
                key
            } else {
                0
            };
            push_animated_overlay(
                &mut elements,
                renderer,
                &mut caches.spotlight,
                state.spotlight.visible,
                [sx, sy, sw, sh],
                key,
                alpha,
                dy,
                |buf, w, h| rasterize_spotlight(buf, w, h, SHADOW_PAD, state, now),
            );
        }

        if anim.radial.should_draw(now, scale) {
            let r = (state.radial_menu.radius as i32).max(60);
            let rw = r * 2;
            let rh = r * 2;
            let rx = state.radial_menu.center[0] - r;
            let ry = state.radial_menu.center[1] - r;
            let alpha = anim.radial.alpha(now, scale);
            let dy = settle_offset_y(state.radial_menu.visible, alpha, 5.0);
            let key = if state.radial_menu.visible {
                let key = hash_i32(0xcbf29ce484222325, rw);
                hash_u32(key, state.radial_menu.selected_slice.unwrap_or(999))
            } else {
                0
            };
            push_animated_overlay(
                &mut elements,
                renderer,
                &mut caches.radial,
                state.radial_menu.visible,
                [rx, ry, rw, rh],
                key,
                alpha,
                dy,
                |buf, w, h| rasterize_radial(buf, w, h, SHADOW_PAD, &state.radial_menu),
            );
        }

        if anim.osk.should_draw(now, scale) {
            let [_, _, ow, oh] = state.osk.geometry;
            let alpha = anim.osk.alpha(now, scale);
            let dy = settle_offset_y(state.osk.visible, alpha, 10.0);
            let key = if state.osk.visible {
                let mut key = hash_panel_key(ow, oh);
                key = hash_u32(key, state.osk.selected_key[0] as u32);
                hash_u32(key, state.osk.selected_key[1] as u32)
            } else {
                0
            };
            push_animated_overlay(
                &mut elements,
                renderer,
                &mut caches.osk,
                state.osk.visible,
                state.osk.geometry,
                key,
                alpha,
                dy,
                |buf, w, h| rasterize_osk(buf, w, h, SHADOW_PAD, &state.osk),
            );
        }

        if anim.sysmenu.should_draw(now, scale) {
            let [_, _, mw, mh] = state.sysmenu.geometry;
            let alpha = anim.sysmenu.alpha(now, scale);
            let dy = settle_offset_y(state.sysmenu.visible, alpha, 8.0);
            let key = if state.sysmenu.visible {
                let sel_y_q = (anim.sysmenu_sel.sample(now, scale)
                    * crate::ui::sysmenu::SysMenuState::row_height() as f32)
                    .round() as i32;
                let mut key = hash_panel_key(mw, mh);
                key = hash_u32(key, state.sysmenu.selected_index as u32);
                key = hash_u32(key, state.sysmenu.items.len() as u32);
                key = hash_u32(key, state.sysmenu.stack.len() as u32);
                key = hash_bytes(key, state.sysmenu.title.as_bytes());
                key = hash_bytes(key, state.sysmenu.query.as_bytes());
                key = hash_i32(key, sel_y_q);
                key = hash_u64(key, anim.interactive_cache_token(now, scale));
                key = hash_u32(key, state.active_tags);
                key = hash_bytes(key, state.layout.as_bytes());
                key = hash_bytes(key, state.power_mode.as_bytes());
                key = hash_u32(key, state.battery.percent);
                hash_u32(key, state.bar.visible as u32)
            } else {
                0
            };
            push_animated_overlay(
                &mut elements,
                renderer,
                &mut caches.sysmenu,
                state.sysmenu.visible,
                state.sysmenu.geometry,
                key,
                alpha,
                dy,
                |buf, w, h| rasterize_sysmenu(buf, w, h, SHADOW_PAD, state, now),
            );
        }

        if state.file_picker.visible {
            let [_, _, fw, fh] = state.file_picker.geometry;
            let mut key = hash_panel_key(fw, fh);
            key = hash_u32(key, state.file_picker.selected_index as u32);
            key = hash_u32(key, state.file_picker.save_mode as u32);
            key = hash_u32(key, state.file_picker.directory_mode as u32);
            key = hash_u32(key, state.file_picker.show_hidden as u32);
            key = hash_u32(key, state.file_picker.focus as u32);
            key = hash_bytes(key, state.file_picker.current_dir.as_bytes());
            key = hash_bytes(key, state.file_picker.query.as_bytes());
            key = hash_bytes(key, state.file_picker.filename.as_bytes());
            key = hash_bytes(key, state.file_picker.new_folder_name.as_bytes());
            key = hash_bytes(key, state.file_picker.new_folder_error.as_deref().unwrap_or("").as_bytes());
            push_cached_overlay(
                &mut elements,
                renderer,
                &mut caches.file_picker,
                state.file_picker.geometry,
                key,
                |buf, w, h| rasterize_file_picker(buf, w, h, SHADOW_PAD, &state.file_picker),
            );
        }

        if state.share_picker.visible {
            let [_, _, sw, sh] = state.share_picker.geometry;
            let mut key = hash_panel_key(sw, sh);
            key = hash_u32(key, state.share_picker.selected_index as u32);
            key = hash_u32(key, state.share_picker.targets.len() as u32);
            push_cached_overlay(
                &mut elements,
                renderer,
                &mut caches.share_picker,
                state.share_picker.geometry,
                key,
                |buf, w, h| rasterize_share_picker(buf, w, h, SHADOW_PAD, &state.share_picker),
            );
        }

        if state.night_light.visible {
            let [_, _, nw, nh] = state.night_light.geometry;
            let mut key = hash_panel_key(nw, nh);
            key = hash_u32(key, state.night_light.enabled as u32);
            key = hash_u32(key, state.night_light.kelvin);
            push_cached_overlay(
                &mut elements,
                renderer,
                &mut caches.night_light_popup,
                state.night_light.geometry,
                key,
                |buf, w, h| rasterize_night_light_popup(buf, w, h, SHADOW_PAD, &state.night_light),
            );
        }

        if state.network_popup.visible {
            let [_, _, nw, nh] = state.network_popup.geometry;
            let mut key = hash_panel_key(nw, nh);
            key = hash_u32(key, state.network_popup.wifi_enabled as u32);
            key = hash_u32(key, state.network_popup.refreshing as u32);
            key = hash_u32(key, state.network_popup.selected_index as u32);
            key = hash_u32(key, state.network_popup.networks.len() as u32);
            for n in state.network_popup.networks.iter().take(7) {
                key = hash_bytes(key, n.ssid.as_bytes());
                key = hash_u32(key, n.active as u32);
                key = hash_u32(key, n.signal);
                key = hash_u32(key, n.secured as u32);
            }
            push_cached_overlay(
                &mut elements,
                renderer,
                &mut caches.network_popup,
                state.network_popup.geometry,
                key,
                |buf, w, h| rasterize_network_popup(buf, w, h, SHADOW_PAD, &state.network_popup),
            );
        }

        if state.bt_popup.visible {
            let [_, _, bw_p, bh_p] = state.bt_popup.geometry;
            let mut key = hash_panel_key(bw_p, bh_p);
            key = hash_u32(key, state.bt_popup.powered as u32);
            key = hash_u32(key, state.bt_popup.refreshing as u32);
            key = hash_u32(key, state.bt_popup.devices.len() as u32);
            for d in state.bt_popup.devices.iter().take(7) {
                key = hash_bytes(key, d.mac.as_bytes());
                key = hash_bytes(key, d.name.as_bytes());
                key = hash_u32(key, d.connected as u32);
            }
            push_cached_overlay(
                &mut elements,
                renderer,
                &mut caches.bt_popup,
                state.bt_popup.geometry,
                key,
                |buf, w, h| rasterize_bt_popup(buf, w, h, SHADOW_PAD, &state.bt_popup),
            );
        }

        if state.sysmon.visible {
            let [_, _, sw, sh] = state.sysmon.geometry;
            let mut key = hash_panel_key(sw, sh);
            key = hash_u32(key, state.sysmon.cpu_percent as u32);
            key = hash_u32(key, state.sysmon.mem_percent as u32);
            key = hash_u32(key, state.sysmon.gpu_percent.map(|v| v as u32 + 1).unwrap_or(0));
            key = hash_u32(key, state.sysmon.sort_by as u32);
            key = hash_u32(key, state.sysmon.hovered_row.map(|v| v as u32 + 1).unwrap_or(0));
            for &v in &state.sysmon.cpu_history {
                key = hash_u32(key, v as u32);
            }
            for &v in &state.sysmon.mem_history {
                key = hash_u32(key, v as u32);
            }
            for &v in &state.sysmon.gpu_history {
                key = hash_u32(key, v.map(|x| x as u32 + 1).unwrap_or(0));
            }
            for p in state.sysmon.processes.iter().take(crate::ui::sysmon::MAX_PROCESS_ROWS) {
                key = hash_i32(key, p.pid);
                key = hash_u32(key, (p.cpu * 10.0) as u32);
                key = hash_u32(key, (p.mem * 10.0) as u32);
                key = hash_bytes(key, p.comm.as_bytes());
            }
            push_cached_overlay(
                &mut elements,
                renderer,
                &mut caches.sysmon_popup,
                state.sysmon.geometry,
                key,
                |buf, w, h| rasterize_sysmon_popup(buf, w, h, SHADOW_PAD, &state.sysmon),
            );
        }

        if state.emoji.visible {
            let [_, _, ew, eh] = state.emoji.geometry;
            let mut key = hash_panel_key(ew, eh);
            key = hash_u32(key, state.emoji.selected_index as u32);
            key = hash_bytes(key, state.emoji.query.as_bytes());
            push_cached_overlay(
                &mut elements,
                renderer,
                &mut caches.emoji,
                state.emoji.geometry,
                key,
                |buf, w, h| rasterize_emoji(buf, w, h, SHADOW_PAD, state),
            );
        }

        if state.clipboard.visible {
            let [_, _, cw, ch] = state.clipboard.geometry;
            let mut key = hash_panel_key(cw, ch);
            key = hash_u32(key, state.clipboard.delete_mode as u32);
            key = hash_u32(key, state.clipboard.selected_index as u32);
            key = hash_u32(key, state.clipboard.entries.len() as u32);
            key = hash_bytes(key, state.clipboard.query.as_bytes());
            if let Some(first) = state.clipboard.entries.first() {
                key = hash_u64(key, first.id);
            }
            push_cached_overlay(
                &mut elements,
                renderer,
                &mut caches.clipboard,
                state.clipboard.geometry,
                key,
                |buf, w, h| rasterize_clipboard(buf, w, h, SHADOW_PAD, state),
            );
        }

        if state.screenshot.active {
            let sw = state.screenshot.output_w.max(1);
            let sh = state.screenshot.output_h.max(1);
            let mut key = hash_panel_key(sw, sh);
            key = hash_u64(key, state.screenshot.capture_seq);
            key = hash_u32(key, state.screenshot.dragging as u32);
            if let Some([hx, hy, hw, hh]) = state.screenshot.active_highlight_rect() {
                key = hash_u32(key, hx as u32);
                key = hash_u32(key, hy as u32);
                key = hash_u32(key, hw as u32);
                key = hash_u32(key, hh as u32);
            }
            let surface = caches
                .screenshot
                .get_or_insert_with(|| CachedSurface::new(sw, sh));
            surface.update_if_dirty(key, sw, sh, |buf, w, h| {
                rasterize_screenshot_overlay(buf, w, h, state);
            });
            if let Some(elem) = surface.element(renderer, 0, 0, 1.0) {
                elements.push(elem);
            }
        }

        if state.volume_popup.visible {
            let [_, _, vw, vh] = state.volume_popup.geometry;
            let mut key = hash_panel_key(vw, vh);
            key = hash_u32(key, state.volume_popup.volume_pct);
            key = hash_u32(key, state.volume_popup.muted as u32);
            key = hash_u32(key, state.volume_popup.mic_muted as u32);
            key = hash_bytes(key, state.volume_popup.sink_name.as_bytes());
            for s in &state.volume_popup.sinks {
                key = hash_bytes(key, s.name.as_bytes());
                key = hash_u32(key, s.is_default as u32);
            }
            for a in &state.volume_popup.apps {
                key = hash_u32(key, a.id);
                key = hash_u32(key, a.volume_pct);
                key = hash_u32(key, a.muted as u32);
            }
            push_cached_overlay(
                &mut elements,
                renderer,
                &mut caches.volume_popup,
                state.volume_popup.geometry,
                key,
                |buf, w, h| rasterize_volume_popup(buf, w, h, SHADOW_PAD, &state.volume_popup),
            );
        }

        if state.brightness_popup.visible {
            let [_, _, bpw, bph] = state.brightness_popup.geometry;
            let mut key = hash_panel_key(bpw, bph);
            key = hash_u32(key, state.brightness_popup.brightness_pct);
            key = hash_bytes(key, state.brightness_popup.device_name.as_bytes());
            push_cached_overlay(
                &mut elements,
                renderer,
                &mut caches.brightness_popup,
                state.brightness_popup.geometry,
                key,
                |buf, w, h| rasterize_brightness_popup(buf, w, h, SHADOW_PAD, &state.brightness_popup),
            );
        }

        if state.battery_popup.visible {
            let [_, _, bpw, bph] = state.battery_popup.geometry;
            let mut key = hash_panel_key(bpw, bph);
            key = hash_u32(key, state.battery_popup.percent);
            key = hash_u32(key, state.battery_popup.charging as u32);
            key = hash_bytes(key, state.battery_popup.active_profile.as_bytes());
            push_cached_overlay(
                &mut elements,
                renderer,
                &mut caches.battery_popup,
                state.battery_popup.geometry,
                key,
                |buf, w, h| rasterize_battery_popup(buf, w, h, SHADOW_PAD, &state.battery_popup),
            );
        }

        if state.polkit_prompt.visible {
            let [_, _, pw, ph] = state.polkit_prompt.geometry;
            let mut key = hash_panel_key(pw, ph);
            key = hash_bytes(key, state.polkit_prompt.cookie.as_bytes());
            key = hash_bytes(key, state.polkit_prompt.message.as_bytes());
            key = hash_u32(key, state.polkit_prompt.password.chars().count() as u32);
            key = hash_u32(key, state.polkit_prompt.submitting as u32);
            if let Some(err) = &state.polkit_prompt.error {
                key = hash_bytes(key, err.as_bytes());
            }
            push_cached_overlay(
                &mut elements,
                renderer,
                &mut caches.polkit_prompt,
                state.polkit_prompt.geometry,
                key,
                |buf, w, h| rasterize_polkit_prompt(buf, w, h, SHADOW_PAD, &state.polkit_prompt),
            );
        }

        if state.clock_popup.visible {
            let [_, _, cw, ch] = state.clock_popup.geometry;
            let mut key = hash_panel_key(cw, ch);
            key = hash_i32(key, state.clock_popup.year);
            key = hash_u32(key, state.clock_popup.month);
            key = hash_u32(key, state.clock_popup.day);
            key = hash_u32(key, state.clock_popup.hour);
            key = hash_u32(key, state.clock_popup.min);
            key = hash_u32(key, state.clock_popup.sec);
            key = hash_i32(key, state.clock_popup.view_year);
            key = hash_u32(key, state.clock_popup.view_month);
            push_cached_overlay(
                &mut elements,
                renderer,
                &mut caches.clock_popup,
                state.clock_popup.geometry,
                key,
                |buf, w, h| rasterize_clock_popup(buf, w, h, SHADOW_PAD, &state.clock_popup),
            );
        }

        let visible_notifs = state.notifications.visible_items();
        if !visible_notifs.is_empty() {
            let min_x = visible_notifs
                .iter()
                .map(|n| n.geometry[0])
                .min()
                .unwrap_or(0);
            let min_y = visible_notifs
                .iter()
                .map(|n| n.geometry[1])
                .min()
                .unwrap_or(0);
            let max_y = visible_notifs
                .iter()
                .map(|n| n.geometry[1] + n.geometry[3])
                .max()
                .unwrap_or(min_y + 48);
            let nw = crate::ui::notifications::NOTIFICATION_WIDTH;
            let nh = (max_y - min_y).max(1);
            let mut key = hash_panel_key(nw, nh);
            for n in visible_notifs {
                key = hash_u32(key, n.id);
                key = hash_u32(key, n.urgency as u32);
                key = hash_i32(key, n.geometry[1]);
                key = hash_i32(key, n.geometry[3]);
                key = hash_bytes(key, n.app_name.as_bytes());
                key = hash_bytes(key, n.summary.as_bytes());
                key = hash_bytes(key, n.body.as_bytes());
            }
            push_cached_overlay(
                &mut elements,
                renderer,
                &mut caches.notifications,
                [min_x, min_y, nw, nh],
                key,
                |buf, w, h| rasterize_notifications(buf, w, h, SHADOW_PAD, min_y, visible_notifs),
            );
        }
        if state.lockscreen.locked {
            let mut key = 0xcbf29ce484222325u64;
            key = hash_i32(key, width);
            key = hash_i32(key, height);
            key = hash_u32(key, state.lockscreen.password.len() as u32);
            key = hash_u32(key, state.lockscreen.verifying as u32);
            key = hash_u32(key, state.lockscreen.failed_attempts);
            if let Some(ref err) = state.lockscreen.error {
                key = hash_bytes(key, err.as_bytes());
            }
            let surface = caches
                .lockscreen
                .get_or_insert_with(|| CachedSurface::new(width, height));
            surface.update_if_dirty(key, width, height, |buf, w, h| {
                rasterize_lockscreen(buf, w, h, state);
            });
            if let Some(el) = surface.element(renderer, 0, 0, 1.0) {
                elements.push(el);
            }
        }

        // Evict hidden overlay surfaces and closed-window border buffers to bound idle RAM.
        if !anim.spotlight.should_draw(now, scale) { caches.spotlight = None; }
        if !anim.radial.should_draw(now, scale) { caches.radial = None; }
        if !anim.osk.should_draw(now, scale) { caches.osk = None; }
        if !anim.sysmenu.should_draw(now, scale) { caches.sysmenu = None; }
        if !state.file_picker.visible { caches.file_picker = None; }
        if !state.share_picker.visible { caches.share_picker = None; }
        if !state.night_light.visible { caches.night_light_popup = None; }
        if !state.network_popup.visible { caches.network_popup = None; }
        if !state.bt_popup.visible { caches.bt_popup = None; }
        if !state.sysmon.visible { caches.sysmon_popup = None; }
        if !state.emoji.visible { caches.emoji = None; }
        if !state.clipboard.visible { caches.clipboard = None; }
        if !state.screenshot.active { caches.screenshot = None; }
        if !state.volume_popup.visible { caches.volume_popup = None; }
        if !state.brightness_popup.visible { caches.brightness_popup = None; }
        if !state.battery_popup.visible { caches.battery_popup = None; }
        if !state.polkit_prompt.visible { caches.polkit_prompt = None; }
        if !state.clock_popup.visible { caches.clock_popup = None; }
        if visible_notifs.is_empty() { caches.notifications = None; }
        if !state.lockscreen.locked { caches.lockscreen = None; }
        if caches.window_borders.len() > state.windows.len() {
            let live_ids: std::collections::HashSet<u32> =
                state.windows.iter().map(|w| w.id).collect();
            caches.window_borders.retain(|id, _| live_ids.contains(id));
        }
    });
    elements
}

static WALLPAPER_LOGO_PNG: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../assets/wallpaper-logo.png"
));

const WALLPAPER_BG_COLOR: [f32; 4] = [36.0 / 255.0, 37.0 / 255.0, 31.0 / 255.0, 1.0];
const WALLPAPER_LOGO_W: i32 = 649;
const WALLPAPER_LOGO_H: i32 = 551;
// Preserves the original 1920x1080 emblem placement (x=659, y=276).
const WALLPAPER_LOGO_OX: i32 = 23;
const WALLPAPER_LOGO_OY: i32 = 11;

thread_local! {
    static WALLPAPER_BG_BUF: std::cell::RefCell<Option<(SolidColorBuffer, (i32, i32))>> =
        const { std::cell::RefCell::new(None) };
}

/// Push the desktop wallpaper (solid GPU background quad + cached 649x551 logo).
///
/// The source image is 92.9% flat `#24251f`; separating the background color
/// and cropped 64 KB indexed PNG shrinks the binary by ~6 MB and cuts the
/// permanent wallpaper buffer from 8.3 MB (1920x1080) to 1.43 MB (649x551).
pub(crate) fn push_wallpaper_basic(
    elements: &mut Vec<SurfaceElement>,
    renderer: &mut GlesRenderer,
    width: i32,
    height: i32,
) {
    push_wallpaper_layers(elements, renderer, width, height, None, std::time::Instant::now());
}

pub(crate) fn push_wallpaper(
    elements: &mut Vec<SurfaceElement>,
    renderer: &mut GlesRenderer,
    state: &crate::ShellState,
    width: i32,
    height: i32,
    now: std::time::Instant,
) {
    push_wallpaper_layers(elements, renderer, width, height, Some(state), now);
}

fn push_wallpaper_layers(
    elements: &mut Vec<SurfaceElement>,
    renderer: &mut GlesRenderer,
    width: i32,
    height: i32,
    state: Option<&crate::ShellState>,
    now: std::time::Instant,
) {
    if width <= 0 || height <= 0 {
        return;
    }

    // Front-to-back order: Wordle / MPRIS / Type Sprint cards first (in front), then emblem, then solid background.
    let mut wordle_right_edge = 0i32;
    if let Some(st) = state {
        if st.wordle.should_draw(now) {
            let [wx, wy, ww, wh] = st.wordle.geometry;
            let rp = st.wordle.reveal_progress(now);
            let slide_in_x = ((1.0 - rp) * (wx + ww + 24) as f32).round() as i32;
            let draw_x = wx - slide_in_x;
            wordle_right_edge = (draw_x + ww).max(0);
            let slide_offset = st.wordle.slide_row_offset(now);
            let shake_x = st.wordle.shake_offset_x(now);
            let animating = st.wordle.is_animating(now);

            let wordle_el = UI_CACHES.with(|caches| {
                let mut caches = caches.borrow_mut();
                let bw = ww + SHADOW_PAD * 2;
                let bh = wh + SHADOW_PAD * 2;
                let mut key = 0xcbf29ce484222325u64;
                key = hash_i32(key, ww);
                key = hash_i32(key, wh);
                key = hash_u32(key, st.wordle.focused as u32);
                key = hash_u32(key, st.wordle.streak);
                key = hash_u32(key, st.wordle.best_streak);
                key = hash_u32(key, st.wordle.solved_total);
                key = hash_u32(key, st.wordle.status as u32);
                key = hash_bytes(key, st.wordle.current_input.as_bytes());
                if let Some(msg) = st.wordle.message.as_deref() {
                    key = hash_bytes(key, msg.as_bytes());
                }
                for row in &st.wordle.rows {
                    key = hash_bytes(key, row.word.as_bytes());
                    key = hash_u32(key, row.locked as u32);
                    for s in row.states {
                        key = hash_u32(key, s as u32);
                    }
                }
                if animating {
                    key = hash_i32(key, (slide_offset * 1000.0).round() as i32);
                    key = hash_i32(key, shake_x);
                }
                let surface = caches.wordle.get_or_insert_with(|| CachedSurface::new(bw, bh));
                surface.update_if_dirty(key, bw, bh, |buf, w, h| {
                    rasterize_wordle(buf, w, h, SHADOW_PAD, &st.wordle, slide_offset, shake_x);
                });
                surface.element(renderer, draw_x - SHADOW_PAD, wy - SHADOW_PAD, rp)
            });
            if let Some(el) = wordle_el {
                elements.push(el);
            }
        }

        if st.mpris_card.visible {
            let [mx, my, mw, mh] = st.mpris_card.geometry;
            let mpris_el = UI_CACHES.with(|caches| {
                let mut caches = caches.borrow_mut();
                let bw = mw + SHADOW_PAD * 2;
                let bh = mh + SHADOW_PAD * 2;
                let mut key = 0xcbf29ce484222325u64;
                key = hash_i32(key, mw);
                key = hash_i32(key, mh);
                key = hash_u32(key, st.mpris_card.active as u32);
                key = hash_u32(key, st.mpris_card.playing as u32);
                key = hash_bytes(key, st.mpris_card.title.as_bytes());
                key = hash_bytes(key, st.mpris_card.artist.as_bytes());
                key = hash_bytes(key, st.mpris_card.album.as_bytes());
                key = hash_u64(key, st.mpris_card.position_us as u64 / 1_000_000);
                key = hash_u64(key, st.mpris_card.length_us as u64 / 1_000_000);
                let surface = caches
                    .mpris_card
                    .get_or_insert_with(|| CachedSurface::new(bw, bh));
                surface.update_if_dirty(key, bw, bh, |buf, w, h| {
                    rasterize_mpris_card(buf, w, h, SHADOW_PAD, &st.mpris_card);
                });
                surface.element(renderer, mx - SHADOW_PAD, my - SHADOW_PAD, 1.0)
            });
            if let Some(el) = mpris_el {
                elements.push(el);
            }
        }

        if st.scratch_board.should_draw(now) {
            let [bx, by, bwidth, bheight] = st.scratch_board.geometry;
            let rp = st.scratch_board.reveal_progress(now);
            let slide_in_x = ((1.0 - rp) * (width - bx + 24) as f32).round() as i32;
            let draw_x = bx + slide_in_x;
            let sb_el = UI_CACHES.with(|caches| {
                let mut caches = caches.borrow_mut();
                let bw = bwidth + SHADOW_PAD * 2;
                let bh = bheight + SHADOW_PAD * 2;
                let mut key = 0xcbf29ce484222325u64;
                key = hash_i32(key, bwidth);
                key = hash_i32(key, bheight);
                key = hash_u32(key, st.scratch_board.focused as u32);
                key = hash_u32(key, st.scratch_board.tab as u32);
                key = hash_u32(key, st.scratch_board.tool as u32);
                key = hash_u32(key, st.scratch_board.color_idx as u32);
                key = hash_u32(key, st.scratch_board.cursor_row as u32);
                key = hash_u32(key, st.scratch_board.cursor_col as u32);
                key = hash_u64(key, st.scratch_board.sketch_version);
                for line in &st.scratch_board.lines {
                    key = hash_bytes(key, line.as_bytes());
                    key = hash_u32(key, 0xff);
                }
                let surface = caches
                    .scratch_board
                    .get_or_insert_with(|| CachedSurface::new(bw, bh));
                surface.update_if_dirty(key, bw, bh, |buf, w, h| {
                    rasterize_scratch_board(buf, w, h, SHADOW_PAD, &st.scratch_board);
                });
                surface.element(renderer, draw_x - SHADOW_PAD, by - SHADOW_PAD, rp)
            });
            if let Some(el) = sb_el {
                elements.push(el);
            }
        }

        if st.type_sprint.visible {
            let [sx, sy, sw, sh] = st.type_sprint.geometry;
            let wpm = st.type_sprint.live_wpm(now);
            let acc = st.type_sprint.live_acc();
            let secs_tenth = (st.type_sprint.elapsed_secs(now) * 10.0).round() as u32;
            let sprint_el = UI_CACHES.with(|caches| {
                let mut caches = caches.borrow_mut();
                let bw = sw + SHADOW_PAD * 2;
                let bh = sh + SHADOW_PAD * 2;
                let mut key = 0xcbf29ce484222325u64;
                key = hash_i32(key, sw);
                key = hash_i32(key, sh);
                key = hash_u32(key, st.type_sprint.focused as u32);
                key = hash_u32(key, st.type_sprint.status as u32);
                key = hash_u32(key, wpm);
                key = hash_u32(key, acc);
                key = hash_u32(key, secs_tenth);
                key = hash_bytes(key, st.type_sprint.prompt.as_bytes());
                key = hash_bytes(key, st.type_sprint.typed.as_bytes());
                let surface = caches
                    .type_sprint
                    .get_or_insert_with(|| CachedSurface::new(bw, bh));
                surface.update_if_dirty(key, bw, bh, |buf, w, h| {
                    rasterize_type_sprint(buf, w, h, SHADOW_PAD, &st.type_sprint, wpm, acc, secs_tenth);
                });
                surface.element(renderer, sx - SHADOW_PAD, sy - SHADOW_PAD, 1.0)
            });
            if let Some(el) = sprint_el {
                elements.push(el);
            }
        }
    }

    let logo_el = UI_CACHES.with(|caches| {
        let mut caches = caches.borrow_mut();
        let mut key = 0xcbf29ce484222325u64;
        key = hash_i32(key, WALLPAPER_LOGO_W);
        key = hash_i32(key, WALLPAPER_LOGO_H);
        let surface = caches
            .wallpaper
            .get_or_insert_with(|| CachedSurface::new(WALLPAPER_LOGO_W, WALLPAPER_LOGO_H));
        surface.update_if_dirty(key, WALLPAPER_LOGO_W, WALLPAPER_LOGO_H, |buf, w, h| {
            if let Some((dw, dh, rgba)) = decode_png_rgba(WALLPAPER_LOGO_PNG) {
                let copy_len = rgba.len().min(buf.len());
                if dw as i32 == w && dh as i32 == h {
                    buf[..copy_len].copy_from_slice(&rgba[..copy_len]);
                }
            }
        });
        let base_lx = ((width - WALLPAPER_LOGO_W) / 2 + WALLPAPER_LOGO_OX).max(0);
        // Nudge logo right only if the Wordle card would otherwise crowd or overlap it.
        let min_lx = if wordle_right_edge > 0 {
            (wordle_right_edge + 36).min((width - WALLPAPER_LOGO_W).max(0))
        } else {
            0
        };
        let lx = base_lx.max(min_lx);
        let ly = ((height - WALLPAPER_LOGO_H) / 2 + WALLPAPER_LOGO_OY).max(0);
        surface.element(renderer, lx, ly, 1.0)
    });
    if let Some(el) = logo_el {
        elements.push(el);
    }

    WALLPAPER_BG_BUF.with(|cell| {
        let mut slot = cell.borrow_mut();
        let (buf, cached_size) = slot.get_or_insert_with(|| {
            (
                SolidColorBuffer::new((width, height), Color32F::from(WALLPAPER_BG_COLOR)),
                (width, height),
            )
        });
        if *cached_size != (width, height) {
            buf.resize((width, height));
            *cached_size = (width, height);
        }
        elements.push(SurfaceElement::Solid(SolidColorRenderElement::from_buffer(
            buf,
            (0, 0),
            1.0,
            1.0,
            Kind::Unspecified,
        )));
    });
}

fn rasterize_wordle(
    buffer: &mut [u8],
    bw: i32,
    bh: i32,
    pad: i32,
    wordle: &crate::ui::wordle::WordleState,
    slide_row_offset: f32,
    shake_x: i32,
) {
    use crate::ui::wordle::{
        TileState, HEADER_HEIGHT, KEYBOARD_TOP_GAP, MAX_ROWS, PAD_TOP, PAD_X, STATUS_HEIGHT,
        TILE_GAP, TILE_SIZE, WORD_LEN,
    };

    let size = (bw.max(1) as u32, bh.max(1) as u32);
    let card_w = (bw - pad * 2).max(1);
    let card_h = (bh - pad * 2).max(1);
    let card_rect = [pad, pad, card_w, card_h];

    draw_soft_shadow(buffer, size, card_rect, 14.0, 22, 10);
    let bg = [0x1c, 0x1d, 0x18, 0xf2];
    fill_rounded_rect(buffer, size, card_rect, 14.0, bg);
    let border_col = if wordle.focused {
        [0x50, 0xfa, 0x7b, 0xd8]
    } else {
        [0x44, 0x46, 0x3b, 0xc8]
    };
    stroke_rounded_rect(buffer, size, card_rect, 14.0, 1.5, border_col);

    // Header
    let hx = pad + PAD_X;
    let hy = pad + PAD_TOP;
    draw_text(buffer, size, "WORDLE", hx, hy + 2, 2, [0xf8, 0xf8, 0xf2, 0xff]);
    // Hard mode pill badge
    fill_rounded_rect(buffer, size, [hx + 78, hy + 3, 34, 14], 4.0, [0xff, 0x55, 0x55, 0x38]);
    stroke_rounded_rect(buffer, size, [hx + 78, hy + 3, 34, 14], 4.0, 1.0, [0xff, 0x55, 0x55, 0xaa]);
    draw_text(buffer, size, "HARD", hx + 83, hy + 6, 1, [0xff, 0x80, 0x80, 0xff]);
    let hint = if wordle.focused { "ESC HIDE" } else { "CLICK TO PLAY" };
    draw_text(buffer, size, hint, hx, hy + 22, 1, [0x92, 0x94, 0x84, 0xff]);

    let streak_txt = format!("STREAK {}", wordle.streak);
    let sw = (streak_txt.len() as i32) * 6 - 1;
    draw_text(
        buffer,
        size,
        &streak_txt,
        pad + card_w - PAD_X - sw,
        hy + 4,
        1,
        if wordle.streak > 0 {
            [0x50, 0xfa, 0x7b, 0xff]
        } else {
            [0xc8, 0xc9, 0xbd, 0xff]
        },
    );
    let best_txt = format!("BEST {}", wordle.best_streak);
    let bw_txt = (best_txt.len() as i32) * 6 - 1;
    draw_text(
        buffer,
        size,
        &best_txt,
        pad + card_w - PAD_X - bw_txt,
        hy + 18,
        1,
        [0x92, 0x94, 0x84, 0xff],
    );

    // 6x5 Grid
    let grid_x = pad + PAD_X;
    let grid_y = pad + PAD_TOP + HEADER_HEIGHT;
    let row_step = TILE_SIZE + TILE_GAP;

    // 1. Background empty slots
    for r in 0..MAX_ROWS {
        for c in 0..WORD_LEN {
            let tx = grid_x + c as i32 * row_step;
            let ty = grid_y + r as i32 * row_step;
            fill_rounded_rect(buffer, size, [tx, ty, TILE_SIZE, TILE_SIZE], 6.0, [0x22, 0x23, 0x1d, 0xff]);
            stroke_rounded_rect(buffer, size, [tx, ty, TILE_SIZE, TILE_SIZE], 6.0, 1.2, [0x3c, 0x3e, 0x34, 0xff]);
        }
    }

    // 2. Submitted rows (locked rows slide up on win transition)
    let is_sliding = slide_row_offset.abs() > 0.001;
    let slide_dy = (slide_row_offset * row_step as f32).round() as i32;
    for (r, row) in wordle.rows.iter().enumerate() {
        let dy = if row.locked && is_sliding { slide_dy } else { 0 };
        let ty = grid_y + r as i32 * row_step + dy;
        let bytes = row.word.as_bytes();
        // Subtle indicator bar on the left for locked carried-over rows
        if row.locked {
            fill_rounded_rect(
                buffer,
                size,
                [grid_x - 9, ty + 14, 3, TILE_SIZE - 28],
                1.5,
                [0x8b, 0xe9, 0xfd, 0xaa],
            );
        }
        for c in 0..WORD_LEN {
            let tx = grid_x + c as i32 * row_step;
            let (fill, stroke) = match row.states[c] {
                TileState::Correct => ([0x53, 0x8d, 0x4e, 0xff], [0x53, 0x8d, 0x4e, 0xff]),
                TileState::Present => ([0xb5, 0x9f, 0x3b, 0xff], [0xb5, 0x9f, 0x3b, 0xff]),
                TileState::Absent => ([0x3a, 0x3b, 0x35, 0xff], [0x3a, 0x3b, 0x35, 0xff]),
                TileState::Pending | TileState::Empty => ([0x24, 0x25, 0x1f, 0xff], [0x6e, 0x70, 0x62, 0xff]),
            };
            fill_rounded_rect(buffer, size, [tx, ty, TILE_SIZE, TILE_SIZE], 6.0, fill);
            if row.locked {
                stroke_rounded_rect(buffer, size, [tx, ty, TILE_SIZE, TILE_SIZE], 6.0, 1.0, [0xff, 0xff, 0xff, 0x28]);
            } else {
                stroke_rounded_rect(buffer, size, [tx, ty, TILE_SIZE, TILE_SIZE], 6.0, 1.0, stroke);
            }
            if let Some(&b) = bytes.get(c) {
                let ch = (b.to_ascii_uppercase() as char).to_string();
                draw_text(
                    buffer,
                    size,
                    &ch,
                    tx + (TILE_SIZE - 15) / 2,
                    ty + (TILE_SIZE - 21) / 2,
                    3,
                    [0xf8, 0xf8, 0xf2, 0xff],
                );
            }
        }
    }

    // 3. Active input row (shakes horizontally on invalid guess)
    let active_row = wordle.rows.len();
    if active_row < MAX_ROWS && wordle.status == crate::ui::wordle::WordleStatus::Playing {
        let ty = grid_y + active_row as i32 * row_step;
        let input_bytes = wordle.current_input.as_bytes();
        for c in 0..WORD_LEN {
            let tx = grid_x + c as i32 * row_step + shake_x;
            if let Some(&b) = input_bytes.get(c) {
                fill_rounded_rect(buffer, size, [tx, ty, TILE_SIZE, TILE_SIZE], 6.0, [0x2a, 0x2b, 0x24, 0xff]);
                stroke_rounded_rect(buffer, size, [tx, ty, TILE_SIZE, TILE_SIZE], 6.0, 1.6, [0x9a, 0x9c, 0x8d, 0xff]);
                let ch = (b.to_ascii_uppercase() as char).to_string();
                draw_text(
                    buffer,
                    size,
                    &ch,
                    tx + (TILE_SIZE - 15) / 2,
                    ty + (TILE_SIZE - 21) / 2,
                    3,
                    [0xf8, 0xf8, 0xf2, 0xff],
                );
            } else if wordle.focused && c == input_bytes.len() {
                stroke_rounded_rect(buffer, size, [tx, ty, TILE_SIZE, TILE_SIZE], 6.0, 1.5, [0x50, 0xfa, 0x7b, 0x99]);
            }
        }
    }

    // Status message line
    let status_y = grid_y + (MAX_ROWS as i32) * row_step - TILE_GAP + 10;
    let status_text = wordle.message.as_deref().unwrap_or(
        if wordle.rows.len() == crate::ui::wordle::CARRY_OVER_ROWS
            && wordle.rows.iter().all(|r| r.locked)
        {
            "CARRIED OVER - 4 LEFT"
        } else {
            ""
        },
    );
    if !status_text.is_empty() {
        let tw = (status_text.len() as i32) * 6 - 1;
        let sx = pad + (card_w - tw) / 2;
        let color = if status_text.starts_with("NICE") {
            [0x50, 0xfa, 0x7b, 0xff]
        } else if status_text.contains("NOT ") {
            [0xff, 0xb8, 0x6c, 0xff]
        } else if wordle.status == crate::ui::wordle::WordleStatus::Lost {
            [0xff, 0x55, 0x55, 0xff]
        } else {
            [0x8b, 0xe9, 0xfd, 0xdd]
        };
        draw_text(buffer, size, status_text, sx, status_y, 1, color);
    }

    // Compact QWERTY keyboard state hints
    let key_states = wordle.letter_states();
    let kb_y = status_y + STATUS_HEIGHT + KEYBOARD_TOP_GAP - 10;
    let key_w = 24;
    let key_h = 22;
    let key_gap = 3;
    let kb_rows = ["QWERTYUIOP", "ASDFGHJKL", "ZXCVBNM"];
    for (ri, krow) in kb_rows.iter().enumerate() {
        let row_w = krow.len() as i32 * key_w + (krow.len() as i32 - 1) * key_gap;
        let rx = pad + (card_w - row_w) / 2;
        let ry = kb_y + ri as i32 * (key_h + 4);
        for (ci, ch) in krow.chars().enumerate() {
            let kx = rx + ci as i32 * (key_w + key_gap);
            let idx = (ch.to_ascii_lowercase() as u8 - b'a') as usize;
            let kfill = match key_states[idx] {
                TileState::Correct => [0x53, 0x8d, 0x4e, 0xff],
                TileState::Present => [0xb5, 0x9f, 0x3b, 0xff],
                TileState::Absent => [0x2b, 0x2c, 0x26, 0xff],
                _ => [0x42, 0x44, 0x3a, 0xff],
            };
            let ktxt = if key_states[idx] == TileState::Absent {
                [0x6e, 0x70, 0x62, 0xff]
            } else {
                [0xf8, 0xf8, 0xf2, 0xff]
            };
            fill_rounded_rect(buffer, size, [kx, ry, key_w, key_h], 4.0, kfill);
            let s = ch.to_string();
            draw_text(buffer, size, &s, kx + (key_w - 5) / 2, ry + (key_h - 7) / 2, 1, ktxt);
        }
    }
}

fn truncate_ascii(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_string()
    } else if max_chars > 3 {
        let mut out: String = s.chars().take(max_chars - 2).collect();
        out.push_str("..");
        out
    } else {
        s.chars().take(max_chars).collect()
    }
}

fn rasterize_mpris_card(
    buffer: &mut [u8],
    bw: i32,
    bh: i32,
    pad: i32,
    mpris: &crate::ui::mpris_card::MprisTrackState,
) {
    let size = (bw.max(1) as u32, bh.max(1) as u32);
    let card_w = (bw - pad * 2).max(1);
    let card_h = (bh - pad * 2).max(1);
    let card_rect = [pad, pad, card_w, card_h];

    draw_soft_shadow(buffer, size, card_rect, 16.0, 20, 8);
    fill_rounded_rect(buffer, size, card_rect, 16.0, [0x1c, 0x1d, 0x18, 0xee]);
    let border = if mpris.playing {
        [0x8b, 0xe9, 0xfd, 0x70]
    } else {
        [0x44, 0x46, 0x3b, 0xc0]
    };
    stroke_rounded_rect(buffer, size, card_rect, 16.0, 1.2, border);

    // Left: tasteful vinyl emblem with accent ring when playing
    let disc_cx = (pad + 18 + 30) as f32;
    let disc_cy = (pad + card_h / 2) as f32;
    fill_circle_aa(buffer, size, disc_cx, disc_cy, 29.0, [0x14, 0x15, 0x11, 0xff]);
    stroke_circle_aa(
        buffer,
        size,
        disc_cx,
        disc_cy,
        28.5,
        if mpris.playing { 1.8 } else { 1.1 },
        if mpris.playing {
            [0x8b, 0xe9, 0xfd, 0xc8]
        } else {
            [0x48, 0x4a, 0x3f, 0xff]
        },
    );
    // Subtle vinyl grooves
    stroke_circle_aa(buffer, size, disc_cx, disc_cy, 21.0, 1.0, [0x33, 0x35, 0x2c, 0xff]);
    stroke_circle_aa(buffer, size, disc_cx, disc_cy, 15.0, 1.0, [0x2b, 0x2d, 0x25, 0xff]);
    // Center label disc
    fill_circle_aa(
        buffer,
        size,
        disc_cx,
        disc_cy,
        9.5,
        if mpris.playing {
            [0xbd, 0x93, 0xf9, 0xff]
        } else if mpris.active {
            [0x62, 0x72, 0xa4, 0xff]
        } else {
            [0x44, 0x46, 0x3b, 0xff]
        },
    );
    fill_circle_aa(buffer, size, disc_cx, disc_cy, 2.8, [0x14, 0x15, 0x11, 0xff]);

    // Center: title, artist/album, progress bar & timestamps
    let text_x = pad + 90;
    let text_max_w = (card_w - 90 - 144).max(80);
    let max_title_chars = (text_max_w / 12).max(10) as usize;
    let max_sub_chars = (text_max_w / 6).max(16) as usize;

    let title_str = if mpris.active && !mpris.title.is_empty() {
        truncate_ascii(&mpris.title.to_ascii_uppercase(), max_title_chars)
    } else if mpris.active {
        truncate_ascii(&mpris.player.to_ascii_uppercase(), max_title_chars)
    } else {
        "NO MEDIA PLAYING".to_string()
    };
    draw_text(
        buffer,
        size,
        &title_str,
        text_x,
        pad + 20,
        2,
        if mpris.active {
            [0xf8, 0xf8, 0xf2, 0xff]
        } else {
            [0x92, 0x94, 0x84, 0xff]
        },
    );

    let sub_raw = if mpris.active {
        match (!mpris.artist.is_empty(), !mpris.album.is_empty()) {
            (true, true) => format!("{} - {}", mpris.artist, mpris.album),
            (true, false) => mpris.artist.clone(),
            (false, true) => mpris.album.clone(),
            (false, false) => mpris.player.clone(),
        }
    } else {
        "PRESS PLAY OR OPEN A PLAYER".to_string()
    };
    let sub_str = truncate_ascii(&sub_raw.to_ascii_uppercase(), max_sub_chars);
    draw_text(buffer, size, &sub_str, text_x, pad + 42, 1, [0x9f, 0xa2, 0x93, 0xff]);

    // Progress bar + timestamps
    let bar_y = pad + 62;
    let bar_w = text_max_w;
    let bar_h = 5;
    fill_rounded_rect(buffer, size, [text_x, bar_y, bar_w, bar_h], 2.5, [0x35, 0x37, 0x2e, 0xff]);
    let prog = mpris.progress();
    if prog > 0.0 {
        let fw = ((bar_w as f32) * prog).round().max(4.0) as i32;
        fill_rounded_rect(
            buffer,
            size,
            [text_x, bar_y, fw.min(bar_w), bar_h],
            2.5,
            if mpris.playing {
                [0x8b, 0xe9, 0xfd, 0xff]
            } else {
                [0x6e, 0x72, 0x66, 0xff]
            },
        );
    }
    if mpris.active && mpris.length_us > 0 {
        let elapsed = crate::ui::mpris_card::MprisTrackState::format_time(mpris.position_us);
        let total = crate::ui::mpris_card::MprisTrackState::format_time(mpris.length_us);
        draw_text(buffer, size, &elapsed, text_x, bar_y + 10, 1, [0x82, 0x85, 0x77, 0xff]);
        let tw = (total.len() as i32) * 6 - 1;
        draw_text(buffer, size, &total, text_x + bar_w - tw, bar_y + 10, 1, [0x82, 0x85, 0x77, 0xff]);
    }

    // Right: Prev / Play-Pause / Next circular buttons
    let [gx, gy, _, _] = mpris.geometry;
    let [prev_r, play_r, next_r] = mpris.button_rects();
    let to_local = |r: [i32; 4]| [r[0] - gx + pad, r[1] - gy + pad, r[2], r[3]];
    let lp = to_local(prev_r);
    let lpl = to_local(play_r);
    let ln = to_local(next_r);

    // Prev button
    fill_rounded_rect(buffer, size, lp, 10.0, [0x2a, 0x2c, 0x24, 0xff]);
    let pcx = lp[0] + lp[2] / 2;
    let pcy = lp[1] + lp[3] / 2;
    draw_text(buffer, size, "<", pcx - 2, pcy - 3, 1, [0xd8, 0xd9, 0xce, 0xff]);

    // Play / Pause primary button
    let play_bg = if mpris.playing {
        [0x8b, 0xe9, 0xfd, 0x33]
    } else {
        [0x34, 0x37, 0x2d, 0xff]
    };
    let play_stroke = if mpris.playing {
        [0x8b, 0xe9, 0xfd, 0xbb]
    } else {
        [0x5c, 0x5f, 0x52, 0xff]
    };
    fill_rounded_rect(buffer, size, lpl, 12.0, play_bg);
    stroke_rounded_rect(buffer, size, lpl, 12.0, 1.2, play_stroke);
    let plcx = lpl[0] + lpl[2] / 2;
    let plcy = lpl[1] + lpl[3] / 2;
    if mpris.playing {
        // Two crisp pause bars
        fill_rounded_rect(buffer, size, [plcx - 5, plcy - 6, 3, 12], 1.0, [0xf8, 0xf8, 0xf2, 0xff]);
        fill_rounded_rect(buffer, size, [plcx + 2, plcy - 6, 3, 12], 1.0, [0xf8, 0xf8, 0xf2, 0xff]);
    } else {
        // Crisp play triangle drawn with horizontal spans
        for row in 0..11i32 {
            let half = 5 - (row - 5).abs();
            let w = (half * 2 + 1).max(1);
            fill_rect(buffer, size, [plcx - 3, plcy - 5 + row, w, 1], [0xf8, 0xf8, 0xf2, 0xff]);
        }
    }

    // Next button
    fill_rounded_rect(buffer, size, ln, 10.0, [0x2a, 0x2c, 0x24, 0xff]);
    let ncx = ln[0] + ln[2] / 2;
    let ncy = ln[1] + ln[3] / 2;
    draw_text(buffer, size, ">", ncx - 2, ncy - 3, 1, [0xd8, 0xd9, 0xce, 0xff]);
}

#[allow(clippy::too_many_arguments)]
fn rasterize_type_sprint(
    buffer: &mut [u8],
    bw: i32,
    bh: i32,
    pad: i32,
    sprint: &crate::ui::type_sprint::TypeSprintState,
    wpm: u32,
    acc: u32,
    secs_tenth: u32,
) {
    let size = (bw.max(1) as u32, bh.max(1) as u32);
    let card_w = (bw - pad * 2).max(1);
    let card_h = (bh - pad * 2).max(1);
    let card_rect = [pad, pad, card_w, card_h];

    draw_soft_shadow(buffer, size, card_rect, 14.0, 20, 8);
    fill_rounded_rect(buffer, size, card_rect, 14.0, [0x1c, 0x1d, 0x18, 0xee]);
    let border = if sprint.focused {
        [0x50, 0xfa, 0x7b, 0xc8]
    } else {
        [0x44, 0x46, 0x3b, 0xc0]
    };
    stroke_rounded_rect(buffer, size, card_rect, 14.0, 1.3, border);

    let hx = pad + 20;
    let hy = pad + 14;
    draw_text(buffer, size, "TYPE SPRINT", hx, hy, 1, [0xf8, 0xf8, 0xf2, 0xff]);

    let hint = if sprint.status == crate::ui::type_sprint::SprintStatus::Finished {
        "TAB / ENTER NEXT"
    } else if sprint.focused {
        "TAB NEW  ESC EXIT"
    } else {
        "DOWN / CLICK TO TYPE"
    };
    draw_text(buffer, size, hint, hx + 86, hy, 1, [0x82, 0x85, 0x77, 0xff]);

    let stats = format!(
        "{} WPM  {}%  {}.{}S",
        wpm,
        acc,
        secs_tenth / 10,
        secs_tenth % 10
    );
    let stw = (stats.len() as i32) * 6 - 1;
    let stats_col = if sprint.status == crate::ui::type_sprint::SprintStatus::Finished {
        [0x50, 0xfa, 0x7b, 0xff]
    } else {
        [0xc8, 0xc9, 0xbd, 0xff]
    };
    draw_text(buffer, size, &stats, pad + card_w - 20 - stw, hy, 1, stats_col);

    // Subtle divider line
    fill_rect(buffer, size, [pad + 20, pad + 30, card_w - 40, 1], [0x33, 0x35, 0x2c, 0xff]);

    // Prompt text wrapped neatly across up to 2 lines (scale=2 -> 12px advance per char)
    let avail_w = (card_w - 40).max(120);
    let scale = 2;
    let char_adv = 6 * scale;
    let max_cols = (avail_w / char_adv).max(20) as usize;
    let prompt_bytes = sprint.prompt.as_bytes();
    let typed_bytes = sprint.typed.as_bytes();

    // Word-wrap break point for line 1 -> line 2
    let split_idx = if prompt_bytes.len() <= max_cols {
        prompt_bytes.len()
    } else {
        let mut s = max_cols;
        while s > 0 && prompt_bytes[s] != b' ' {
            s -= 1;
        }
        if s == 0 { max_cols } else { s + 1 }
    };

    let lines = [(0usize, split_idx), (split_idx, prompt_bytes.len())];
    for (li, (start, end)) in lines.iter().enumerate() {
        if *start >= *end {
            continue;
        }
        let ly = pad + 42 + li as i32 * 26;
        for (col, idx) in (*start..*end).enumerate() {
            let cx = pad + 20 + col as i32 * char_adv;
            let expected = prompt_bytes[idx] as char;
            let is_cursor = sprint.focused
                && sprint.status != crate::ui::type_sprint::SprintStatus::Finished
                && idx == typed_bytes.len();
            if is_cursor {
                fill_rounded_rect(buffer, size, [cx - 1, ly - 2, 2, 18], 1.0, [0x50, 0xfa, 0x7b, 0xff]);
            }
            let (ch_to_draw, color) = if let Some(&tb) = typed_bytes.get(idx) {
                if tb == prompt_bytes[idx] {
                    (expected, [0x50, 0xfa, 0x7b, 0xff])
                } else {
                    fill_rect(buffer, size, [cx, ly + 15, 10, 2], [0xff, 0x55, 0x55, 0xff]);
                    (expected, [0xff, 0x55, 0x55, 0xff])
                }
            } else {
                (expected, [0x7c, 0x7f, 0x72, 0xff])
            };
            if ch_to_draw != ' ' {
                let s = ch_to_draw.to_ascii_uppercase().to_string();
                draw_text(buffer, size, &s, cx, ly, scale, color);
            }
        }
    }
}

fn rasterize_scratch_board(
    buffer: &mut [u8],
    bw: i32,
    bh: i32,
    pad: i32,
    sb: &crate::ui::scratch_board::ScratchBoardState,
) {
    use crate::ui::scratch_board::{BoardTab, CANVAS_H, CANVAS_PAD_X, CANVAS_TOP, CANVAS_W, PALETTE};

    let size = (bw.max(1) as u32, bh.max(1) as u32);
    let card_w = (bw - pad * 2).max(1);
    let card_h = (bh - pad * 2).max(1);
    let card_rect = [pad, pad, card_w, card_h];

    draw_soft_shadow(buffer, size, card_rect, 14.0, 22, 10);
    fill_rounded_rect(buffer, size, card_rect, 14.0, [0x1c, 0x1d, 0x18, 0xf2]);
    let border = if sb.focused {
        [0x8b, 0xe9, 0xfd, 0xd8]
    } else {
        [0x44, 0x46, 0x3b, 0xc8]
    };
    stroke_rounded_rect(buffer, size, card_rect, 14.0, 1.5, border);

    // Header tabs: NOTES | SKETCH
    let hx = pad + CANVAS_PAD_X;
    let hy = pad + 18;
    let notes_active = sb.tab == BoardTab::Notes;
    fill_rounded_rect(
        buffer,
        size,
        [hx, hy, 74, 26],
        6.0,
        if notes_active { [0x34, 0x37, 0x2c, 0xff] } else { [0x22, 0x23, 0x1d, 0xff] },
    );
    if notes_active {
        stroke_rounded_rect(buffer, size, [hx, hy, 74, 26], 6.0, 1.0, [0x8b, 0xe9, 0xfd, 0x99]);
    }
    draw_text(
        buffer,
        size,
        "NOTES",
        hx + 22,
        hy + 9,
        1,
        if notes_active { [0xf8, 0xf8, 0xf2, 0xff] } else { [0x82, 0x85, 0x77, 0xff] },
    );

    let sx = hx + 82;
    let sketch_active = sb.tab == BoardTab::Sketch;
    fill_rounded_rect(
        buffer,
        size,
        [sx, hy, 78, 26],
        6.0,
        if sketch_active { [0x34, 0x37, 0x2c, 0xff] } else { [0x22, 0x23, 0x1d, 0xff] },
    );
    if sketch_active {
        stroke_rounded_rect(buffer, size, [sx, hy, 78, 26], 6.0, 1.0, [0x8b, 0xe9, 0xfd, 0x99]);
    }
    draw_text(
        buffer,
        size,
        "SKETCH",
        sx + 21,
        hy + 9,
        1,
        if sketch_active { [0xf8, 0xf8, 0xf2, 0xff] } else { [0x82, 0x85, 0x77, 0xff] },
    );

    // Right header hint
    let right_hint = "TAB / ESC";
    let rw = (right_hint.len() as i32) * 6 - 1;
    draw_text(buffer, size, right_hint, pad + card_w - CANVAS_PAD_X - rw, hy + 9, 1, [0x82, 0x85, 0x77, 0xff]);

    // Inner surface area
    let area = [pad + CANVAS_PAD_X, pad + CANVAS_TOP, CANVAS_W as i32, CANVAS_H as i32];
    fill_rounded_rect(buffer, size, area, 8.0, [0x22, 0x23, 0x1d, 0xff]);
    stroke_rounded_rect(buffer, size, area, 8.0, 1.0, [0x38, 0x3a, 0x30, 0xff]);

    if notes_active {
        // Render markdown scratchpad lines (max visible lines inside CANVAS_H)
        let line_h = 14i32;
        let max_lines = ((CANVAS_H as i32 - 20) / line_h).max(1) as usize;
        let max_cols = ((CANVAS_W as i32 - 24) / 6).max(10) as usize;
        let scroll = sb.cursor_row.saturating_sub(max_lines - 1);
        for (vi, li) in (scroll..(scroll + max_lines).min(sb.lines.len())).enumerate() {
            let line = &sb.lines[li];
            let ly = area[1] + 12 + vi as i32 * line_h;
            let lx = area[0] + 12;
            let trimmed = line.trim_start();
            let color = if trimmed.starts_with('#') {
                [0x8b, 0xe9, 0xfd, 0xff]
            } else if trimmed.starts_with("- [x]") || trimmed.starts_with("- [X]") {
                [0x50, 0xfa, 0x7b, 0xcc]
            } else {
                [0xf8, 0xf8, 0xf2, 0xff]
            };
            let display = truncate_ascii(&line.to_ascii_uppercase(), max_cols);
            draw_text(buffer, size, &display, lx, ly, 1, color);
            if sb.focused && li == sb.cursor_row {
                let cx = lx + (sb.cursor_col.min(max_cols) as i32) * 6;
                fill_rect(buffer, size, [cx, ly - 1, 2, 10], [0x8b, 0xe9, 0xfd, 0xff]);
            }
        }
        // Footer
        let fy = pad + card_h - 24;
        draw_text(buffer, size, "CTRL+O OPEN IN TIM", pad + CANVAS_PAD_X, fy, 1, [0x92, 0x94, 0x84, 0xff]);
        let f_right = if sb.notes_dirty { "UNSAVED" } else { "NOTES.MD" };
        let frw = (f_right.len() as i32) * 6 - 1;
        draw_text(
            buffer,
            size,
            f_right,
            pad + card_w - CANVAS_PAD_X - frw,
            fy,
            1,
            if sb.notes_dirty { [0xff, 0xb8, 0x6c, 0xff] } else { [0x6e, 0x70, 0x62, 0xff] },
        );
    } else {
        // Blit fixed-size RGBA sketch canvas onto area
        let stride = size.0 as usize * 4;
        if sb.canvas.len() == CANVAS_W * CANVAS_H * 4 {
            for row in 0..CANVAS_H {
                let dy = area[1] as usize + row;
                if dy >= size.1 as usize {
                    break;
                }
                for col in 0..CANVAS_W {
                    let dx = area[0] as usize + col;
                    if dx >= size.0 as usize {
                        break;
                    }
                    let src_off = (row * CANVAS_W + col) * 4;
                    let sa = sb.canvas[src_off + 3];
                    if sa > 0 {
                        let dst_off = dy * stride + dx * 4;
                        buffer[dst_off..dst_off + 4].copy_from_slice(&sb.canvas[src_off..src_off + 4]);
                    }
                }
            }
        }
        // Footer: tool, color swatch, shortcuts
        let fy = pad + card_h - 24;
        let sw = PALETTE[sb.color_idx % PALETTE.len()];
        fill_rounded_rect(buffer, size, [pad + CANVAS_PAD_X, fy - 1, 10, 10], 3.0, sw);
        let footer = format!("{}  1-3  C COL  Z UNDO  X CLR  ^O TRAW", sb.tool.label());
        draw_text(buffer, size, &footer, pad + CANVAS_PAD_X + 16, fy, 1, [0x92, 0x94, 0x84, 0xff]);
    }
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
            let bh = crate::config::BAR_HEIGHT as i32;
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
                key = hash_u32(key, state.bar.tray_items.len() as u32);
                for item in &state.bar.tray_items {
                    key = hash_bytes(key, item.label.as_bytes());
                    key = hash_bytes(key, item.service.as_bytes());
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
        } else {
            caches.dock = None;
        }
    });
    elements
}

// ---------------------------------------------------------------------------
// Anti-Aliased Premultiplied RGBA Rasterization Primitives
// ---------------------------------------------------------------------------

/// Rasterize an overlay into a reusable `SHADOW_PAD`-margined scratch buffer and
/// premultiplied-alpha blit it onto `buffer`.
fn blit_padded_overlay<F>(
    buffer: &mut [u8],
    size: (u32, u32),
    scratch: &mut Vec<u8>,
    rect: [i32; 4],
    rasterize: F,
) where
    F: FnOnce(&mut [u8], i32, i32),
{
    let [x, y, w, h] = rect;
    let bw = (w + SHADOW_PAD * 2).max(1);
    let bh = (h + SHADOW_PAD * 2).max(1);
    let needed = (bw * bh * 4) as usize;
    scratch.clear();
    scratch.resize(needed, 0);
    rasterize(scratch, bw, bh);
    blit_premul(buffer, size, scratch, bw, bh, x - SHADOW_PAD, y - SHADOW_PAD);
}

pub fn render_frame(state: &crate::ShellState, width: u32, height: u32) -> Vec<u8> {
    let mut buffer = Vec::new();
    render_frame_into(&mut buffer, state, width, height);
    buffer
}

pub fn render_frame_into(
    buffer: &mut Vec<u8>,
    state: &crate::ShellState,
    width: u32,
    height: u32,
) {
    let needed = (width * height * 4) as usize;
    buffer.resize(needed, 0);
    let size = (width, height);
    let now = std::time::Instant::now();

    fill_rect(
        buffer,
        size,
        [0, 0, width as i32, height as i32],
        [0x28, 0x29, 0x23, 0xff],
    );

    for w in &state.windows {
        if crate::wm::is_entry_visible(w, state.active_tags) {
            let [wx, wy, ww, wh] = w.geometry;
            fill_rect(
                buffer,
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
                buffer,
                size,
                [wx, wy, ww, wh],
                crate::config::BORDER_WIDTH as i32,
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
            buffer,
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

    let mut overlay_scratch = Vec::new();

    if state.dock.is_visible(visible_windows_count) {
        blit_padded_overlay(buffer, size, &mut overlay_scratch, state.dock.geometry, |sub, bw, bh| {
            rasterize_dock(sub, bw, bh, SHADOW_PAD, state, now);
        });
    }

    if state.spotlight.visible {
        blit_padded_overlay(buffer, size, &mut overlay_scratch, state.spotlight.geometry, |sub, bw, bh| {
            rasterize_spotlight(sub, bw, bh, SHADOW_PAD, state, now);
        });
    }

    if state.sysmenu.visible {
        blit_padded_overlay(buffer, size, &mut overlay_scratch, state.sysmenu.geometry, |sub, bw, bh| {
            rasterize_sysmenu(sub, bw, bh, SHADOW_PAD, state, now);
        });
    }

    if state.emoji.visible {
        blit_padded_overlay(buffer, size, &mut overlay_scratch, state.emoji.geometry, |sub, bw, bh| {
            rasterize_emoji(sub, bw, bh, SHADOW_PAD, state);
        });
    }

    if state.clipboard.visible {
        blit_padded_overlay(buffer, size, &mut overlay_scratch, state.clipboard.geometry, |sub, bw, bh| {
            rasterize_clipboard(sub, bw, bh, SHADOW_PAD, state);
        });
    }

    if state.battery.perimeter_border.active {
        let thickness = state.battery.perimeter_border.thickness_px as i32;
        let red = [0xf9, 0x26, 0x72, 0xff];
        draw_border(
            buffer,
            size,
            [0, 0, width as i32, height as i32],
            thickness,
            red,
        );
    }

    if state.radial_menu.visible {
        let [cx, cy] = state.radial_menu.center;
        let r = (state.radial_menu.radius as i32).max(60);
        let rect = [cx - r, cy - r, r * 2, r * 2];
        blit_padded_overlay(buffer, size, &mut overlay_scratch, rect, |sub, bw, bh| {
            rasterize_radial(sub, bw, bh, SHADOW_PAD, &state.radial_menu);
        });
    }

    if state.osk.visible {
        blit_padded_overlay(buffer, size, &mut overlay_scratch, state.osk.geometry, |sub, bw, bh| {
            rasterize_osk(sub, bw, bh, SHADOW_PAD, &state.osk);
        });
    }

    if state.lockscreen.locked {
        rasterize_lockscreen(buffer, width as i32, height as i32, state);
    }
}
