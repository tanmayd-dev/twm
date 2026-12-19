//! Window manager core: Tag bitmask system, focus stack, scratchpad, and layout dispatch.
//!
//! # 9-Tag Bitmask System
//! - Tags 1..=9 correspond to bits `1 << 0` through `1 << 8`.
//! - Each window has a `tag` bitmask indicating which tag(s) it belongs to.
//! - The compositor maintains `active_tags` representing the active view mask.
//! - A window is visible if `(window.tag & active_tags) != 0` and not hidden in scratchpad.
//!
//! # Focus Stack
//! - Tracks most recently used (MRU) focus history.
//! - When switching tags or closing windows, focus automatically falls back
//!   to the top-most visible window in the MRU stack.

pub mod layout;
pub mod swallow;

use crate::ipc::observer::{ObserverHub, TwmEvent};
use crate::{ShellState, WindowEntry};
pub use layout::LayoutKind;
use std::sync::Arc;

/// Check if a window is visible under the given active tag mask.
pub fn is_window_visible(window_tag_mask: u32, active_tag_mask: u32) -> bool {
    (window_tag_mask & active_tag_mask) != 0
}

#[inline]
pub fn is_entry_visible(w: &WindowEntry, active_tag_mask: u32) -> bool {
    !w.scratchpad && w.swallowed_by.is_none() && is_window_visible(w.tag, active_tag_mask)
}

/// Convert a 1-based tag number (1..=NUM_TAGS) to a bitmask `1 << (tag - 1)`.
/// If `tag > NUM_TAGS`, it is assumed to already be a bitmask.
pub fn tag_to_mask(tag: u32) -> u32 {
    if (1..=crate::config::NUM_TAGS as u32).contains(&tag) {
        1 << (tag - 1)
    } else {
        tag
    }
}

/// Push a window ID to the top of the MRU focus stack.
pub fn push_focus(focus_stack: &mut Vec<u32>, id: u32) {
    if focus_stack.first() == Some(&id) {
        return;
    }
    if let Some(pos) = focus_stack.iter().position(|&x| x == id) {
        focus_stack[..=pos].rotate_right(1);
    } else {
        focus_stack.insert(0, id);
    }
}

/// Cycle focus forward or backward among visible windows on the active tags.
pub fn focus_step(state: &mut ShellState, observer: &Arc<ObserverHub>, step: isize) {
    let count = state
        .windows
        .iter()
        .filter(|w| is_entry_visible(w, state.active_tags))
        .count();
    if count == 0 {
        return;
    }
    let current = state
        .windows
        .iter()
        .filter(|w| is_entry_visible(w, state.active_tags))
        .position(|w| w.id == state.focused_id)
        .unwrap_or(0) as isize;
    let next = (current + step).rem_euclid(count as isize) as usize;
    if let Some(target_id) = state
        .windows
        .iter()
        .filter(|w| is_entry_visible(w, state.active_tags))
        .nth(next)
        .map(|w| w.id)
    {
        update_focus(state, observer, Some(target_id));
    }
}

/// Remove a window ID from the focus stack.
pub fn remove_focus(focus_stack: &mut Vec<u32>, id: u32) {
    focus_stack.retain(|&x| x != id);
}

/// Find the top-most visible window ID in the MRU focus stack.
pub fn find_top_visible(
    focus_stack: &[u32],
    windows: &[WindowEntry],
    active_tags: u32,
) -> Option<u32> {
    for &id in focus_stack {
        if let Some(w) = windows.iter().find(|w| w.id == id) {
            if is_entry_visible(w, active_tags) {
                return Some(id);
            }
        }
    }
    windows
        .iter()
        .find(|w| is_entry_visible(w, active_tags))
        .map(|w| w.id)
}

/// Update focus state in `ShellState`, broadcast event if changed, and flag configure.
pub fn update_focus(
    state: &mut ShellState,
    observer: &Arc<ObserverHub>,
    new_focused_id: Option<u32>,
) {
    let target_id = new_focused_id
        .or_else(|| find_top_visible(&state.focus_stack, &state.windows, state.active_tags));

    let prev_focused = state.focused_id;

    if let Some(id) = target_id {
        state.focused_id = id;
        push_focus(&mut state.focus_stack, id);
        let need_broadcast = prev_focused != id;
        let mut title = String::new();
        for w in state.windows.iter_mut() {
            if w.id == id {
                w.focused = true;
                if need_broadcast {
                    title = w.title.clone();
                }
            } else {
                w.focused = false;
            }
        }
        if need_broadcast {
            observer.broadcast(TwmEvent::FocusChanged { id, title });
        }
    } else {
        state.focused_id = 0;
        for w in state.windows.iter_mut() {
            w.focused = false;
        }
    }

    state.pending_configures = true;
}

/// Compute the client surface geometry inside a window's outer slot `rect`.
///
/// Fullscreen windows occupy the full slot without borders; normal tiled and
/// floating windows are inset by `border_width` on every edge so borders
/// frame the surface without overlapping client pixels.
pub fn client_geometry_with_border(rect: [i32; 4], fullscreen: bool, border_width: i32) -> [i32; 4] {
    if fullscreen || border_width <= 0 {
        return rect;
    }
    [
        rect[0] + border_width,
        rect[1] + border_width,
        (rect[2] - 2 * border_width).max(1),
        (rect[3] - 2 * border_width).max(1),
    ]
}

pub fn client_geometry(rect: [i32; 4], fullscreen: bool) -> [i32; 4] {
    client_geometry_with_border(rect, fullscreen, crate::config::BORDER_WIDTH as i32)
}

/// Effective output rectangle and bar height for one monitor's layout pass.
fn layout_area_for(rect: [i32; 4], work_area: Option<[i32; 4]>, bar_h: u32) -> ([i32; 4], u32) {
    if let Some([lx, ly, lw, lh]) = work_area {
        let min_top = rect[1] + bar_h as i32;
        let top = ly.max(min_top);
        let bottom = (ly + lh).max(top + 1);
        ([lx, top, lw.max(1), (bottom - top).max(1)], 0)
    } else {
        (rect, bar_h)
    }
}

fn active_output_rect_and_work_area(state: &ShellState) -> ([i32; 4], Option<[i32; 4]>) {
    let out = state
        .outputs
        .iter()
        .find(|o| o.name == state.output)
        .or_else(|| state.outputs.first());
    let rect = out.map(|o| o.rect).unwrap_or_else(|| state.output_geometry());
    let work_area = out.and_then(|o| o.work_area).or(state.work_area);
    (rect, work_area)
}

/// Predict the tiled client geometry for a newly opening window so the very first
/// `xdg_toplevel.configure` already carries the exact final tiled dimensions.
pub fn predict_next_client_size(state: &ShellState) -> [i32; 2] {
    let bar_h = state.effective_bar_height();
    let (rect, work_area) = active_output_rect_and_work_area(state);
    let (area, eff_bar) = layout_area_for(rect, work_area, bar_h);
    let layout_kind: LayoutKind = state.layout.parse().unwrap_or(LayoutKind::Tile);
    let dummy = WindowEntry {
        id: u32::MAX,
        tag: state.active_tags.max(1),
        visible: true,
        output_name: state.output.clone(),
        ..WindowEntry::default()
    };
    let mut refs: Vec<&WindowEntry> = state
        .windows
        .iter()
        .filter(|w| is_entry_visible(w, state.active_tags))
        .collect();
    refs.push(&dummy);
    let computed = layout::calculate_geometries_with_gaps(
        layout_kind,
        &refs,
        area,
        eff_bar,
        state.mfact,
        state.nmaster,
        crate::config::GAPS_INNER,
        crate::config::GAPS_OUTER,
    );
    let slot = computed.last().copied().unwrap_or(area);
    let bw = effective_border_width(state, refs.len(), layout_kind);
    let client = client_geometry_with_border(slot, false, bw);
    [client[2].max(1), client[3].max(1)]
}

pub fn effective_border_width(_state: &ShellState, visible_tiled_count: usize, _layout: LayoutKind) -> i32 {
    if crate::config::SMART_BORDERS && visible_tiled_count <= 1 {
        0
    } else {
        crate::config::BORDER_WIDTH as i32
    }
}

/// Apply `calculate_geometries_with_gaps` to a subset of `state.windows` indices.
#[allow(clippy::too_many_arguments)]
fn apply_layout_indices(
    layout_kind: LayoutKind,
    windows: &mut [WindowEntry],
    indices: &[usize],
    output_geometry: [i32; 4],
    bar_height: u32,
    mfact: f32,
    nmaster: u32,
    gaps_inner: i32,
    gaps_outer: i32,
) {
    if indices.is_empty() {
        return;
    }
    let refs: Vec<&WindowEntry> = indices.iter().map(|&i| &windows[i]).collect();
    let computed = layout::calculate_geometries_with_gaps(
        layout_kind,
        &refs,
        output_geometry,
        bar_height,
        mfact,
        nmaster,
        gaps_inner,
        gaps_outer,
    );
    for (slot, &win_idx) in indices.iter().enumerate() {
        windows[win_idx].geometry = computed[slot];
    }
}

/// Recompute geometries using the active output size(s), layer-shell exclusive
/// zones, and bar visibility in `ShellState`.
pub fn recompute_current_layout(state: &mut ShellState) {
    let bar_h = state.effective_bar_height();
    if state.outputs.len() <= 1 {
        let rect = state
            .outputs
            .first()
            .map(|o| o.rect)
            .unwrap_or_else(|| state.output_geometry());
        let work_area = state
            .outputs
            .first()
            .and_then(|o| o.work_area)
            .or(state.work_area);
        let (area, eff_bar) = layout_area_for(rect, work_area, bar_h);
        recompute_layout(state, area, eff_bar);
        for w in state.windows.iter_mut() {
            if w.visible && w.fullscreen {
                w.geometry = rect;
            }
        }
        return;
    }

    let now = std::time::Instant::now();
    let previous_geometries: Vec<(u32, [i32; 4])> = state
        .windows
        .iter()
        .map(|window| (window.id, state.animated_geometry(window, now)))
        .collect();
    let layout_kind: LayoutKind = state.layout.parse().unwrap_or(LayoutKind::Tile);

    for w in state.windows.iter_mut() {
        w.visible = is_entry_visible(w, state.active_tags);
    }

    let num_outputs = state.outputs.len();
    let mut any_visible = false;
    let mut indices = Vec::with_capacity(state.windows.len());

    for out_idx in 0..num_outputs {
        indices.clear();
        {
            let out = &state.outputs[out_idx];
            let primary_name = &state.outputs[0].name;
            let is_primary = &out.name == primary_name;
            for (i, w) in state.windows.iter().enumerate() {
                if !w.visible {
                    continue;
                }
                let belongs = if w.output_name.is_empty()
                    || !state.outputs.iter().any(|c| c.name == w.output_name)
                {
                    is_primary
                } else {
                    w.output_name == out.name
                };
                if belongs {
                    indices.push(i);
                }
            }
        }

        if indices.is_empty() {
            continue;
        }
        any_visible = true;
        let out_rect = state.outputs[out_idx].rect;
        let out_work_area = state.outputs[out_idx].work_area;
        let out_bar_h = if out_idx == 0 { bar_h } else { 0 };
        let (area, eff_bar) = layout_area_for(out_rect, out_work_area, out_bar_h);
        apply_layout_indices(
            layout_kind,
            &mut state.windows,
            &indices,
            area,
            eff_bar,
            state.mfact,
            state.nmaster,
            crate::config::GAPS_INNER,
            crate::config::GAPS_OUTER,
        );
        for &i in &indices {
            if state.windows[i].fullscreen {
                state.windows[i].geometry = out_rect;
            }
        }
    }

    if !any_visible {
        state.pending_configures = true;
        state.animation_from.clear();
        state.animation_started = None;
        return;
    }

    finish_layout_animation(state, &previous_geometries, now);
    crate::telemetry::set_active_layout(&state.layout);
    crate::telemetry::record_latency_us(
        "wm.recompute_layout",
        now.elapsed().as_micros().min(u64::MAX as u128) as u64,
    );
}

fn finish_layout_animation(
    state: &mut ShellState,
    previous_geometries: &[(u32, [i32; 4])],
    now: std::time::Instant,
) {
    if crate::config::ANIMATION_MS == 0 {
        state.animation_from.clear();
        state.animation_started = None;
        state.pending_configures = true;
        return;
    }
    state.animation_from.clear();
    // Fast path: previous_geometries is collected in the same order as state.windows.
    if previous_geometries.len() == state.windows.len() {
        for (window, &(prev_id, from)) in state.windows.iter().zip(previous_geometries.iter()) {
            if prev_id == window.id && from != window.geometry && from[2] > 0 && from[3] > 0 {
                state.animation_from.push((window.id, from));
            }
        }
    } else {
        for window in &state.windows {
            if let Some(&(_, from)) = previous_geometries.iter().find(|(id, _)| *id == window.id) {
                if from != window.geometry && from[2] > 0 && from[3] > 0 {
                    state.animation_from.push((window.id, from));
                }
            }
        }
    }
    state.animation_started = (!state.animation_from.is_empty()).then_some(now);
    state.pending_configures = true;
}

/// Recompute geometries and visibility for all windows in `ShellState`.
pub fn recompute_layout(state: &mut ShellState, output_geometry: [i32; 4], bar_height: u32) {
    let now = std::time::Instant::now();
    let previous_geometries: Vec<(u32, [i32; 4])> = state
        .windows
        .iter()
        .map(|window| (window.id, state.animated_geometry(window, now)))
        .collect();
    let layout_kind: LayoutKind = state.layout.parse().unwrap_or(LayoutKind::Tile);

    for w in state.windows.iter_mut() {
        w.visible = is_entry_visible(w, state.active_tags);
    }

    let visible_indices: Vec<usize> = state
        .windows
        .iter()
        .enumerate()
        .filter(|(_, w)| w.visible)
        .map(|(i, _)| i)
        .collect();

    if visible_indices.is_empty() {
        state.pending_configures = true;
        state.animation_from.clear();
        state.animation_started = None;
        return;
    }

    apply_layout_indices(
        layout_kind,
        &mut state.windows,
        &visible_indices,
        output_geometry,
        bar_height,
        state.mfact,
        state.nmaster,
        crate::config::GAPS_INNER,
        crate::config::GAPS_OUTER,
    );

    finish_layout_animation(state, &previous_geometries, now);
    crate::telemetry::set_active_layout(&state.layout);
    crate::telemetry::record_latency_us(
        "wm.recompute_layout",
        now.elapsed().as_micros().min(u64::MAX as u128) as u64,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_test_state() -> ShellState {
        let mut s = ShellState::new();
        s.windows.push(WindowEntry {
            id: 1,
            title: "Win 1".to_string(),
            app_id: "app1".to_string(),
            tag: 1,
            geometry: [0, 0, 0, 0],
            floating: false,
            fullscreen: false,
            focused: false,
            visible: true,
            floating_geometry: None,
            output_name: String::new(),
            scratchpad: false,
            ..WindowEntry::default()
        });
        s.windows.push(WindowEntry {
            id: 2,
            title: "Win 2".to_string(),
            app_id: "app2".to_string(),
            tag: 2,
            geometry: [0, 0, 0, 0],
            floating: false,
            fullscreen: false,
            focused: false,
            visible: true,
            floating_geometry: None,
            output_name: String::new(),
            scratchpad: false,
            ..WindowEntry::default()
        });
        s
    }

    #[test]
    fn test_tag_visibility_and_mru_focus() {
        let mut s = make_test_state();
        let obs = Arc::new(ObserverHub::new());

        push_focus(&mut s.focus_stack, 1);
        push_focus(&mut s.focus_stack, 2);

        s.active_tags = 1;
        update_focus(&mut s, &obs, None);
        assert_eq!(s.focused_id, 1, "Win 1 should be focused on tag 1");

        s.active_tags = 2;
        update_focus(&mut s, &obs, None);
        assert_eq!(s.focused_id, 2, "Win 2 should be focused on tag 2");
    }

    #[test]
    fn test_recompute_layout_updates_geometries() {
        let mut s = make_test_state();
        s.active_tags = 1 | 2;
        recompute_layout(&mut s, [0, 0, 1920, 1080], 24);

        assert_eq!(s.windows[0].geometry, [0, 24, 1056, 1056]);
        assert_eq!(s.windows[1].geometry, [1056, 24, 864, 1056]);
    }

    #[test]
    fn test_relayout_starts_eased_geometry_transition() {
        let mut s = ShellState::new();
        s.windows.push(WindowEntry {
            id: 1,
            title: "Animated".into(),
            app_id: "animated".into(),
            tag: 1,
            geometry: [300, 200, 500, 400],
            floating: false,
            fullscreen: false,
            focused: true,
            visible: true,
            floating_geometry: None,
            output_name: String::new(),
            scratchpad: false,
            ..WindowEntry::default()
        });
        recompute_layout(&mut s, [0, 0, 1920, 1080], 24);
        let target = s.windows[0].geometry;
        let half = s.animated_geometry(
            &s.windows[0],
            std::time::Instant::now() + std::time::Duration::from_millis(40),
        );
        assert_eq!(s.animation_from[0].1, [300, 200, 500, 400]);
        assert_ne!(half, target);
        assert!(half[0] > target[0] && half[0] < 300);
        assert!(half[1] > target[1] && half[1] < 200);
    }

    #[test]
    fn client_geometry_insets_bordered_windows_only() {
        let slot = [100, 200, 800, 600];
        let bw = crate::config::BORDER_WIDTH as i32;
        assert_eq!(
            client_geometry(slot, false),
            [100 + bw, 200 + bw, 800 - 2 * bw, 600 - 2 * bw]
        );
        assert_eq!(client_geometry(slot, true), slot);
    }

    #[test]
    fn multi_output_layout_partitions_windows_by_output() {
        let mut s = make_test_state();
        s.windows[0].output_name = "DP-1".into();
        s.windows[1].tag = 1;
        s.windows[1].output_name = "HDMI-A-1".into();
        s.outputs = vec![
            crate::OutputLayoutInfo {
                name: "DP-1".into(),
                rect: [0, 0, 1920, 1080],
                work_area: None,
            },
            crate::OutputLayoutInfo {
                name: "HDMI-A-1".into(),
                rect: [1920, 0, 1280, 1024],
                work_area: None,
            },
        ];
        recompute_current_layout(&mut s);
        assert_eq!(s.windows[0].geometry, [0, 24, 1920, 1056]);
        assert_eq!(s.windows[1].geometry, [1920, 0, 1280, 1024]);
    }

    #[test]
    fn fullscreen_uses_full_output_rect_despite_work_area() {
        let mut s = make_test_state();
        s.outputs = vec![crate::OutputLayoutInfo {
            name: "eDP-1".into(),
            rect: [0, 0, 1920, 1080],
            work_area: Some([0, 24, 1920, 1056]),
        }];
        s.windows[0].fullscreen = true;
        recompute_current_layout(&mut s);
        assert_eq!(s.windows[0].geometry, [0, 0, 1920, 1080]);
    }
}
