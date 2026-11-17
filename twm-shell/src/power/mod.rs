pub mod scratchpad;

pub const GAME_DEBOUNCE: std::time::Duration = std::time::Duration::from_secs(3);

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
pub fn pause_clients(pids: &[i32]) -> Vec<i32> {
    use nix::{
        sys::signal::{kill, Signal},
        unistd::Pid,
    };
    pids.iter()
        .copied()
        .filter(|pid| {
            *pid > 1
                && *pid != std::process::id() as i32
                && kill(Pid::from_raw(*pid), Signal::SIGSTOP).is_ok()
        })
        .collect()
}

pub fn resume_clients(pids: &[i32]) {
    use nix::{
        sys::signal::{kill, Signal},
        unistd::Pid,
    };
    for pid in pids
        .iter()
        .copied()
        .filter(|pid| *pid > 1 && *pid != std::process::id() as i32)
    {
        let _ = kill(Pid::from_raw(pid), Signal::SIGCONT);
    }
}
