//! Wayland window swallowing via Linux `/proc/<pid>/stat` process-tree inspection.
//!
//! When a GUI window maps whose ancestor process is a mapped terminal window
//! (e.g. `foot`, `kitty`, `alacritty`, `wezterm`, `ghostty`, `st`), the terminal
//! window is temporarily hidden (`swallowed_by = Some(child_id)`) and the child
//! inherits its tag, output, and tiling slot. When the child closes, the
//! terminal is unswallowed and refocused.

use crate::config::RuntimeConfig;
use crate::{ShellState, WindowEntry};

/// Read the parent PID (`ppid`) of `pid` from `/proc/<pid>/stat`.
pub fn read_ppid(pid: i32) -> Option<i32> {
    if pid <= 1 {
        return None;
    }
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // Field 2 (comm) is wrapped in parentheses and may contain spaces or ')'.
    // Find the last ')' so we parse fields 3+ safely.
    let after_comm = stat.rsplit_once(')')?.1.trim_start();
    // Fields after ')': state (0), ppid (1), ...
    let mut fields = after_comm.split_whitespace();
    let _state = fields.next()?;
    let ppid = fields.next()?.parse::<i32>().ok()?;
    (ppid > 0).then_some(ppid)
}

/// Collect ancestor PIDs of `pid` (excluding `pid` itself) up to PID 1.
pub fn ancestor_pids(pid: i32) -> Vec<i32> {
    let mut ancestors = Vec::new();
    let mut current = pid;
    for _ in 0..32 {
        let Some(ppid) = read_ppid(current) else {
            break;
        };
        if ppid <= 1 || ppid == current || ancestors.contains(&ppid) {
            break;
        }
        ancestors.push(ppid);
        current = ppid;
    }
    ancestors
}

/// Return true if `app_id` matches one of the configured terminal identifiers
/// or a `swallow` window rule.
pub fn is_terminal_swallower(app_id: &str, title: &str, cfg: &RuntimeConfig) -> bool {
    let app_lower = app_id.to_ascii_lowercase();
    let title_lower = title.to_ascii_lowercase();
    for rule in &cfg.window_rules {
        let m = rule.matcher.to_ascii_lowercase();
        if (app_lower.contains(&m) || title_lower.contains(&m)) && rule.swallow == Some(true) {
            return true;
        }
    }
    !app_lower.is_empty()
        && cfg
            .swallow_terminals
            .iter()
            .any(|term| app_lower == *term || app_lower.ends_with(&format!(".{term}")))
}

fn is_swallow_excluded(app_id: &str, title: &str, cfg: &RuntimeConfig) -> bool {
    let app_lower = app_id.to_ascii_lowercase();
    let title_lower = title.to_ascii_lowercase();
    if cfg
        .swallow_exclude
        .iter()
        .any(|ex| !ex.is_empty() && (app_lower.contains(ex) || title_lower.contains(ex)))
    {
        return true;
    }
    cfg.window_rules.iter().any(|rule| {
        let m = rule.matcher.to_ascii_lowercase();
        rule.swallow == Some(false) && (app_lower.contains(&m) || title_lower.contains(&m))
    })
}

/// Attempt to swallow a mapped terminal window when `new_entry` maps.
///
/// Uses `ancestors` of `new_entry.pid` to locate an unswallowed terminal window.
/// If found, marks that terminal `swallowed_by = Some(new_entry.id)`, copies its
/// workspace tag / output / floating state to `new_entry`, and inserts `new_entry`
/// at the terminal's slot in `state.windows`. Returns `true` if swallowed.
pub fn try_swallow_with_ancestors(
    state: &mut ShellState,
    new_entry: &mut WindowEntry,
    ancestors: &[i32],
) -> bool {
    if !state.runtime_config.swallow_enable || ancestors.is_empty() {
        return false;
    }
    if is_terminal_swallower(&new_entry.app_id, &new_entry.title, &state.runtime_config)
        || is_swallow_excluded(&new_entry.app_id, &new_entry.title, &state.runtime_config)
    {
        return false;
    }

    let is_candidate = |w: &WindowEntry| -> bool {
        w.id != new_entry.id
            && w.swallowed_by.is_none()
            && !w.scratchpad
            && w.pid.is_some_and(|p| ancestors.contains(&p))
            && is_terminal_swallower(&w.app_id, &w.title, &state.runtime_config)
    };

    // Prefer the currently focused terminal (important for footclient/foot --server
    // where multiple terminal windows share the daemon PID), then MRU focus stack.
    let target_id = if let Some(focused) = state
        .windows
        .iter()
        .find(|w| w.id == state.focused_id && is_candidate(w))
    {
        Some(focused.id)
    } else {
        state
            .focus_stack
            .iter()
            .copied()
            .find(|&fid| state.windows.iter().any(|w| w.id == fid && is_candidate(w)))
            .or_else(|| state.windows.iter().find(|w| is_candidate(w)).map(|w| w.id))
    };

    let Some(swallower_id) = target_id else {
        return false;
    };
    let Some(idx) = state.windows.iter().position(|w| w.id == swallower_id) else {
        return false;
    };

    state.windows[idx].swallowed_by = Some(new_entry.id);
    new_entry.tag = state.windows[idx].tag;
    new_entry.output_name = state.windows[idx].output_name.clone();
    new_entry.floating = state.windows[idx].floating;
    state.windows.insert(idx, new_entry.clone());
    true
}

/// Convenience wrapper that reads `/proc/<pid>/stat` ancestors for `new_entry.pid`.
pub fn try_swallow_on_map(state: &mut ShellState, new_entry: &mut WindowEntry) -> bool {
    let Some(pid) = new_entry.pid else {
        return false;
    };
    let started = std::time::Instant::now();
    let ancestors = ancestor_pids(pid);
    let swallowed = try_swallow_with_ancestors(state, new_entry, &ancestors);
    crate::telemetry::record_latency_us(
        "wm.swallow_lookup",
        started.elapsed().as_micros().min(u64::MAX as u128) as u64,
    );
    if swallowed {
        crate::telemetry::inc("feature.wm.swallow_triggered");
    }
    swallowed
}

/// Restore any terminal window(s) swallowed by `closed_id`.
/// Returns the ID of the first restored terminal so focus can return to it.
pub fn unswallow_on_close(state: &mut ShellState, closed_id: u32) -> Option<u32> {
    let mut restored_id = None;
    for w in &mut state.windows {
        if w.swallowed_by == Some(closed_id) {
            w.swallowed_by = None;
            if restored_id.is_none() {
                restored_id = Some(w.id);
            }
        }
    }
    if restored_id.is_some() {
        crate::telemetry::inc("feature.wm.swallow_restored");
    }
    restored_id
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_ppid_works_for_current_process() {
        let pid = std::process::id() as i32;
        let ppid = read_ppid(pid);
        assert!(ppid.is_some());
        assert!(ppid.unwrap() > 0);
        let ancestors = ancestor_pids(pid);
        assert!(!ancestors.is_empty());
        assert_eq!(ancestors[0], ppid.unwrap());
    }

    #[test]
    fn swallow_and_unswallow_restores_terminal_and_inherits_slot() {
        let mut state = ShellState::new();
        state.active_tags = 1 << 2; // tag 3
        state.windows.push(WindowEntry {
            id: 1,
            title: "foot".into(),
            app_id: "foot".into(),
            tag: 1 << 2,
            visible: true,
            pid: Some(4242),
            ..WindowEntry::default()
        });
        state.focused_id = 1;

        let mut child = WindowEntry {
            id: 2,
            title: "opencode".into(),
            app_id: "opencode".into(),
            tag: 1,
            visible: true,
            pid: Some(4300),
            ..WindowEntry::default()
        };

        assert!(try_swallow_with_ancestors(&mut state, &mut child, &[4299, 4242, 1]));
        assert_eq!(state.windows.len(), 2);
        // Child took slot 0, terminal is at slot 1 and swallowed
        assert_eq!(state.windows[0].id, 2);
        assert_eq!(state.windows[0].tag, 1 << 2);
        assert_eq!(state.windows[1].id, 1);
        assert_eq!(state.windows[1].swallowed_by, Some(2));
        assert!(!crate::wm::is_entry_visible(&state.windows[1], state.active_tags));

        // Closing child unswallows terminal
        state.windows.retain(|w| w.id != 2);
        let restored = unswallow_on_close(&mut state, 2);
        assert_eq!(restored, Some(1));
        assert_eq!(state.windows[0].swallowed_by, None);
        assert!(crate::wm::is_entry_visible(&state.windows[0], state.active_tags));
    }
}
