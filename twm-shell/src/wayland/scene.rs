//! Compositor scene graph assembly, window ordering, and live GPU screenshot fulfillment.

use super::input_routing::surface_geometry_offset;
use super::{drm, screencopy, WaylandState};
use crate::{ShellState, WindowEntry};
use smithay::{
    backend::renderer::{
        element::{surface::render_elements_from_surface_tree, Kind},
        gles::GlesRenderer,
    },
    desktop::{layer_map_for_output, LayerSurface, PopupManager},
    output::Output,
    utils::{Logical, Physical, Point, Size},
    wayland::shell::wlr_layer::Layer as WlrLayer,
};
use std::time::Instant;

fn window_sort_key(id: u32, floating: bool, fullscreen: bool, focus_stack: &[u32]) -> (usize, usize) {
    let tier = if fullscreen {
        0
    } else if floating {
        1
    } else {
        2
    };
    let mru = focus_stack.iter().position(|&fid| fid == id).unwrap_or(usize::MAX);
    (tier, mru)
}

/// Lightweight Copy representation of a visible window slot (avoids cloning Strings).
#[derive(Clone, Copy)]
pub(super) struct WindowSlot {
    pub(super) id: u32,
    pub(super) geometry: [i32; 4],
    pub(super) floating: bool,
    pub(super) fullscreen: bool,
    pub(super) border_color: [f32; 4],
    pub(super) alpha: f32,
}

pub(super) fn ordered_visible_slots(shell: &ShellState) -> Vec<WindowSlot> {
    let mut visible: Vec<WindowSlot> = shell
        .windows
        .iter()
        .filter(|w| w.visible)
        .map(|w| WindowSlot {
            id: w.id,
            geometry: w.geometry,
            floating: w.floating,
            fullscreen: w.fullscreen,
            border_color: if w.focused {
                crate::config::BORDER_FOCUSED_RGBA
            } else {
                crate::config::BORDER_NORMAL_RGBA
            },
            alpha: 1.0,
        })
        .collect();
    visible.sort_by_key(|w| window_sort_key(w.id, w.floating, w.fullscreen, &shell.focus_stack));
    visible
}

pub(super) fn ordered_visible_windows(shell: &ShellState) -> Vec<WindowEntry> {
    let mut visible: Vec<WindowEntry> = shell
        .windows
        .iter()
        .filter(|w| w.visible)
        .cloned()
        .collect();
    visible.sort_by_key(|w| window_sort_key(w.id, w.floating, w.fullscreen, &shell.focus_stack));
    visible
}

pub(super) fn point_in_rect(point: Point<f64, Logical>, rect: [i32; 4]) -> bool {
    point.x >= rect[0] as f64
        && point.y >= rect[1] as f64
        && point.x < (rect[0] + rect[2]) as f64
        && point.y < (rect[1] + rect[3]) as f64
}

pub(super) fn collect_layer_surfaces(
    output: &Output,
    layers: &[WlrLayer],
) -> Vec<(LayerSurface, Point<i32, Logical>)> {
    let map = layer_map_for_output(output);
    let mut items = Vec::new();
    for &layer in layers {
        for ls in map.layers_on(layer).rev() {
            if let Some(geom) = map.layer_geometry(ls) {
                items.push((ls.clone(), geom.loc));
            }
        }
    }
    items
}

fn append_layer_elements(
    renderer: &mut GlesRenderer,
    elements: &mut Vec<drm::SurfaceElement>,
    layers: &[(LayerSurface, Point<i32, Logical>)],
) {
    for (ls, loc) in layers {
        for (popup, rel_loc) in PopupManager::popups_for_surface(ls.wl_surface()) {
            let offset = surface_geometry_offset(popup.wl_surface());
            elements.extend(render_elements_from_surface_tree::<
                GlesRenderer,
                drm::SurfaceElement,
            >(
                renderer,
                popup.wl_surface(),
                (loc.x + rel_loc.x - offset.x, loc.y + rel_loc.y - offset.y),
                1.0,
                1.0,
                Kind::Unspecified,
            ));
        }
        elements.extend(render_elements_from_surface_tree::<
            GlesRenderer,
            drm::SurfaceElement,
        >(
            renderer,
            ls.wl_surface(),
            (loc.x, loc.y),
            1.0,
            1.0,
            Kind::Unspecified,
        ));
    }
}

fn rect_intersects(a: [i32; 4], b: [i32; 4]) -> bool {
    a[0] < b[0] + b[2] && a[0] + a[2] > b[0] && a[1] < b[1] + b[3] && a[1] + a[3] > b[1]
}

pub(super) fn build_scene_elements_for_output(
    renderer: &mut GlesRenderer,
    state: &mut WaylandState,
    target_output: &Output,
    output_loc: (i32, i32),
    width: i32,
    height: i32,
    include_cursor: bool,
) -> Vec<drm::SurfaceElement> {
    let frame_now = Instant::now();
    let out_rect = [output_loc.0, output_loc.1, width.max(1), height.max(1)];
    let cursor_on_output =
        state.outputs.len() <= 1 || point_in_rect(state.pointer_location, out_rect);
    let mut elements = if include_cursor && cursor_on_output {
        let local_cursor: Point<f64, Logical> = (
            state.pointer_location.x - output_loc.0 as f64,
            state.pointer_location.y - output_loc.1 as f64,
        )
            .into();
        let mut cursor_elems = state
            .cursor_cache
            .render_cursor(renderer, &mut state.cursor_status, local_cursor);
        if let Some(ref dnd_surface) = state.dnd_icon {
            use smithay::utils::IsAlive;
            if dnd_surface.alive() {
                cursor_elems.extend(render_elements_from_surface_tree::<
                    GlesRenderer,
                    drm::SurfaceElement,
                >(
                    renderer,
                    dnd_surface,
                    (local_cursor.x.round() as i32 + 12, local_cursor.y.round() as i32 + 12),
                    1.0,
                    0.9,
                    Kind::Unspecified,
                ));
            }
        }
        cursor_elems
    } else {
        Vec::new()
    };

    if state.session_locked {
        if let Some(lock) = state.lock_surfaces.get(target_output.name().as_str()) {
            elements.extend(render_elements_from_surface_tree::<
                GlesRenderer,
                drm::SurfaceElement,
            >(
                renderer,
                lock.wl_surface(),
                (0, 0),
                1.0,
                1.0,
                Kind::Unspecified,
            ));
        }
        return elements;
    }

    let has_layers = {
        let map = layer_map_for_output(target_output);
        let any = map.layers().next().is_some();
        any
    };
    if has_layers {
        let overlay_layers = collect_layer_surfaces(target_output, &[WlrLayer::Overlay]);
        append_layer_elements(renderer, &mut elements, &overlay_layers);
    }

    let is_primary =
        state.outputs.len() <= 1 || target_output.name() == state.output.name();
    let mut windows_buf = std::mem::take(&mut state.window_slots_scratch);
    windows_buf.clear();
    let (overlays, bar_dock, border_width, wallpaper_els) =
        match state.shell_state.lock() {
            Ok(mut shell) => {
                if let Some(started) = shell.animation_started {
                    let anim_secs = shell.animation_duration_secs();
                    if frame_now.duration_since(started).as_secs_f32() >= anim_secs {
                        shell.animation_started = None;
                        shell.animation_from.clear();
                    }
                }
                shell.sync_ui_animations(frame_now);
                shell.notifications.prune_expired(frame_now);
                if !shell.notifications.items.is_empty() {
                    shell
                        .notifications
                        .layout(width, crate::config::BAR_HEIGHT as i32);
                }
                let scale = shell.anim_scale();
                let has_overlay = shell.ui_anim.has_any_visible_overlay(frame_now, scale)
                    || shell.volume_popup.visible
                    || shell.brightness_popup.visible
                    || shell.battery_popup.visible
                    || shell.clock_popup.visible
                    || shell.night_light.visible
                    || shell.network_popup.visible
                    || shell.bt_popup.visible
                    || shell.sysmon.visible
                    || shell.file_picker.visible
                    || shell.share_picker.visible
                    || shell.clipboard.visible
                    || shell.emoji.visible
                    || shell.screenshot.active
                    || shell.lockscreen.locked
                    || shell.polkit_prompt.visible
                    || !shell.notifications.visible_items().is_empty();
                let overlays = if is_primary && has_overlay {
                    crate::ui::render::render_foreground_overlays(
                        renderer, &shell, width, height, frame_now,
                    )
                } else {
                    Vec::new()
                };
                let bar_dock = if is_primary {
                    crate::ui::render::render_bar_and_dock(renderer, &shell, width, frame_now)
                } else {
                    Vec::new()
                };
                let layout_kind: crate::wm::LayoutKind =
                    shell.layout.parse().unwrap_or(crate::wm::LayoutKind::Tile);
                let tiled_count = shell.windows.iter().filter(|w| w.visible && !w.floating).count();
                let bw = crate::wm::effective_border_width(&shell, tiled_count, layout_kind);
                let fc = crate::config::BORDER_FOCUSED_RGBA;
                let nc = crate::config::BORDER_NORMAL_RGBA;
                for w in shell.windows.iter().filter(|w| w.visible) {
                    let mut geom = shell.animated_geometry(w, frame_now);
                    let ([dx, dy], alpha) =
                        shell.ui_anim.window_visual_transform(w.id, frame_now, scale);
                    geom[0] += dx;
                    geom[1] += dy;
                    if rect_intersects(geom, out_rect) {
                        let slot = WindowSlot {
                            id: w.id,
                            geometry: w.geometry,
                            floating: w.floating,
                            fullscreen: w.fullscreen,
                            border_color: shell.ui_anim.window_border_color(
                                w.id, w.focused, fc, nc, frame_now, scale,
                            ),
                            alpha,
                        };
                        windows_buf.push((slot, geom));
                    }
                }
                // Precompute MRU rank map once so sorting is O(N log N) instead of O(N^2 log N).
                let mru_ranks: std::collections::HashMap<u32, usize> = shell
                    .focus_stack
                    .iter()
                    .enumerate()
                    .map(|(idx, &fid)| (fid, idx))
                    .collect();
                windows_buf.sort_by_key(|(s, _)| {
                    let tier = if s.fullscreen {
                        0
                    } else if s.floating {
                        1
                    } else {
                        2
                    };
                    let mru = mru_ranks.get(&s.id).copied().unwrap_or(usize::MAX);
                    (tier, mru)
                });
                let mut wallpaper_els = Vec::new();
                if is_primary {
                    crate::ui::render::push_wallpaper(
                        &mut wallpaper_els,
                        renderer,
                        &shell,
                        width,
                        height,
                        frame_now,
                    );
                } else {
                    crate::ui::render::push_wallpaper_basic(
                        &mut wallpaper_els,
                        renderer,
                        width,
                        height,
                    );
                }
                (overlays, bar_dock, bw, wallpaper_els)
            }
            Err(_) => (
                Vec::new(),
                Vec::new(),
                crate::config::BORDER_WIDTH as i32,
                Vec::new(),
            ),
        };

    elements.extend(overlays);

    if has_layers {
        let top_layers = collect_layer_surfaces(target_output, &[WlrLayer::Top]);
        append_layer_elements(renderer, &mut elements, &top_layers);
    }

    // Popups and X11 override-redirect menus above bar/dock and windows.
    for x11 in state.x11_override_redirect.iter().rev() {
        if let Some(surf) = x11.wl_surface() {
            let geom = x11.geometry();
            let rect = [geom.loc.x, geom.loc.y, geom.size.w.max(1), geom.size.h.max(1)];
            if !rect_intersects(rect, out_rect) {
                continue;
            }
            elements.extend(render_elements_from_surface_tree::<
                GlesRenderer,
                drm::SurfaceElement,
            >(
                renderer,
                &surf,
                (geom.loc.x - output_loc.0, geom.loc.y - output_loc.1),
                1.0,
                1.0,
                Kind::Unspecified,
            ));
        }
    }
    // Resolve each visible window's WlSurface once and reuse for both popups and window rendering.
    let window_surfaces: Vec<_> = windows_buf
        .iter()
        .filter_map(|&(window, geom)| {
            state.window_wl_surface(window.id).map(|surf| (window, geom, surf))
        })
        .collect();
    for (window, geom, toplevel_surface) in &window_surfaces {
        let client_rect = crate::wm::client_geometry_with_border(*geom, window.fullscreen, border_width);
        for (popup, rel_loc) in PopupManager::popups_for_surface(toplevel_surface) {
            let offset = surface_geometry_offset(popup.wl_surface());
            elements.extend(render_elements_from_surface_tree::<
                GlesRenderer,
                drm::SurfaceElement,
            >(
                renderer,
                popup.wl_surface(),
                (
                    client_rect[0] + rel_loc.x - offset.x - output_loc.0,
                    client_rect[1] + rel_loc.y - offset.y - output_loc.1,
                ),
                1.0,
                1.0,
                Kind::Unspecified,
            ));
        }
    }

    elements.extend(bar_dock);

    // Windows in front-to-back Z-order: borders frame each window right before
    // its surface so borders never overlap higher-Z floating windows or client pixels.
    for (window, geom, surface) in &window_surfaces {
        let local_geom = [
            geom[0] - output_loc.0,
            geom[1] - output_loc.1,
            geom[2],
            geom[3],
        ];
        if !window.fullscreen {
            crate::ui::render::render_window_border(
                &mut elements,
                window.id,
                local_geom,
                border_width,
                window.border_color,
                window.alpha,
            );
        }
        let client_rect =
            crate::wm::client_geometry_with_border(local_geom, window.fullscreen, border_width);
        let offset = surface_geometry_offset(surface);
        elements.extend(render_elements_from_surface_tree::<
            GlesRenderer,
            drm::SurfaceElement,
        >(
            renderer,
            surface,
            (client_rect[0] - offset.x, client_rect[1] - offset.y),
            1.0,
            window.alpha,
            Kind::Unspecified,
        ));
    }

    if has_layers {
        let bottom_layers =
            collect_layer_surfaces(target_output, &[WlrLayer::Bottom, WlrLayer::Background]);
        append_layer_elements(renderer, &mut elements, &bottom_layers);
    }

    elements.extend(wallpaper_els);

    windows_buf.clear();
    state.window_slots_scratch = windows_buf;
    elements
}

pub(super) fn fulfill_pending_screenshot(
    renderer: &mut GlesRenderer,
    state: &mut WaylandState,
    target_output: &Output,
    output_loc: (i32, i32),
    size: Size<i32, Physical>,
) {
    let pending = state
        .shell_state
        .lock()
        .ok()
        .and_then(|mut s| s.pending_screenshot.take());
    let Some(pending) = pending else {
        return;
    };
    let path = pending.lock().ok().map(|p| p.path.clone());
    let Some(path) = path else {
        return;
    };
    let elements = build_scene_elements_for_output(
        renderer,
        state,
        target_output,
        output_loc,
        size.w,
        size.h,
        true,
    );
    let outcome = screencopy::capture_png_to_path(renderer, size, &elements, &path)
        .map_err(|e| e.to_string());
    if let Ok(mut guard) = pending.lock() {
        guard.result = Some(outcome);
    };
}

/// Fulfill a native `Super+s` / `Super+Shift+s` / `Super+Ctrl+Shift+s` screenshot request.
/// Captures the live GPU frame (without the selector overlay) and either saves immediately
/// (`Screen`) or freezes it into `ShellState::screenshot` (`Region` / `Window`).
pub(super) fn fulfill_native_screenshot(
    renderer: &mut GlesRenderer,
    state: &mut WaylandState,
    target_output: &Output,
    output_loc: (i32, i32),
    size: Size<i32, Physical>,
) {
    let open_mode = state
        .shell_state
        .lock()
        .ok()
        .and_then(|mut s| s.screenshot.open_pending.take());

    if let Some(mode) = open_mode {
        match mode {
            crate::ui::screenshot::ScreenshotMode::Screen => {
                let elements = build_scene_elements_for_output(
                    renderer,
                    state,
                    target_output,
                    output_loc,
                    size.w,
                    size.h,
                    false,
                );
                let Ok((w, h, rgba)) = screencopy::capture_rgba_frame(renderer, size, &elements)
                else {
                    push_screenshot_failed_notif(state);
                    return;
                };
                let seq = next_screenshot_seq(state);
                crate::ui::screenshot::commit_capture_async(
                    std::sync::Arc::clone(&state.shell_state),
                    rgba,
                    w,
                    h,
                    [0, 0, w as i32, h as i32],
                    seq,
                );
            }
            crate::ui::screenshot::ScreenshotMode::Region
            | crate::ui::screenshot::ScreenshotMode::Window => {
                let ptr = state.pointer_location;
                if let Ok(mut s) = state.shell_state.lock() {
                    let wins = s.windows.clone();
                    s.screenshot.open_with_frame(
                        mode,
                        size.w.max(1) as u32,
                        size.h.max(1) as u32,
                        Vec::new(),
                        &wins,
                        (ptr.x as i32, ptr.y as i32),
                    );
                }
                state.needs_render = true;
            }
        }
    }

    let commit_rect = state.shell_state.lock().ok().and_then(|mut s| {
        if s.screenshot.frozen_rgba.is_empty() {
            let rect = s.screenshot.pending_commit.take()?;
            let seq = s.screenshot.capture_seq;
            s.screenshot.cancel();
            Some((rect, seq))
        } else {
            None
        }
    });

    if let Some((rect, seq)) = commit_rect {
        let elements = build_scene_elements_for_output(
            renderer,
            state,
            target_output,
            output_loc,
            size.w,
            size.h,
            false,
        );
        match screencopy::capture_rgba_frame(renderer, size, &elements) {
            Ok((w, h, rgba)) => {
                crate::ui::screenshot::commit_capture_async(
                    std::sync::Arc::clone(&state.shell_state),
                    rgba,
                    w,
                    h,
                    rect,
                    seq,
                );
            }
            Err(_) => push_screenshot_failed_notif(state),
        }
        state.needs_render = true;
    }
}

fn next_screenshot_seq(state: &WaylandState) -> u64 {
    state
        .shell_state
        .lock()
        .ok()
        .map(|mut s| {
            s.screenshot.capture_seq = s.screenshot.capture_seq.wrapping_add(1);
            s.screenshot.capture_seq
        })
        .unwrap_or(1)
}

fn push_screenshot_failed_notif(state: &WaylandState) {
    if let Ok(mut s) = state.shell_state.lock() {
        s.notifications.push(
            "twm Screenshot".into(),
            0,
            "Screenshot Failed".into(),
            "GPU frame capture failed".into(),
            crate::ui::notifications::NotificationUrgency::Critical,
            3500,
            std::time::Instant::now(),
        );
    }
}
