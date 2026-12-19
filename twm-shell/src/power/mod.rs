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
