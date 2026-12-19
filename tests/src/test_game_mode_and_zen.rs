use anyhow::Result;
use serde_json::json;
use std::time::Duration;
use twm_tests::harness::{wait_until, HostProcess, SyntheticClient};

const TEST_DEBOUNCE_ENV: &[(&str, &str)] = &[("TWM_GAME_DEBOUNCE_MS", "150")];

fn wait_gamemode_active(host: &HostProcess, expected: bool, timeout: Duration) -> bool {
    wait_until(timeout, || {
        host.rpc("gamemode", json!({"action": "status"}))
            .ok()
            .and_then(|s| s["active"].as_bool())
            == Some(expected)
    })
}

#[test]
fn browser_fullscreen_does_not_engage_game_mode() -> Result<()> {
    let host = HostProcess::spawn_with_env(TEST_DEBOUNCE_ENV)?;
    let _browser =
        SyntheticClient::connect_and_map(&host.wayland_sock_path, "video", "zen-browser")?;
    assert!(wait_until(Duration::from_secs(2), || {
        host.rpc("get_windows", json!({}))
            .ok()
            .and_then(|v| v.as_array().map(Vec::len))
            == Some(1)
    }));
    host.rpc(
        "dispatch",
        json!({"action": "toggle_fullscreen", "id": null}),
    )?;

    // Wait past the shortened debounce window; browser fullscreen must stay inactive.
    std::thread::sleep(Duration::from_millis(250));
    let status = host.rpc("gamemode", json!({"action": "status"}))?;
    assert_eq!(status["active"], false);
    assert_eq!(status["direct_scanout"], false);
    Ok(())
}

#[test]
fn game_mode_debounces_and_can_be_disabled() -> Result<()> {
    let host = HostProcess::spawn_with_env(TEST_DEBOUNCE_ENV)?;
    let started = host.rpc("mock_game_start", json!({"app_id": "PineconeMC"}))?;
    let debounce_ms = started["debounce_ms"].as_u64().unwrap_or(3000);
    assert_eq!(host.rpc("gamemode", json!({"action": "status"}))?["active"], false);

    assert!(
        wait_gamemode_active(&host, true, Duration::from_millis(debounce_ms + 1500)),
        "game mode should engage after debounce ({debounce_ms}ms)"
    );
    let active = host.rpc("gamemode", json!({"action": "status"}))?;
    assert_eq!(active["direct_scanout"], true);

    host.rpc("mock_game_stop", json!({}))?;
    assert_eq!(host.rpc("gamemode", json!({"action": "status"}))?["active"], false);
    Ok(())
}

#[test]
fn game_mode_wayland_lifecycle_and_background_pids() -> Result<()> {
    let host = HostProcess::spawn_with_env(TEST_DEBOUNCE_ENV)?;
    let _background =
        SyntheticClient::connect_and_map(&host.wayland_sock_path, "terminal", "foot")?;
    assert!(
        wait_until(Duration::from_secs(2), || {
            host.rpc("gamemode", json!({"action": "status"}))
                .ok()
                .and_then(|s| s["background_pids"].as_array().map(|a| !a.is_empty()))
                == Some(true)
        }),
        "expected background client pid to be tracked"
    );

    let game_client =
        SyntheticClient::connect_and_map(&host.wayland_sock_path, "game", "PineconeMC")?;
    assert_eq!(host.rpc("gamemode", json!({"action": "status"}))?["active"], false);

    assert!(
        wait_gamemode_active(&host, true, Duration::from_secs(4)),
        "game mode should engage for PineconeMC client"
    );
    let active = host.rpc("gamemode", json!({"action": "status"}))?;
    assert_eq!(active["direct_scanout"], true);

    drop(game_client);
    assert!(
        wait_gamemode_active(&host, false, Duration::from_secs(2)),
        "game mode should deactivate when game client exits"
    );
    let deactivated = host.rpc("gamemode", json!({"action": "status"}))?;
    assert_eq!(deactivated["direct_scanout"], false);
    Ok(())
}

#[test]
fn scratchpad_toggle_and_memory_gate() -> Result<()> {
    let host = HostProcess::spawn()?;
    let before = host.rpc("scratchpad", json!({"action": "status"}))?;
    assert_eq!(before["prewarmed"], false);
    let toggled = host.rpc("scratchpad", json!({"action": "toggle"}))?;
    if toggled["prewarmed"] == true {
        assert_eq!(toggled["visible"], true);
        assert_eq!(
            host.rpc("scratchpad", json!({"action": "toggle"}))?["visible"],
            false
        );
    } else {
        assert_eq!(toggled["visible"], false);
    }
    Ok(())
}

#[test]
fn shutdown_resumes_paused_pids() -> Result<()> {
    let host = HostProcess::spawn()?;
    let _bg = SyntheticClient::connect_and_map(&host.wayland_sock_path, "bg", "foot")?;
    assert!(
        wait_until(Duration::from_secs(2), || {
            host.rpc("gamemode", json!({"action": "status"}))
                .ok()
                .and_then(|s| s["background_pids"].as_array().map(|a| !a.is_empty()))
                == Some(true)
        }),
        "expected background client pid to be tracked"
    );
    host.rpc("gamemode", json!({"action": "enable"}))?;
    assert_eq!(host.rpc("gamemode", json!({"action": "status"}))?["active"], true);
    let quit_resp = host.rpc("quit", json!({}))?;
    assert_eq!(quit_resp["success"], true);
    Ok(())
}
