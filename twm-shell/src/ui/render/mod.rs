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

        if state.tag_grid.visible {
            let [_, _, tw, th] = state.tag_grid.geometry;
            let mut key = hash_panel_key(tw, th);
            key = hash_u32(key, state.tag_grid.selected_index as u32);
            key = hash_u32(key, state.active_tags);
            key = hash_u32(key, state.windows.len() as u32);
            push_cached_overlay(
                &mut elements,
                renderer,
                &mut caches.tag_grid,
                state.tag_grid.geometry,
                key,
                |buf, w, h| rasterize_tag_grid(buf, w, h, SHADOW_PAD, state),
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
        if !state.tag_grid.visible { caches.tag_grid = None; }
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
pub(crate) fn push_wallpaper(
    elements: &mut Vec<SurfaceElement>,
    renderer: &mut GlesRenderer,
    width: i32,
    height: i32,
) {
    if width <= 0 || height <= 0 {
        return;
    }

    // Front-to-back order: push emblem first, then solid background behind it.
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
        let lx = ((width - WALLPAPER_LOGO_W) / 2 + WALLPAPER_LOGO_OX).max(0);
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

    if state.tag_grid.visible {
        blit_padded_overlay(buffer, size, &mut overlay_scratch, state.tag_grid.geometry, |sub, bw, bh| {
            rasterize_tag_grid(sub, bw, bh, SHADOW_PAD, state);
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
