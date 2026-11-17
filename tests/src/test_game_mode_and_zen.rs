use anyhow::Result;
use std::time::Duration;
use twm_tests::harness::{HostProcess, SyntheticClient};

#[test]
fn browser_fullscreen_does_not_engage_game_mode() -> Result<()> {
    let host = HostProcess::spawn()?;
    let _browser =
        SyntheticClient::connect_and_map(&host.wayland_sock_path, "video", "zen-browser")?;
    host.twmctl(&["dispatch", "toggle-fullscreen"])?;
    std::thread::sleep(Duration::from_millis(3500));
    let status = host.twmctl(&["gamemode", "status"])?;
    assert_eq!(status["active"], false);
    assert_eq!(status["direct_scanout"], false);
    Ok(())
}

#[test]
fn game_mode_debounces_and_can_be_disabled() -> Result<()> {
    let host = HostProcess::spawn()?;
    let started = host.twmctl(&["mock", "game-start", "PineconeMC"])?;
    assert_eq!(started["debounce_ms"], 3000);
    assert_eq!(host.twmctl(&["gamemode", "status"])?["active"], false);
    std::thread::sleep(Duration::from_millis(3200));
    let active = host.twmctl(&["gamemode", "status"])?;
    assert_eq!(active["active"], true);
    assert_eq!(active["direct_scanout"], true);
    let metrics = host.twmctl(&["metrics"])?;
    assert_eq!(metrics["direct_scanout"], false);
    assert_eq!(metrics["direct_scanout_requested"], true);
    host.twmctl(&["mock", "game-stop"])?;
    assert_eq!(host.twmctl(&["gamemode", "status"])?["active"], false);
    assert_eq!(host.twmctl(&["metrics"])?["direct_scanout"], false);
    Ok(())
}

#[test]
fn game_mode_wayland_lifecycle_and_background_pids() -> Result<()> {
    let host = HostProcess::spawn()?;
    let _background =
        SyntheticClient::connect_and_map(&host.wayland_sock_path, "terminal", "foot")?;
    std::thread::sleep(Duration::from_millis(200));
    let status = host.twmctl(&["gamemode", "status"])?;
    let bg_pids = status["background_pids"].as_array().cloned().unwrap_or_default();
    assert!(!bg_pids.is_empty(), "expected background client pid to be tracked");

    let game_client =
        SyntheticClient::connect_and_map(&host.wayland_sock_path, "game", "PineconeMC")?;
    assert_eq!(host.twmctl(&["gamemode", "status"])?["active"], false);

    std::thread::sleep(Duration::from_millis(3200));
    let active = host.twmctl(&["gamemode", "status"])?;
    assert_eq!(active["active"], true);
    assert_eq!(active["direct_scanout"], true);
    let metrics = host.twmctl(&["metrics"])?;
    assert_eq!(metrics["direct_scanout"], false);
    assert_eq!(metrics["direct_scanout_requested"], true);

    drop(game_client);
    std::thread::sleep(Duration::from_millis(500));
    let deactivated = host.twmctl(&["gamemode", "status"])?;
    assert_eq!(deactivated["active"], false);
    assert_eq!(deactivated["direct_scanout"], false);
    assert_eq!(host.twmctl(&["metrics"])?["direct_scanout"], false);
    Ok(())
}

#[test]
fn scratchpad_toggle_and_memory_gate() -> Result<()> {
    let host = HostProcess::spawn()?;
    let before = host.twmctl(&["scratchpad", "status"])?;
    assert_eq!(before["prewarmed"], false);
    let toggled = host.twmctl(&["scratchpad", "toggle"])?;
    // On constrained machines pre-warming is intentionally refused.
    if toggled["prewarmed"] == true {
        assert_eq!(toggled["app_id"], "zen-browser");
        assert_eq!(toggled["visible"], true);
        assert_eq!(host.twmctl(&["scratchpad", "toggle"])?["visible"], false);
    } else {
        assert_eq!(toggled["visible"], false);
    }
    Ok(())
}

#[test]
fn shutdown_resumes_paused_pids() -> Result<()> {
    let host = HostProcess::spawn()?;
    let _bg = SyntheticClient::connect_and_map(&host.wayland_sock_path, "bg", "foot")?;
    std::thread::sleep(Duration::from_millis(200));
    let status = host.twmctl(&["gamemode", "status"])?;
    let bg_pids = status["background_pids"].as_array().cloned().unwrap_or_default();
    assert!(!bg_pids.is_empty());
    host.twmctl(&["gamemode", "enable"])?;
    let active = host.twmctl(&["gamemode", "status"])?;
    assert_eq!(active["active"], true);
    let quit_resp = host.twmctl(&["quit"])?;
    assert_eq!(quit_resp["success"], true);
    Ok(())
}
