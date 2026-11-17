//! End-to-end M7 validation across the headless compositor stack.
use anyhow::Result;
use std::{
    os::unix::fs::PermissionsExt,
    process::Command,
    time::{Duration, Instant},
};
use tempfile::tempdir;
use twm_tests::harness::{HostProcess, SyntheticClient};

#[test]
fn test_e2e_full_validation() -> Result<()> {
    let dir = tempdir()?;
    let mock_foot = dir.path().join("foot-mock");
    std::fs::write(&mock_foot, "#!/bin/sh\nexec sleep 300\n")?;
    std::fs::set_permissions(&mock_foot, std::fs::Permissions::from_mode(0o755))?;
    let host = HostProcess::spawn_with_foot(&mock_foot)?;

    let mut first = SyntheticClient::connect_and_map(&host.wayland_sock_path, "terminal", "foot")?;
    std::thread::sleep(Duration::from_millis(50));
    let mut second = SyntheticClient::connect_and_map(&host.wayland_sock_path, "editor", "nvim")?;
    std::thread::sleep(Duration::from_millis(100));
    let windows = host.twmctl(&["get", "windows"])?;
    assert_eq!(windows.as_array().map(Vec::len), Some(2));

    // Exercise the tile, grid, monocle, and floating layout implementations.
    for layout in ["tile", "grid", "monocle", "float"] {
        assert_eq!(
            host.twmctl(&["dispatch", "set-layout", layout])?["success"],
            true
        );
        let scene = host.twmctl(&["inspect-scene"])?;
        let scene_windows = scene["windows"].as_array().unwrap();
        assert_eq!(scene_windows.len(), 2);
        for window in scene_windows {
            let geometry = window["geometry"].as_array().unwrap();
            assert_eq!(geometry.len(), 4);
            assert!(geometry[2].as_i64().unwrap() > 0 && geometry[3].as_i64().unwrap() > 0);
            if layout == "monocle" {
                assert_eq!(window["geometry"], serde_json::json!([0, 24, 1920, 1056]));
            }
        }
        if layout == "tile" {
            assert_eq!(
                scene_windows[0]["geometry"],
                serde_json::json!([0, 24, 1056, 1056])
            );
            assert_eq!(
                scene_windows[1]["geometry"],
                serde_json::json!([1056, 24, 864, 1056])
            );
        }
    }
    host.twmctl(&["dispatch", "set-layout", "tile"])?;

    // Keep two real Wayland connections live over repeated state handoffs.
    for _ in 0..3 {
        host.reload()?;
        let live = host.twmctl(&["get", "windows"])?;
        assert_eq!(live.as_array().map(Vec::len), Some(2));
        first.roundtrip()?;
        second.roundtrip()?;
    }

    // Gamepad modal mode, analog delta, and a radial menu action.
    host.twmctl(&["inject", "gamepad", "BTN_MODE", "1"])?;
    let before = host.twmctl(&["metrics"])?["gamepad"]["cursor"][0]
        .as_f64()
        .unwrap();
    host.twmctl(&["inject", "gamepad", "LEFT_STICK_X", "1"])?;
    let after = host.twmctl(&["metrics"])?["gamepad"]["cursor"][0]
        .as_f64()
        .unwrap();
    assert!(after > before);
    host.twmctl(&["radial-menu", "show"])?;
    host.twmctl(&["radial-menu", "select", "1"])?;
    let focused_id = host.twmctl(&["get", "focus"])?["id"].clone();
    let windows = host.twmctl(&["get", "windows"])?;
    assert_eq!(
        windows
            .as_array()
            .unwrap()
            .iter()
            .find(|w| w["id"] == focused_id)
            .unwrap()["floating"],
        true
    );

    // Tablet coordinate injection is clamped to the focused surface.
    let focused = host.twmctl(&["get", "focus"])?["id"]
        .as_u64()
        .unwrap()
        .to_string();
    host.twmctl(&[
        "dispatch",
        "set-geometry",
        "--id",
        &focused,
        "100",
        "100",
        "800",
        "600",
    ])?;
    host.twmctl(&["dispatch", "toggle-tablet-confinement"])?;
    let tablet = host.twmctl(&["inject", "tablet", "1", "1", "0.8", "0.2", "-0.1"])?;
    assert_eq!(tablet["cursor"], serde_json::json!([900.0, 700.0]));

    // Low battery alert dismisses immediately on charging.
    assert_eq!(
        host.twmctl(&["mock", "battery", "10", "discharging"])?["perimeter_border"],
        true
    );
    assert_eq!(
        host.twmctl(&["mock", "battery", "10", "charging"])?["perimeter_border"],
        false
    );

    // Game mode remains pending during the debounce, then engages and exits.
    let game = SyntheticClient::connect_and_map(
        &host.wayland_sock_path,
        "PineconeMC game",
        "PineconeMC",
    )?;
    assert_eq!(host.twmctl(&["gamemode", "status"])?["active"], false);
    let mut background = Command::new("sleep").arg("30").spawn()?;
    host.twmctl(&["gamemode", "track-pid", &background.id().to_string()])?;
    std::thread::sleep(Duration::from_millis(3100));
    let active = host.twmctl(&["gamemode", "status"])?;
    assert_eq!(active["active"], true);
    assert!(active["paused_pids"]
        .as_array()
        .unwrap()
        .contains(&serde_json::json!(background.id() as i32)));
    drop(game);
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(host.twmctl(&["gamemode", "status"])?["active"], false);
    assert!(
        background.try_wait()?.is_none(),
        "background process should resume on game-mode exit"
    );
    background.kill()?;
    background.wait()?;

    // Daemon control/status and full metrics schema.
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut daemon = host.twmctl(&["foot", "status"])?;
    while daemon["status"] != "running" && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(30));
        daemon = host.twmctl(&["foot", "status"])?;
    }
    assert_eq!(daemon["status"], "running");
    assert!(daemon["pid"].as_u64().is_some());
    assert!(daemon["restart_count"].as_u64().unwrap_or(0) >= 1);
    let first_foot_pid = daemon["pid"].as_u64().unwrap() as i32;
    nix::sys::signal::kill(
        nix::unistd::Pid::from_raw(first_foot_pid),
        nix::sys::signal::Signal::SIGKILL,
    )?;
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        std::thread::sleep(Duration::from_millis(30));
        daemon = host.twmctl(&["foot", "status"])?;
        if daemon["status"] == "running" && daemon["restart_count"].as_u64().unwrap_or(0) >= 2 {
            break;
        }
        assert!(Instant::now() < deadline, "foot server was not restarted after a crash");
    }
    assert_ne!(daemon["pid"].as_i64(), Some(first_foot_pid as i64));
    let metrics = host.twmctl(&["metrics"])?;
    assert_eq!(metrics["foot_daemon"]["status"], "running");
    assert!(metrics["memory"]["foot_server_rss_kib"].as_u64().is_some());
    host.twmctl(&["foot", "stop"])?;
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut stopped = host.twmctl(&["foot", "status"])?;
    while stopped["status"] != "stopped" && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(30));
        stopped = host.twmctl(&["foot", "status"])?;
    }
    assert_eq!(stopped["status"], "stopped");

    assert_eq!(metrics["render_latencies_us"]["available"], false);
    assert_eq!(metrics["scene_composition_latencies_us"]["available"], true);
    assert!(metrics["scene_composition_latencies_us"]["samples"]
        .as_u64()
        .unwrap_or(0)
        >= 1);
    for key in ["min", "avg", "p99"] {
        assert!(metrics["scene_composition_latencies_us"][key]
            .as_u64()
            .is_some());
        assert!(metrics["backend_tick_latencies_us"][key].as_u64().is_some());
    }
    assert!(metrics["frame_drops"].as_u64().is_some());
    assert!(metrics["memory"]["host_rss_kib"].as_u64().is_some());
    assert_eq!(
        metrics["memory"]["shell_rss_kib"],
        metrics["memory"]["host_rss_kib"]
    );
    assert_eq!(metrics["memory"]["shell_rss_shared_with_host"], true);
    assert_eq!(metrics["memory"]["scratchpad_rss_available"], false);
    assert!(metrics["memory"]["scratchpad_rss_kib"].is_null());
    assert!(metrics["memory"]["scratchpad_memory_note"].as_str().is_some());
    assert_eq!(metrics["input"]["tablet_confined"], true);
    assert_eq!(metrics["input"]["gamepad_mode"], "wm");
    assert_eq!(metrics["input"]["injection_active"], true);
    assert_eq!(metrics["direct_scanout_detail"]["active"], false);
    assert_eq!(metrics["direct_scanout_detail"]["requested"], false);
    assert!(metrics["direct_scanout_detail"]["reason"].as_str().is_some());
    assert_eq!(stopped["status"], "stopped");

    first.unmap_and_close()?;
    second.unmap_and_close()?;
    Ok(())
}
