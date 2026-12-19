// Integration tests for gamepad WM mode, radial pie menu, and tablet confinement.

use anyhow::{anyhow, Result};
use serde_json::json;
use std::time::Duration;
use twm_tests::harness::{wait_until, HostProcess, SyntheticClient};

fn wait_window_count(host: &HostProcess, expected: usize) -> bool {
    wait_until(Duration::from_secs(2), || {
        host.rpc("get_windows", json!({}))
            .ok()
            .and_then(|v| v.as_array().map(Vec::len))
            == Some(expected)
    })
}

#[test]
fn test_gamepad_radial_menu_and_tablet_confinement() -> Result<()> {
    let host = HostProcess::spawn()?;

    // Defaults: gamepad in app passthrough mode, tablet unconfined.
    let state = host.rpc("get_state", json!({}))?;
    assert_eq!(state["gamepad_mode"], "app");
    assert_eq!(state["tablet_confined"], false);

    // BTN_MODE switches gamepad to WM mode.
    let inject_mode = host.rpc(
        "inject_gamepad",
        json!({"button_or_axis": "BTN_MODE", "value": 1.0}),
    )?;
    assert_eq!(inject_mode["success"], true);
    assert_eq!(inject_mode["gamepad_mode"], "wm");
    assert_eq!(host.rpc("get_state", json!({}))?["gamepad_mode"], "wm");

    // Map a client window.
    let mut client1 =
        SyntheticClient::connect_and_map(&host.wayland_sock_path, "GamePadTestApp", "gamepad-test")?;
    assert!(wait_window_count(&host, 1));

    // Radial menu show + slice 0 (Close) closes focused window.
    let radial_show = host.rpc("radial_menu", json!({"op": "show"}))?;
    assert_eq!(radial_show["success"], true);
    assert_eq!(
        host.rpc("inspect_scene", json!({}))?["overlays"]["radial_menu"]["visible"],
        true
    );

    let radial_sel = host.rpc("radial_menu", json!({"op": "select", "slice": 0}))?;
    assert_eq!(radial_sel["success"], true);
    assert_eq!(radial_sel["selected_slice"], 0);

    assert!(
        wait_until(Duration::from_secs(2), || {
            let _ = client1.roundtrip();
            client1.state.closed
        }),
        "synthetic client must receive close request from radial menu slice 0"
    );
    client1.unmap_and_close()?;
    assert!(wait_window_count(&host, 0));

    // Tablet confinement clamps normalized coordinates [0..1] to target window rect.
    let mut client2 =
        SyntheticClient::connect_and_map(&host.wayland_sock_path, "Krita Canvas", "org.kde.krita")?;
    assert!(wait_window_count(&host, 1));
    let windows2 = host.rpc("get_windows", json!({}))?;
    let win2_id = windows2
        .as_array()
        .ok_or_else(|| anyhow!("expected windows array"))?[0]["id"]
        .as_u64()
        .unwrap() as u32;

    host.rpc(
        "dispatch",
        json!({
            "action": "set_geometry",
            "id": win2_id,
            "geometry": [100, 100, 800, 600]
        }),
    )?;
    let conf_res = host.rpc("dispatch", json!({"action": "toggle_tablet_confinement"}))?;
    assert_eq!(conf_res["success"], true);
    assert_eq!(conf_res["tablet_confined"], true);
    assert_eq!(host.rpc("get_state", json!({}))?["tablet_confined"], true);

    let tab_0 = host.rpc(
        "inject_tablet",
        json!({"x": 0.0, "y": 0.0, "pressure": 0.5, "tilt_x": 0.0, "tilt_y": 0.0}),
    )?;
    assert_eq!(tab_0["cursor"], json!([100.0, 100.0]));

    let tab_1 = host.rpc(
        "inject_tablet",
        json!({"x": 1.0, "y": 1.0, "pressure": 0.8, "tilt_x": 0.2, "tilt_y": -0.1}),
    )?;
    assert_eq!(tab_1["cursor"], json!([900.0, 700.0]));

    client2.unmap_and_close()?;
    Ok(())
}
