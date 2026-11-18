//! Window manager core: Tag bitmask system, focus stack, and layout dispatch.
//!
//! # 9-Tag Bitmask System
//! - Tags 1..=9 correspond to bits `1 << 0` through `1 << 8`.
//! - Each window has a `tag` bitmask indicating which tag(s) it belongs to.
//! - The compositor maintains `active_tags` representing the active view mask.
//! - A window is visible if `(window.tag & active_tags) != 0`.
//!
//! # Focus Stack
//! - Tracks most recently used (MRU) focus history.
//! - When switching tags or closing windows, focus automatically falls back
//!   to the top-most visible window in the MRU stack.

pub mod layout;

use crate::ipc::observer::{ObserverHub, TwmEvent};
use crate::{ShellState, WindowEntry};
pub use layout::LayoutKind;
use std::sync::Arc;

/// Check if a window is visible under the given active tag mask.
pub fn is_window_visible(window_tag_mask: u32, active_tag_mask: u32) -> bool {
    (window_tag_mask & active_tag_mask) != 0
}

/// Convert a 1-based tag number (1..=9) to a bitmask `1 << (tag - 1)`.
/// If `tag > 9`, it is assumed to already be a bitmask.
pub fn tag_to_mask(tag: u32) -> u32 {
    if (1..=9).contains(&tag) {
        1 << (tag - 1)
    } else {
        tag
    }
}

/// Push a window ID to the top of the MRU focus stack.
pub fn push_focus(focus_stack: &mut Vec<u32>, id: u32) {
    focus_stack.retain(|&x| x != id);
    focus_stack.insert(0, id);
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
            if is_window_visible(w.tag, active_tags) {
                return Some(id);
            }
        }
    }
    // Fallback: first visible window in windows list
    windows
        .iter()
        .find(|w| is_window_visible(w.tag, active_tags))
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
        let mut title = String::new();
        for w in state.windows.iter_mut() {
            if w.id == id {
                w.focused = true;
                title = w.title.clone();
            } else {
                w.focused = false;
            }
        }
        if prev_focused != id {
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

/// Recompute geometries and visibility for all windows in `ShellState`.
pub fn recompute_layout(state: &mut ShellState, output_geometry: [i32; 4], bar_height: u32) {
    let now = std::time::Instant::now();
    let previous_geometries: Vec<(u32, [i32; 4])> = state
        .windows
        .iter()
        .map(|window| (window.id, state.animated_geometry(window, now)))
        .collect();
    let layout_kind: LayoutKind = state.layout.parse().unwrap_or(LayoutKind::Tile);

    // Update visibility flags
    for w in state.windows.iter_mut() {
        w.visible = is_window_visible(w.tag, state.active_tags);
    }

    // Collect visible windows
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

    let visible_refs: Vec<&WindowEntry> =
        visible_indices.iter().map(|&i| &state.windows[i]).collect();

    let computed_geometries = layout::calculate_geometries(
        layout_kind,
        &visible_refs,
        output_geometry,
        bar_height,
        state.mfact,
        state.nmaster,
    );

    for (slot, &win_idx) in visible_indices.iter().enumerate() {
        state.windows[win_idx].geometry = computed_geometries[slot];
    }

    state.animation_from = state
        .windows
        .iter()
        .filter_map(|window| {
            let from = previous_geometries
                .iter()
                .find(|(id, _)| *id == window.id)?
                .1;
            (from != window.geometry).then_some((window.id, from))
        })
        .collect();
    state.animation_started = (!state.animation_from.is_empty()).then_some(now);

    state.pending_configures = true;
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
            tag: 1, // tag 1
            geometry: [0, 0, 0, 0],
            floating: false,
            fullscreen: false,
            focused: false,
            visible: true,
            floating_geometry: None,
        });
        s.windows.push(WindowEntry {
            id: 2,
            title: "Win 2".to_string(),
            app_id: "app2".to_string(),
            tag: 2, // tag 2 (bitmask 2)
            geometry: [0, 0, 0, 0],
            floating: false,
            fullscreen: false,
            focused: false,
            visible: true,
            floating_geometry: None,
        });
        s
    }

    #[test]
    fn test_tag_visibility_and_mru_focus() {
        let mut s = make_test_state();
        let obs = Arc::new(ObserverHub::new());

        // Both windows in focus stack: [2, 1]
        push_focus(&mut s.focus_stack, 1);
        push_focus(&mut s.focus_stack, 2);

        // When active_tags = 1 (tag 1 only)
        s.active_tags = 1;
        update_focus(&mut s, &obs, None);
        assert_eq!(s.focused_id, 1, "Win 1 should be focused on tag 1");

        // Switch to tag 2
        s.active_tags = 2;
        update_focus(&mut s, &obs, None);
        assert_eq!(s.focused_id, 2, "Win 2 should be focused on tag 2");
    }

    #[test]
    fn test_recompute_layout_updates_geometries() {
        let mut s = make_test_state();
        s.active_tags = 1 | 2; // both tags active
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
        });
        recompute_layout(&mut s, [0, 0, 1920, 1080], 24);
        let target = s.windows[0].geometry;
        let half = s.animated_geometry(
            &s.windows[0],
            std::time::Instant::now() + std::time::Duration::from_millis(80),
        );
        assert_eq!(s.animation_from[0].1, [300, 200, 500, 400]);
        assert_ne!(half, target);
        assert!(half[0] > target[0] && half[0] < 300);
        assert!(half[1] > target[1] && half[1] < 200);
    }
}
