// tests/src/test_gamepad_and_tablet.rs
//
// Autonomous Headless Integration Tests for Milestone 5:
// PS3 Controller WM Mode, Radial Pie Menu & Wacom Tablet Subsystem.
//
// Test flow (per M5 specification):
// 1. Verify default gamepad_mode == "app" and tablet_confined == false.
// 2. Inject BTN_MODE 1.0 -> verify gamepad_mode switches to "wm" and broadcasts TwmEvent / updates state.
// 3. Map a synthetic client window.
// 4. Inject BTN_WEST 1.0 (X/Square) -> verify window toggles to floating.
// 5. Inject BTN_NORTH 1.0 (Y/Triangle) -> verify window toggles to fullscreen.
// 6. Test radial menu: twmctl radial-menu show -> assert overlays.radial_menu.visible == true in inspect-scene.
// 7. Test radial menu slice selection: twmctl radial-menu select 0 (Close) -> verify focused window closes.
// 8. Test tablet confinement: map a window with geometry [100, 100, 800, 600]. Toggle tablet confinement on.
// 9. Inject tablet coordinate x: 0.0, y: 0.0 -> verify cursor is clamped to [100, 100]. Inject x: 1.0, y: 1.0 -> verify cursor is clamped to [900, 700].
// 10. Verify hot reload preserves gamepad mode and tablet configuration.

use anyhow::{anyhow, Result};
use std::time::Duration;
use twm_tests::harness::{HostProcess, SyntheticClient};

#[test]
fn test_gamepad_and_tablet_full_suite() -> Result<()> {
    let host = HostProcess::spawn()?;

    // -----------------------------------------------------------------------
    // Step 1: Verify default gamepad_mode == "app" and tablet_confined == false
    // -----------------------------------------------------------------------
    let state = host.twmctl(&["get", "state"])?;
    assert_eq!(
        state["gamepad_mode"], "app",
        "Default gamepad_mode must be 'app' (passthrough)"
    );
    assert_eq!(
        state["tablet_confined"], false,
        "Default tablet_confined must be false"
    );

    // -----------------------------------------------------------------------
    // Step 2: Inject BTN_MODE 1.0 -> verify gamepad_mode switches to "wm"
    // -----------------------------------------------------------------------
    let inject_mode = host.twmctl(&["inject", "gamepad", "BTN_MODE", "1.0"])?;
    assert_eq!(inject_mode["success"], true);
    assert_eq!(inject_mode["gamepad_mode"], "wm");

    let state_wm = host.twmctl(&["get", "state"])?;
    assert_eq!(
        state_wm["gamepad_mode"], "wm",
        "Gamepad mode must switch to 'wm' after BTN_MODE injection"
    );

    // -----------------------------------------------------------------------
    // Step 3: Map a synthetic client window
    // -----------------------------------------------------------------------
    let mut client1 = SyntheticClient::connect_and_map(
        &host.wayland_sock_path,
        "GamePadTestApp",
        "gamepad-test",
    )?;

    std::thread::sleep(Duration::from_millis(150));
    let _ = client1.roundtrip();

    let windows = host.twmctl(&["get", "windows"])?;
    let wins = windows
        .as_array()
        .ok_or_else(|| anyhow!("Expected windows array"))?;
    assert_eq!(wins.len(), 1, "Expected 1 window mapped");
    let _win_id = wins[0]["id"].as_u64().unwrap() as u32;

    // -----------------------------------------------------------------------
    // Step 4: Inject BTN_WEST 1.0 (X/Square) -> verify window toggles to floating
    // -----------------------------------------------------------------------
    assert_eq!(wins[0]["floating"], false, "Window initially tiled");
    let inject_west = host.twmctl(&["inject", "gamepad", "BTN_WEST", "1.0"])?;
    assert_eq!(inject_west["success"], true);

    let state_floating = host.twmctl(&["get", "windows"])?;
    let win_float = &state_floating.as_array().unwrap()[0];
    assert_eq!(
        win_float["floating"], true,
        "BTN_WEST must toggle window to floating"
    );

    // -----------------------------------------------------------------------
    // Step 5: Inject BTN_NORTH 1.0 (Y/Triangle) -> verify window toggles to fullscreen
    // -----------------------------------------------------------------------
    let inject_north = host.twmctl(&["inject", "gamepad", "BTN_NORTH", "1.0"])?;
    assert_eq!(inject_north["success"], true);

    let state_fullscreen = host.twmctl(&["get", "windows"])?;
    let win_full = &state_fullscreen.as_array().unwrap()[0];
    assert_eq!(
        win_full["fullscreen"], true,
        "BTN_NORTH must toggle window to fullscreen"
    );

    // Toggle fullscreen off for subsequent tests
    let _ = host.twmctl(&["inject", "gamepad", "BTN_NORTH", "1.0"])?;

    // -----------------------------------------------------------------------
    // Step 6: Test radial menu: twmctl radial-menu show -> inspect-scene
    // -----------------------------------------------------------------------
    let radial_show = host.twmctl(&["radial-menu", "show"])?;
    assert_eq!(radial_show["success"], true);
    assert_eq!(radial_show["visible"], true);

    let scene_radial = host.twmctl(&["inspect-scene"])?;
    assert_eq!(
        scene_radial["overlays"]["radial_menu"]["visible"], true,
        "Radial menu must be visible after show"
    );

    // -----------------------------------------------------------------------
    // Step 7: Test radial menu slice selection: twmctl radial-menu select 0 (Close)
    // -----------------------------------------------------------------------
    let radial_sel = host.twmctl(&["radial-menu", "select", "0"])?;
    assert_eq!(radial_sel["success"], true);
    assert_eq!(radial_sel["selected_slice"], 0);

    // Process close event on client
    std::thread::sleep(Duration::from_millis(150));
    let _ = client1.roundtrip();

    // Verify client received close or is marked closed
    assert!(client1.state.closed, "Synthetic client must receive close request");
    client1.unmap_and_close()?;

    std::thread::sleep(Duration::from_millis(100));
    let windows_after_close = host.twmctl(&["get", "windows"])?;
    assert_eq!(
        windows_after_close.as_array().unwrap().len(),
        0,
        "Window list must be empty after close"
    );

    // -----------------------------------------------------------------------
    // Step 8: Test tablet confinement: map a window with geometry [100, 100, 800, 600]
    // -----------------------------------------------------------------------
    let mut client2 = SyntheticClient::connect_and_map(
        &host.wayland_sock_path,
        "Krita Canvas",
        "org.kde.krita",
    )?;
    std::thread::sleep(Duration::from_millis(150));
    let _ = client2.roundtrip();

    let windows2 = host.twmctl(&["get", "windows"])?;
    let win2_id = windows2.as_array().unwrap()[0]["id"].as_u64().unwrap() as u32;

    // Set geometry to [100, 100, 800, 600]
    let geom_res = host.twmctl(&[
        "dispatch",
        "set-geometry",
        "--id",
        &win2_id.to_string(),
        "100",
        "100",
        "800",
        "600",
    ])?;
    assert_eq!(geom_res["success"], true);

    // Toggle tablet confinement on
    let conf_res = host.twmctl(&["dispatch", "toggle-tablet-confinement"])?;
    assert_eq!(conf_res["success"], true);
    assert_eq!(conf_res["tablet_confined"], true);

    let state_confined = host.twmctl(&["get", "state"])?;
    assert_eq!(state_confined["tablet_confined"], true);

    // -----------------------------------------------------------------------
    // Step 9: Inject tablet coordinate x: 0.0, y: 0.0 -> [100, 100]
    //         Inject x: 1.0, y: 1.0 -> [900, 700]
    // -----------------------------------------------------------------------
    let tab_0 = host.twmctl(&["inject", "tablet", "0.0", "0.0", "0.5", "0.0", "0.0"])?;
    assert_eq!(tab_0["success"], true);
    assert_eq!(tab_0["cursor"], serde_json::json!([100.0, 100.0]));

    let tab_1 = host.twmctl(&["inject", "tablet", "1.0", "1.0", "0.8", "0.2", "-0.1"])?;
    assert_eq!(tab_1["success"], true);
    assert_eq!(tab_1["cursor"], serde_json::json!([900.0, 700.0]));

    // Check metrics includes tablet and gamepad
    let metrics = host.twmctl(&["metrics"])?;
    assert_eq!(metrics["tablet"]["confined"], true);
    assert_eq!(metrics["tablet"]["cursor"], serde_json::json!([900.0, 700.0]));
    assert_eq!(metrics["gamepad"]["mode"], "wm");

    // -----------------------------------------------------------------------
    // Step 10: Verify hot reload preserves gamepad mode and tablet configuration
    // -----------------------------------------------------------------------
    host.reload()?;

    let state_after_reload = host.twmctl(&["get", "state"])?;
    assert_eq!(
        state_after_reload["gamepad_mode"], "wm",
        "gamepad_mode must be preserved across hot reload"
    );
    assert_eq!(
        state_after_reload["tablet_confined"], true,
        "tablet_confined must be preserved across hot reload"
    );

    let windows_after_reload = host.twmctl(&["get", "windows"])?;
    assert_eq!(
        windows_after_reload.as_array().unwrap().len(),
        1,
        "Client window must be preserved across hot reload"
    );

    client2.unmap_and_close()?;
    Ok(())
}
