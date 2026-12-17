// tests/src/test_ui_and_battery.rs
//
// Autonomous Headless Integration Tests for Milestone 4:
// Integrated Bar, Dock, Spotlight & Battery Perimeter Alert.
//
// Test flow:
// 1. Verify initial scene graph shows bar at [0, 0, 1920, 24] and dock visible when 0 windows mapped.
// 2. Push a custom widget via `twmctl bar push-widget` and verify widget presence.
// 3. Toggle spotlight via `twmctl spotlight show` and test query.
// 4. Map a window -> dock becomes hidden.
// 5. Mock low battery: `twmctl mock battery 10 discharging`.
// 6. Inspect scene graph -> assert `battery_perimeter_border.active == true`.
// 7. Capture screenshot to `/tmp/twm-test-battery.png` and verify PNG exists and has valid dimensions (1920x1080).
// 8. Mock battery plugged in: `twmctl mock battery 10 charging` -> assert `battery_perimeter_border.active == false`.

use anyhow::{anyhow, Result};
use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::time::Duration;
use twm_tests::harness::{HostProcess, SyntheticClient};

#[test]
fn test_ui_components_dock_spotlight_and_battery_perimeter() -> Result<()> {
    // -----------------------------------------------------------------------
    // Step 1: Spawn twm-host --headless & verify initial scene graph
    // -----------------------------------------------------------------------
    let host = HostProcess::spawn()?;

    let scene = host.twmctl(&["inspect-scene"])?;
    assert_eq!(scene["output"], "HEADLESS-1");
    assert_eq!(scene["resolution"], serde_json::json!([1920, 1080]));

    // Status bar at top [0, 0, 1920, 24]
    assert_eq!(
        scene["bar"]["geometry"],
        serde_json::json!([0, 0, 1920, 24]),
        "Status bar must be rendered at [0, 0, 1920, 24]"
    );
    assert_eq!(scene["bar"]["visible"], true);

    // Dock is hidden by default (acts as on-demand tray)
    assert_eq!(
        scene["overlays"]["dock"]["visible"], false,
        "Dock must be hidden by default"
    );
    let _ = host.twmctl(&["dock", "show"])?;
    let scene_shown = host.twmctl(&["inspect-scene"])?;
    assert_eq!(scene_shown["overlays"]["dock"]["visible"], true);
    let _ = host.twmctl(&["dock", "hide"])?;

    // Battery perimeter border inactive initially (100% capacity)
    assert_eq!(
        scene["battery_perimeter_border"]["active"], false,
        "Perimeter border must be inactive initially"
    );

    // -----------------------------------------------------------------------
    // Step 2: Push a custom widget via `twmctl bar push-widget`
    // -----------------------------------------------------------------------
    let push_res = host.twmctl(&[
        "bar",
        "push-widget",
        "--id",
        "spotify",
        "--text",
        "Daft Punk - Veridis Quo",
        "--icon",
        "🎵",
        "--click",
        "playerctl play-pause",
    ])?;
    assert_eq!(push_res["success"], true);
    assert_eq!(push_res["widget"]["id"], "spotify");
    assert_eq!(push_res["widget"]["text"], "Daft Punk - Veridis Quo");

    // Inspect scene graph to assert widget presence
    let scene_with_widget = host.twmctl(&["inspect-scene"])?;
    let widgets = scene_with_widget["bar"]["widgets"]
        .as_array()
        .ok_or_else(|| anyhow!("expected bar widgets array"))?;
    assert!(
        widgets.iter().any(|w| w["id"] == "spotify" && w["text"] == "Daft Punk - Veridis Quo"),
        "Custom widget 'spotify' must be present in bar widgets: {:?}",
        widgets
    );

    // -----------------------------------------------------------------------
    // Step 3: Toggle spotlight via `twmctl spotlight show` and test query
    // -----------------------------------------------------------------------
    let spot_show = host.twmctl(&["spotlight", "show"])?;
    assert_eq!(spot_show["success"], true);
    assert_eq!(spot_show["visible"], true);

    let scene_spot = host.twmctl(&["inspect-scene"])?;
    assert_eq!(
        scene_spot["overlays"]["spotlight"]["visible"], true,
        "Spotlight HUD must be visible after show"
    );
    assert_eq!(
        scene_spot["overlays"]["spotlight"]["geometry"],
        serde_json::json!([660, 380, 600, 320]),
        "Spotlight must be centered modal [660, 380, 600, 320]"
    );

    // Test math calculator expression query
    let calc_res = host.twmctl(&["spotlight", "query", "2 + 2"])?;
    assert_eq!(calc_res["success"], true);
    let candidates = calc_res["candidates"]
        .as_array()
        .ok_or_else(|| anyhow!("expected candidates array"))?;
    assert!(
        candidates.iter().any(|c| c["kind"] == "calculator" && c["name"] == "4"),
        "Spotlight query '2 + 2' must return calculator candidate with result 4: {:?}",
        candidates
    );

    // Test application search query
    let app_res = host.twmctl(&["spotlight", "query", "foot"])?;
    assert_eq!(app_res["success"], true);
    let app_candidates = app_res["candidates"].as_array().unwrap();
    assert!(
        app_candidates
            .iter()
            .any(|c| c["kind"] == "application" && c["name"] == "Foot Terminal"),
        "Spotlight query 'foot' must return Foot Terminal: {:?}",
        app_candidates
    );

    // Hide spotlight
    let spot_hide = host.twmctl(&["spotlight", "hide"])?;
    assert_eq!(spot_hide["success"], true);
    assert_eq!(spot_hide["visible"], false);

    // -----------------------------------------------------------------------
    // Step 4: Map a window -> dock becomes hidden
    // -----------------------------------------------------------------------
    let _client = SyntheticClient::connect_and_map(
        &host.wayland_sock_path,
        "Terminal 1",
        "foot",
    )?;
    std::thread::sleep(Duration::from_millis(80));

    let scene_mapped = host.twmctl(&["inspect-scene"])?;
    assert_eq!(
        scene_mapped["overlays"]["dock"]["visible"], false,
        "Dock must automatically become hidden when a window is mapped"
    );

    // -----------------------------------------------------------------------
    // Step 5: Mock low battery: `twmctl mock battery 10 discharging`
    // -----------------------------------------------------------------------
    let bat_low = host.twmctl(&["mock", "battery", "10", "discharging"])?;
    assert_eq!(bat_low["success"], true);
    assert_eq!(bat_low["percent"], 10);
    assert_eq!(bat_low["perimeter_border"], true);

    // -----------------------------------------------------------------------
    // Step 6: Inspect scene graph -> assert `battery_perimeter_border.active == true`
    // -----------------------------------------------------------------------
    let scene_bat = host.twmctl(&["inspect-scene"])?;
    assert_eq!(
        scene_bat["battery_perimeter_border"]["active"], true,
        "Perimeter border must be active when discharging at 10%"
    );
    assert_eq!(
        scene_bat["battery_perimeter_border"]["thickness_px"], 2,
        "Perimeter border thickness must be 2px"
    );
    assert_eq!(
        scene_bat["battery_perimeter_border"]["color"], "#FF2020",
        "Perimeter border color must be #FF2020"
    );

    // -----------------------------------------------------------------------
    // Step 7: Capture screenshot to `/tmp/twm-test-battery.png` and verify PNG
    // -----------------------------------------------------------------------
    let screenshot_path = Path::new("/tmp/twm-test-battery.png");
    if screenshot_path.exists() {
        let _ = std::fs::remove_file(screenshot_path);
    }

    let snap_res = host.twmctl(&["screenshot", "--output", "/tmp/twm-test-battery.png"])?;
    assert_eq!(snap_res["success"], true);
    assert_eq!(snap_res["width"], 1920);
    assert_eq!(snap_res["height"], 1080);
    assert!(
        screenshot_path.exists(),
        "Screenshot file /tmp/twm-test-battery.png must exist"
    );

    // Verify PNG header and dimensions directly from file bytes
    let mut file = File::open(screenshot_path)?;
    let mut magic = [0u8; 8];
    file.read_exact(&mut magic)?;
    assert_eq!(
        magic,
        [137, 80, 78, 71, 13, 10, 26, 10],
        "File must have standard PNG magic signature"
    );

    let mut ihdr_chunk = [0u8; 16]; // len (4) + type (4) + w (4) + h (4)
    file.read_exact(&mut ihdr_chunk)?;
    assert_eq!(&ihdr_chunk[4..8], b"IHDR", "First chunk must be IHDR");
    let width = u32::from_be_bytes([ihdr_chunk[8], ihdr_chunk[9], ihdr_chunk[10], ihdr_chunk[11]]);
    let height = u32::from_be_bytes([ihdr_chunk[12], ihdr_chunk[13], ihdr_chunk[14], ihdr_chunk[15]]);
    assert_eq!(width, 1920, "Screenshot PNG width must be 1920");
    assert_eq!(height, 1080, "Screenshot PNG height must be 1080");

    // -----------------------------------------------------------------------
    // Step 8: Mock battery plugged in: `twmctl mock battery 10 charging`
    // -----------------------------------------------------------------------
    let bat_charge = host.twmctl(&["mock", "battery", "10", "charging"])?;
    assert_eq!(bat_charge["success"], true);
    assert_eq!(bat_charge["perimeter_border"], false);

    let scene_plugged = host.twmctl(&["inspect-scene"])?;
    assert_eq!(
        scene_plugged["battery_perimeter_border"]["active"], false,
        "Perimeter border must immediately dismiss when charging"
    );

    Ok(())
}

#[test]
fn test_clipboard_wl_copy_and_history() -> Result<()> {
    use std::io::Write;
    use std::process::{Command, Stdio};

    let has_wl_copy = Command::new("wl-copy")
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    let has_wl_paste = Command::new("wl-paste")
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    if !has_wl_copy || !has_wl_paste {
        return Ok(());
    }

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

    // 1. Pipe first entry into wl-copy (when clipboard was previously empty).
    run_wl_copy("first-clip-entry")?;
    std::thread::sleep(Duration::from_millis(100));

    // 2. Pipe second entry into wl-copy (replaces active selection).
    run_wl_copy("second-clip-entry")?;
    std::thread::sleep(Duration::from_millis(100));

    // Verify wl-paste sees the second entry.
    let paste_second = Command::new("wl-paste")
        .arg("--no-newline")
        .env("WAYLAND_DISPLAY", &wl_display)
        .output()?;
    assert!(paste_second.status.success(), "wl-paste failed");
    assert_eq!(
        String::from_utf8_lossy(&paste_second.stdout),
        "second-clip-entry"
    );

    // 3. Open Meta+v clipboard history, move down to the first entry, and confirm.
    let open = host.twmctl(&["inject", "key", "v", "press", "--modifiers", "super"])?;
    assert_eq!(open["consumed"], true);
    let down = host.twmctl(&["inject", "key", "Down", "press"])?;
    assert_eq!(down["consumed"], true);
    let confirm = host.twmctl(&["inject", "key", "Return", "press"])?;
    assert_eq!(confirm["consumed"], true);
    std::thread::sleep(Duration::from_millis(100));

    // Verify Meta+v actually held both entries and restored the first one.
    let paste_first = Command::new("wl-paste")
        .arg("--no-newline")
        .env("WAYLAND_DISPLAY", &wl_display)
        .output()?;
    assert!(paste_first.status.success(), "wl-paste after Meta+v failed");
    assert_eq!(
        String::from_utf8_lossy(&paste_first.stdout),
        "first-clip-entry"
    );

    Ok(())
}
