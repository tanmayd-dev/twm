//! Wayland window swallowing via Linux `/proc/<pid>/stat` process-tree inspection.
//!
//! When a GUI window maps whose ancestor process is a mapped terminal window
//! (e.g. `foot`, `kitty`, `alacritty`, `wezterm`, `ghostty`, `st`), the terminal
//! window is temporarily hidden (`swallowed_by = Some(child_id)`) and the child
//! inherits its tag, output, and tiling slot. When the child closes, the
//! terminal is unswallowed and refocused.

use crate::{ShellState, WindowEntry};

/// Read the parent PID (`ppid`) of `pid` from `/proc/<pid>/stat` using a reusable buffer.
fn read_ppid_buf(pid: i32, buf: &mut String) -> Option<i32> {
    use std::io::Read;
    if pid <= 1 {
        return None;
    }
    let path = format!("/proc/{pid}/stat");
    let mut f = std::fs::File::open(path).ok()?;
    buf.clear();
    f.read_to_string(buf).ok()?;
    // Field 2 (comm) is wrapped in parentheses and may contain spaces or ')'.
    // Find the last ')' so we parse fields 3+ safely.
    let after_comm = buf.rsplit_once(')')?.1.trim_start();
    // Fields after ')': state (0), ppid (1), ...
    let mut fields = after_comm.split_whitespace();
    let _state = fields.next()?;
    let ppid = fields.next()?.parse::<i32>().ok()?;
    (ppid > 0).then_some(ppid)
}

/// Read the parent PID (`ppid`) of `pid` from `/proc/<pid>/stat`.
pub fn read_ppid(pid: i32) -> Option<i32> {
    let mut buf = String::with_capacity(256);
    read_ppid_buf(pid, &mut buf)
}

/// Collect ancestor PIDs of `pid` (excluding `pid` itself) up to PID 1.
pub fn ancestor_pids(pid: i32) -> Vec<i32> {
    let mut ancestors = Vec::with_capacity(8);
    let mut buf = String::with_capacity(256);
    let mut current = pid;
    for _ in 0..32 {
        let Some(ppid) = read_ppid_buf(current, &mut buf) else {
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

#[inline]
fn contains_ignore_ascii_case(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    let h = haystack.as_bytes();
    let n = needle.as_bytes();
    if n.len() > h.len() {
        return false;
    }
    h.windows(n.len()).any(|w| w.eq_ignore_ascii_case(n))
}

#[inline]
fn ends_with_dot_term_ignore_ascii_case(app_id: &str, term: &str) -> bool {
    if app_id.len() <= term.len() {
        return false;
    }
    let split = app_id.len() - term.len();
    app_id.as_bytes()[split - 1] == b'.' && app_id[split..].eq_ignore_ascii_case(term)
}

/// Return true if `app_id` matches one of the configured terminal identifiers
/// or a `swallow` window rule.
pub fn is_terminal_swallower(app_id: &str, title: &str) -> bool {
    for rule in crate::config::WINDOW_RULES {
        if rule.swallow == Some(true)
            && (contains_ignore_ascii_case(app_id, rule.matcher)
                || contains_ignore_ascii_case(title, rule.matcher))
        {
            return true;
        }
    }
    !app_id.is_empty()
        && crate::config::SWALLOW_TERMINALS.iter().any(|term| {
            app_id.eq_ignore_ascii_case(term) || ends_with_dot_term_ignore_ascii_case(app_id, term)
        })
}

fn is_swallow_excluded(app_id: &str, title: &str) -> bool {
    if crate::config::SWALLOW_EXCLUDE.iter().any(|ex| {
        !ex.is_empty()
            && (contains_ignore_ascii_case(app_id, ex) || contains_ignore_ascii_case(title, ex))
    }) {
        return true;
    }
    crate::config::WINDOW_RULES.iter().any(|rule| {
        rule.swallow == Some(false)
            && (contains_ignore_ascii_case(app_id, rule.matcher)
                || contains_ignore_ascii_case(title, rule.matcher))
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
    if !crate::config::SWALLOW_ENABLE || ancestors.is_empty() {
        return false;
    }
    if is_terminal_swallower(&new_entry.app_id, &new_entry.title)
        || is_swallow_excluded(&new_entry.app_id, &new_entry.title)
    {
        return false;
    }

    let is_candidate = |w: &WindowEntry| -> bool {
        w.id != new_entry.id
            && w.swallowed_by.is_none()
            && !w.scratchpad
            && w.pid.is_some_and(|p| ancestors.contains(&p))
            && is_terminal_swallower(&w.app_id, &w.title)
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
    if !crate::config::SWALLOW_ENABLE {
        return false;
    }
    let Some(pid) = new_entry.pid else {
        return false;
    };
    if is_terminal_swallower(&new_entry.app_id, &new_entry.title)
        || is_swallow_excluded(&new_entry.app_id, &new_entry.title)
    {
        return false;
    }
    let has_terminal = state.windows.iter().any(|w| {
        w.id != new_entry.id
            && w.swallowed_by.is_none()
            && !w.scratchpad
            && w.pid.is_some()
            && is_terminal_swallower(&w.app_id, &w.title)
    });
    if !has_terminal {
        return false;
    }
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
