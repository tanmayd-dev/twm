// Integration tests for integrated bar, dock, spotlight, battery perimeter alert,
// and screenshot capture. Asserts behavioral invariants instead of fixed theme/pixel values.

use anyhow::{anyhow, Result};
use serde_json::json;
use std::fs::File;
use std::io::Read;
use std::time::Duration;
use twm_tests::harness::{wait_until, HostProcess, SyntheticClient};

#[test]
fn test_ui_components_dock_spotlight_and_battery_perimeter() -> Result<()> {
    let host = HostProcess::spawn()?;

    let scene = host.rpc("inspect_scene", json!({}))?;
    let res = scene["resolution"]
        .as_array()
        .ok_or_else(|| anyhow!("missing resolution"))?;
    let out_w = res[0].as_u64().unwrap() as u32;
    let out_h = res[1].as_u64().unwrap() as u32;
    assert!(out_w > 0 && out_h > 0);

    // Status bar visible at top edge spanning output width.
    assert_eq!(scene["bar"]["visible"], true);
    let bar_g = scene["bar"]["geometry"].as_array().unwrap();
    assert_eq!(bar_g[0], 0);
    assert_eq!(bar_g[1], 0);
    assert_eq!(bar_g[2].as_u64(), Some(out_w as u64));
    assert!(bar_g[3].as_i64().unwrap_or(0) > 0);

    // Dock hidden by default; toggles visible/hidden via RPC.
    assert_eq!(scene["overlays"]["dock"]["visible"], false);
    host.rpc("dock", json!({"op": "show"}))?;
    assert_eq!(
        host.rpc("inspect_scene", json!({}))?["overlays"]["dock"]["visible"],
        true
    );
    host.rpc("dock", json!({"op": "hide"}))?;

    // Battery perimeter inactive initially.
    assert_eq!(scene["battery_perimeter_border"]["active"], false);

    // Push custom bar widget and verify it appears in scene graph.
    let push_res = host.rpc(
        "bar_push_widget",
        json!({
            "id": "spotify",
            "text": "Daft Punk - Veridis Quo",
            "icon": "🎵",
            "click": "playerctl play-pause"
        }),
    )?;
    assert_eq!(push_res["success"], true);
    let scene_with_widget = host.rpc("inspect_scene", json!({}))?;
    let widgets = scene_with_widget["bar"]["widgets"]
        .as_array()
        .ok_or_else(|| anyhow!("expected bar widgets array"))?;
    assert!(widgets.iter().any(|w| w["id"] == "spotify"));

    // Spotlight opens, answers calculator + app queries, and hides cleanly.
    let spot_show = host.rpc("spotlight", json!({"op": "show"}))?;
    assert_eq!(spot_show["success"], true);
    assert_eq!(spot_show["visible"], true);

    let scene_spot = host.rpc("inspect_scene", json!({}))?;
    assert_eq!(scene_spot["overlays"]["spotlight"]["visible"], true);
    let sg = scene_spot["overlays"]["spotlight"]["geometry"]
        .as_array()
        .unwrap();
    assert!(sg[2].as_i64().unwrap() > 0 && sg[3].as_i64().unwrap() > 0);

    let calc_res = host.rpc("spotlight", json!({"op": "query", "text": "2 + 2"}))?;
    let candidates = calc_res["candidates"]
        .as_array()
        .ok_or_else(|| anyhow!("expected candidates array"))?;
    assert!(
        candidates
            .iter()
            .any(|c| c["kind"] == "calculator" && c["name"] == "4"),
        "expected calculator result 4, got: {candidates:?}"
    );

    let app_res = host.rpc("spotlight", json!({"op": "query", "text": "foot"}))?;
    let app_candidates = app_res["candidates"].as_array().unwrap();
    assert!(
        app_candidates.iter().any(|c| c["kind"] == "application"),
        "expected at least one application candidate for 'foot', got: {app_candidates:?}"
    );

    let spot_hide = host.rpc("spotlight", json!({"op": "hide"}))?;
    assert_eq!(spot_hide["visible"], false);

    // Mapping a window keeps dock hidden.
    let _client = SyntheticClient::connect_and_map(&host.wayland_sock_path, "Terminal 1", "foot")?;
    assert!(wait_until(Duration::from_secs(2), || {
        host.rpc("get_windows", json!({}))
            .ok()
            .and_then(|v| v.as_array().map(Vec::len))
            == Some(1)
    }));
    assert_eq!(
        host.rpc("inspect_scene", json!({}))?["overlays"]["dock"]["visible"],
        false
    );

    // Low discharging battery enables perimeter alert.
    let bat_low = host.rpc("mock_battery", json!({"percent": 10, "state": "discharging"}))?;
    assert_eq!(bat_low["success"], true);
    assert_eq!(bat_low["perimeter_border"], true);
    let scene_bat = host.rpc("inspect_scene", json!({}))?;
    assert_eq!(scene_bat["battery_perimeter_border"]["active"], true);
    assert!(scene_bat["battery_perimeter_border"]["thickness_px"].as_i64().unwrap_or(0) > 0);

    // Capture screenshot into test tempdir and validate PNG magic + output dimensions.
    let screenshot_path = host.temp_path("battery.png");
    let snap_res = host.rpc("screenshot", json!({"output": screenshot_path.to_str()}))?;
    assert_eq!(snap_res["success"], true);
    assert_eq!(snap_res["width"].as_u64(), Some(out_w as u64));
    assert_eq!(snap_res["height"].as_u64(), Some(out_h as u64));
    assert!(screenshot_path.is_file(), "screenshot file must exist");

    let mut file = File::open(&screenshot_path)?;
    let mut magic = [0u8; 8];
    file.read_exact(&mut magic)?;
    assert_eq!(magic, [137, 80, 78, 71, 13, 10, 26, 10]);
    let mut ihdr = [0u8; 16];
    file.read_exact(&mut ihdr)?;
    assert_eq!(&ihdr[4..8], b"IHDR");
    assert_eq!(u32::from_be_bytes([ihdr[8], ihdr[9], ihdr[10], ihdr[11]]), out_w);
    assert_eq!(u32::from_be_bytes([ihdr[12], ihdr[13], ihdr[14], ihdr[15]]), out_h);

    // Charging immediately dismisses perimeter alert.
    let bat_charge = host.rpc("mock_battery", json!({"percent": 10, "state": "charging"}))?;
    assert_eq!(bat_charge["perimeter_border"], false);
    assert_eq!(
        host.rpc("inspect_scene", json!({}))?["battery_perimeter_border"]["active"],
        false
    );

    Ok(())
}

/// Requires external `wl-copy` and `wl-paste` binaries. Run explicitly with `--ignored`.
#[test]
#[ignore = "requires external wl-copy and wl-paste binaries"]
fn test_clipboard_wl_copy_and_history() -> Result<()> {
    use std::io::Write;
    use std::process::{Command, Stdio};

    let host = HostProcess::spawn()?;
    let wl_display = host.wayland_sock_path.to_string_lossy().into_owned();

    let run_wl_copy = |payload: &str| -> Result<()> {
        let mut child = Command::new("wl-copy")
            .env("WAYLAND_DISPLAY", &wl_display)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        if let Some(mut stdin) = child.stdin.take() {
            stdin.write_all(payload.as_bytes())?;
        }
        let status = child.wait()?;
        if !status.success() {
            return Err(anyhow!("wl-copy failed with status: {status}"));
        }
        Ok(())
    };

    let read_wl_paste = || -> Result<String> {
        let out = Command::new("wl-paste")
            .arg("--no-newline")
            .env("WAYLAND_DISPLAY", &wl_display)
            .output()?;
        if !out.status.success() {
            return Err(anyhow!("wl-paste failed"));
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    };

    run_wl_copy("first-clip-entry")?;
    assert!(wait_until(Duration::from_secs(2), || {
        read_wl_paste().ok().as_deref() == Some("first-clip-entry")
    }));

    run_wl_copy("second-clip-entry")?;
    assert!(wait_until(Duration::from_secs(2), || {
        read_wl_paste().ok().as_deref() == Some("second-clip-entry")
    }));

    assert_eq!(
        host.rpc("inject_key", json!({"keysym": "v", "state": "press", "modifiers": "super"}))?["consumed"],
        true
    );
    assert_eq!(
        host.rpc("inject_key", json!({"keysym": "Down", "state": "press", "modifiers": ""}))?["consumed"],
        true
    );
    assert_eq!(
        host.rpc("inject_key", json!({"keysym": "Return", "state": "press", "modifiers": ""}))?["consumed"],
        true
    );

    assert!(
        wait_until(Duration::from_secs(2), || {
            read_wl_paste().ok().as_deref() == Some("first-clip-entry")
        }),
        "Meta+v history restore did not reinstate first-clip-entry"
    );

    Ok(())
}
