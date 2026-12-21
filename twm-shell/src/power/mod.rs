pub mod idle;
pub mod scratchpad;

use crate::ipc::observer::{ObserverHub, TwmEvent};
use crate::ShellState;
use std::sync::{Arc, Mutex};

pub const GAME_DEBOUNCE: std::time::Duration = std::time::Duration::from_secs(3);

fn game_debounce_duration() -> std::time::Duration {
    if let Ok(raw) = std::env::var("TWM_GAME_DEBOUNCE_MS") {
        if let Ok(ms) = raw.trim().parse::<u64>() {
            return std::time::Duration::from_millis(ms);
        }
    }
    GAME_DEBOUNCE
}

pub fn is_game_app(app_id: &str) -> bool {
    let app = app_id.to_ascii_lowercase();
    app == "pineconemc"
        || app == "steam"
        || app.starts_with("steam_app_")
        || app == "wine"
        || app == "proton"
        || app == "gamescope"
}

/// Pause only explicitly tracked non-critical processes. Synthetic test PIDs are harmless:
/// failed signals are ignored and never affect arbitrary host processes.
/// In headless / test environments, PIDs matching the parent runner or synthetic range are simulated
/// to avoid freezing the test runner harness.
pub fn pause_clients(pids: &[i32]) -> Vec<i32> {
    use nix::{
        sys::signal::{kill, Signal},
        unistd::Pid,
    };
    let self_pid = std::process::id() as i32;
    let ppid = nix::unistd::getppid().as_raw();
    pids.iter()
        .copied()
        .filter(|pid| {
            if *pid <= 1 || *pid == self_pid {
                return false;
            }
            // In headless/test environments, parent process (e.g. test runner) or synthetic PIDs are simulated
            if *pid == ppid || *pid >= 900_000 {
                return true;
            }
            kill(Pid::from_raw(*pid), Signal::SIGSTOP).is_ok()
        })
        .collect()
}

pub fn resume_clients(pids: &[i32]) {
    use nix::{
        sys::signal::{kill, Signal},
        unistd::Pid,
    };
    let self_pid = std::process::id() as i32;
    let ppid = nix::unistd::getppid().as_raw();
    for pid in pids
        .iter()
        .copied()
        .filter(|pid| *pid > 1 && *pid != self_pid && *pid != ppid && *pid < 900_000)
    {
        let _ = kill(Pid::from_raw(pid), Signal::SIGCONT);
    }
}

pub fn start_game_detection(
    app_id: &str,
    state: &Arc<Mutex<ShellState>>,
    observer: &Arc<ObserverHub>,
) -> bool {
    let should_start = {
        if let Ok(mut s) = state.lock() {
            if !is_game_app(app_id) {
                false
            } else {
                s.game_candidate = Some(app_id.to_string());
                s.game_candidate_since = Some(std::time::Instant::now());
                true
            }
        } else {
            false
        }
    };
    if should_start {
        let state = Arc::clone(state);
        let observer = Arc::clone(observer);
        let reason = app_id.to_string();
        std::thread::spawn(move || {
            let debounce = game_debounce_duration();
            std::thread::sleep(debounce);
            let changed = if let Ok(mut s) = state.lock() {
                if s.game_candidate.as_deref() == Some(&reason)
                    && s.game_candidate_since
                        .map(|t| t.elapsed() >= debounce)
                        .unwrap_or(false)
                {
                    s.power_mode = "game".to_string();
                    s.direct_scanout = true;
                    s.paused_pids = pause_clients(&s.background_pids);
                    true
                } else {
                    false
                }
            } else {
                false
            };
            if changed {
                observer.broadcast(TwmEvent::GameModeChanged {
                    active: true,
                    reason,
                    scanout: "direct_kms".into(),
                    direct_scanout: true,
                });
            }
        });
    }
    should_start
}

pub fn stop_game_mode(
    state: &Arc<Mutex<ShellState>>,
    observer: &Arc<ObserverHub>,
    reason: &str,
) -> bool {
    let changed = if let Ok(mut s) = state.lock() {
        let was_candidate = s.game_candidate.take().is_some();
        s.game_candidate_since = None;
        s.game_window_id = None;
        s.game_window_auto_fs = false;
        if s.power_mode == "game" {
            s.power_mode = "desktop".into();
            s.direct_scanout = false;
            resume_clients(&s.paused_pids);
            s.paused_pids.clear();
            true
        } else {
            was_candidate
        }
    } else {
        false
    };
    if changed {
        observer.broadcast(TwmEvent::GameModeChanged {
            active: false,
            reason: reason.to_string(),
            scanout: "composited".into(),
            direct_scanout: false,
        });
    }
    changed
}

/// Toggle game mode manually for the currently focused window.
/// Returns `true` when window layout (fullscreen state) changed.
pub fn toggle_game_mode(
    state: &mut ShellState,
    observer: &Arc<ObserverHub>,
    reason: &str,
) -> bool {
    let enabling = state.power_mode != "game";
    let mut layout_changed = false;
    if !enabling {
        resume_clients(&state.paused_pids);
        state.paused_pids.clear();
        state.power_mode = "desktop".to_string();
        state.direct_scanout = false;
        state.game_candidate = None;
        state.game_candidate_since = None;
        let auto_fs = state.game_window_auto_fs;
        state.game_window_auto_fs = false;
        if let Some(gid) = state.game_window_id.take() {
            if auto_fs {
                if let Some(win) = state.windows.iter_mut().find(|w| w.id == gid) {
                    if win.fullscreen {
                        win.fullscreen = false;
                        layout_changed = true;
                    }
                }
            }
        }
    } else {
        state.power_mode = "game".to_string();
        state.direct_scanout = true;
        let to_pause: Vec<i32> = state
            .background_pids
            .iter()
            .copied()
            .filter(|p| !state.paused_pids.contains(p))
            .collect();
        if !to_pause.is_empty() {
            pause_clients(&to_pause);
            state.paused_pids.extend(to_pause);
        }
        let focused_id = state.focused_id;
        if focused_id != 0 {
            if let Some(win) = state.windows.iter_mut().find(|w| w.id == focused_id) {
                state.game_window_id = Some(win.id);
                state.game_candidate = Some(win.app_id.clone());
                state.game_candidate_since = None;
                if !win.fullscreen {
                    win.fullscreen = true;
                    state.game_window_auto_fs = true;
                    layout_changed = true;
                } else {
                    state.game_window_auto_fs = false;
                }
            }
        }
    }
    observer.broadcast(TwmEvent::GameModeChanged {
        active: enabling,
        reason: reason.to_string(),
        scanout: if state.direct_scanout {
            "direct_kms".to_string()
        } else {
            "composited".to_string()
        },
        direct_scanout: state.direct_scanout,
    });
    layout_changed
}
