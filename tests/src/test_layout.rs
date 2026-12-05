// tests/src/test_layout.rs
//
// Autonomous Layout & Window Management Integration Tests for Milestone 3.
//
// Verifies:
// 1. Spawn `twm-host --headless`.
// 2. Connect 2 synthetic Wayland clients.
// 3. Verify tile layout geometry matches master-stack split
//    (e.g. for 1920x1080 resolution with 24px bar: master gets [0, 24, 1056, 1056], stack gets [1056, 24, 864, 1056]).
// 4. Dispatch `twmctl dispatch set-layout monocle` -> verify both windows receive monocle geometry [0, 24, 1920, 1056].
// 5. Dispatch `twmctl dispatch tag move-window 2` -> verify window 2 moves to tag 2, disappears from view on tag 1,
//    and window 1 takes full width on tag 1.
// 6. Dispatch `twmctl dispatch tag view 2` -> verify tag switches to 2 and window 2 becomes visible.
// 7. Dispatch `twmctl dispatch close` -> verify window receives close request and unmaps cleanly.

use anyhow::{anyhow, Result};
use std::time::Duration;
use twm_tests::harness::{HostProcess, SyntheticClient};

#[test]
fn test_dwl_tiling_layouts_tags_and_window_control() -> Result<()> {
    // -----------------------------------------------------------------------
    // Step 1: Spawn twm-host --headless
    // -----------------------------------------------------------------------
    let host = HostProcess::spawn()?;

    // Verify initial state
    let state = host.twmctl(&["get", "state"])?;
    assert_eq!(state["output"], "HEADLESS-1");
    assert_eq!(state["status"], "running");
    assert_eq!(state["active_tags"], 1);

    // -----------------------------------------------------------------------
    // Step 2: Connect 2 synthetic Wayland clients
    // -----------------------------------------------------------------------
    let mut client1 = SyntheticClient::connect_and_map(
        &host.wayland_sock_path,
        "Terminal 1",
        "foot",
    )?;
    std::thread::sleep(Duration::from_millis(50));

    let mut client2 = SyntheticClient::connect_and_map(
        &host.wayland_sock_path,
        "Editor 2",
        "nvim",
    )?;
    std::thread::sleep(Duration::from_millis(80));

    // Verify 2 windows mapped
    let windows_val = host.twmctl(&["get", "windows"])?;
    let windows = windows_val.as_array().ok_or_else(|| anyhow!("expected windows array"))?;
    assert_eq!(windows.len(), 2, "expected 2 mapped windows, got: {:?}", windows);

    let win1 = windows.iter().find(|w| w["id"] == 1).expect("window 1 not found");
    let win2 = windows.iter().find(|w| w["id"] == 2).expect("window 2 not found");

    // -----------------------------------------------------------------------
    // Step 3: Verify tile layout geometry matches master-stack split
    // (Master gets [0, 24, 1056, 1056], stack gets [1056, 24, 864, 1056])
    // -----------------------------------------------------------------------
    assert_eq!(
        win1["geometry"],
        serde_json::json!([0, 24, 1056, 1056]),
        "client 1 should receive master tile geometry [0, 24, 1056, 1056]"
    );
    assert_eq!(
        win2["geometry"],
        serde_json::json!([1056, 24, 864, 1056]),
        "client 2 should receive stack tile geometry [1056, 24, 864, 1056]"
    );

    // Check client-side configure events (tiled windows are inset by 2px border on each side)
    client1.roundtrip()?;
    client2.roundtrip()?;
    assert_eq!(client1.state.last_configure, Some((1052, 1052)));
    assert_eq!(client2.state.last_configure, Some((860, 1052)));

    // -----------------------------------------------------------------------
    // Step 4: Dispatch `twmctl dispatch set-layout monocle`
    // -> verify both windows receive monocle geometry [0, 24, 1920, 1056]
    // -----------------------------------------------------------------------
    let set_layout_res = host.twmctl(&["dispatch", "set-layout", "monocle"])?;
    assert_eq!(set_layout_res["success"], true);

    std::thread::sleep(Duration::from_millis(50));
    let monocle_windows = host.twmctl(&["get", "windows"])?;
    let m_list = monocle_windows.as_array().unwrap();
    let m_win1 = m_list.iter().find(|w| w["id"] == 1).unwrap();
    let m_win2 = m_list.iter().find(|w| w["id"] == 2).unwrap();

    assert_eq!(
        m_win1["geometry"],
        serde_json::json!([0, 24, 1920, 1056]),
        "win 1 monocle geometry mismatch"
    );
    assert_eq!(
        m_win2["geometry"],
        serde_json::json!([0, 24, 1920, 1056]),
        "win 2 monocle geometry mismatch"
    );

    // Revert layout to tile for tag tests
    let _ = host.twmctl(&["dispatch", "set-layout", "tile"])?;
    std::thread::sleep(Duration::from_millis(50));

    // -----------------------------------------------------------------------
    // Step 5: Dispatch `twmctl dispatch tag move-window 2`
    // (moves focused window — window 2 — to tag 2)
    // -> verify window 2 moves to tag 2, disappears from view on tag 1,
    //    and window 1 takes full width on tag 1 [0, 24, 1920, 1056].
    // -----------------------------------------------------------------------
    // Ensure window 2 is the targeted/focused window before moving
    let focus_res = host.twmctl(&["dispatch", "focus", "2"])?;
    assert_eq!(focus_res["success"], true);

    let move_res = host.twmctl(&["dispatch", "tag", "move-window", "2"])?;
    assert_eq!(move_res["success"], true);

    std::thread::sleep(Duration::from_millis(50));

    // Inspect scene graph on tag 1: only window 1 should be visible
    let scene = host.twmctl(&["inspect-scene"])?;
    let scene_windows = scene["windows"].as_array().unwrap();
    assert_eq!(
        scene_windows.len(),
        1,
        "only 1 window should be visible in tag 1 scene, got: {:?}",
        scene_windows
    );
    assert_eq!(scene_windows[0]["id"], 1);
    assert_eq!(
        scene_windows[0]["geometry"],
        serde_json::json!([0, 24, 1920, 1056]),
        "window 1 must occupy full width on tag 1 when alone"
    );

    // Verify all windows: window 2 is tag 2 and not visible
    let all_windows = host.twmctl(&["get", "windows"])?;
    let all_list = all_windows.as_array().unwrap();
    let tag_win1 = all_list.iter().find(|w| w["id"] == 1).unwrap();
    let tag_win2 = all_list.iter().find(|w| w["id"] == 2).unwrap();
    assert_eq!(tag_win1["visible"], true);
    assert_eq!(tag_win1["geometry"], serde_json::json!([0, 24, 1920, 1056]));
    assert_eq!(tag_win2["visible"], false);
    assert_eq!(tag_win2["tag"], 2); // bitmask 1 << (2 - 1) = 2

    // -----------------------------------------------------------------------
    // Step 6: Dispatch `twmctl dispatch tag view 2`
    // -> verify tag switches to 2 and window 2 becomes visible.
    // -----------------------------------------------------------------------
    let view_res = host.twmctl(&["dispatch", "tag", "view", "2"])?;
    assert_eq!(view_res["success"], true);
    assert_eq!(view_res["active_tags"], 2);

    std::thread::sleep(Duration::from_millis(50));

    let scene_tag2 = host.twmctl(&["inspect-scene"])?;
    let scene2_windows = scene_tag2["windows"].as_array().unwrap();
    assert_eq!(
        scene2_windows.len(),
        1,
        "window 2 should now be visible on tag 2"
    );
    assert_eq!(scene2_windows[0]["id"], 2);
    assert_eq!(
        scene2_windows[0]["geometry"],
        serde_json::json!([0, 24, 1920, 1056]),
        "window 2 takes full width on tag 2"
    );

    // Window 2 should be focused on tag 2 per MRU focus stack
    let focus = host.twmctl(&["get", "focus"])?;
    assert_eq!(focus["id"], 2);

    // -----------------------------------------------------------------------
    // Step 7: Dispatch `twmctl dispatch close`
    // -> verify window receives close request and unmaps cleanly.
    // -----------------------------------------------------------------------
    let close_res = host.twmctl(&["dispatch", "close"])?;
    assert_eq!(close_res["success"], true);
    assert_eq!(close_res["closed_id"], 2);

    // Process close on client 2
    for _ in 0..10 {
        let _ = client2.roundtrip();
        if client2.state.closed {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        client2.state.closed,
        "client2 must receive xdg_toplevel::close request"
    );

    // Client acknowledges close by unmapping its surface
    client2.unmap_and_close()?;
    std::thread::sleep(Duration::from_millis(80));

    let windows_after_close = host.twmctl(&["get", "windows"])?;
    let remaining_list = windows_after_close.as_array().unwrap();
    assert_eq!(
        remaining_list.len(),
        1,
        "window 2 should be unmapped after close, remaining: {:?}",
        remaining_list
    );
    assert_eq!(remaining_list[0]["id"], 1);

    // Clean up client 1
    client1.unmap_and_close()?;
    std::thread::sleep(Duration::from_millis(50));

    Ok(())
}

#[test]
fn test_window_actions_focus_cycle_floating_fullscreen_and_master() -> Result<()> {
    let host = HostProcess::spawn()?;

    // Connect 3 synthetic Wayland clients
    let mut c1 = SyntheticClient::connect_and_map(&host.wayland_sock_path, "App 1", "app1")?;
    std::thread::sleep(Duration::from_millis(40));
    let mut c2 = SyntheticClient::connect_and_map(&host.wayland_sock_path, "App 2", "app2")?;
    std::thread::sleep(Duration::from_millis(40));
    let mut c3 = SyntheticClient::connect_and_map(&host.wayland_sock_path, "App 3", "app3")?;
    std::thread::sleep(Duration::from_millis(60));

    // Initially window 3 is focused (most recently opened)
    let focus = host.twmctl(&["get", "focus"])?;
    assert_eq!(focus["id"], 3);

    // Test focus next: should wrap around from 3 to 1
    let next_res = host.twmctl(&["dispatch", "focus", "next"])?;
    assert_eq!(next_res["success"], true);
    assert_eq!(next_res["focused_id"], 1);

    // Test focus next again: 1 to 2
    let next_res2 = host.twmctl(&["dispatch", "focus", "next"])?;
    assert_eq!(next_res2["focused_id"], 2);

    // Test focus prev: 2 to 1
    let prev_res = host.twmctl(&["dispatch", "focus", "prev"])?;
    assert_eq!(prev_res["focused_id"], 1);

    // Test 3-window tile layout:
    // Master gets [0, 24, 1056, 1056]
    // Stack gets 2 windows split vertically: [1056, 24, 864, 528] and [1056, 552, 864, 528]
    let win_list = host.twmctl(&["get", "windows"])?;
    let arr = win_list.as_array().unwrap();
    let w1 = arr.iter().find(|w| w["id"] == 1).unwrap();
    let w2 = arr.iter().find(|w| w["id"] == 2).unwrap();
    let w3 = arr.iter().find(|w| w["id"] == 3).unwrap();
    assert_eq!(w1["geometry"], serde_json::json!([0, 24, 1056, 1056]));
    assert_eq!(w2["geometry"], serde_json::json!([1056, 24, 864, 528]));
    assert_eq!(w3["geometry"], serde_json::json!([1056, 552, 864, 528]));

    // Test set-master: promote window 3 to master position
    let master_res = host.twmctl(&["dispatch", "set-master", "3"])?;
    assert_eq!(master_res["success"], true);
    std::thread::sleep(Duration::from_millis(50));

    let win_list_after_master = host.twmctl(&["get", "windows"])?;
    let arr2 = win_list_after_master.as_array().unwrap();
    let new_w3 = arr2.iter().find(|w| w["id"] == 3).unwrap();
    assert_eq!(
        new_w3["geometry"],
        serde_json::json!([0, 24, 1056, 1056]),
        "window 3 should now be the master window"
    );

    // Test toggle-fullscreen on window 3
    let fs_res = host.twmctl(&["dispatch", "toggle-fullscreen", "3"])?;
    assert_eq!(fs_res["success"], true);
    std::thread::sleep(Duration::from_millis(50));

    let win_fs = host.twmctl(&["get", "windows"])?;
    let arr_fs = win_fs.as_array().unwrap();
    let fs_w3 = arr_fs.iter().find(|w| w["id"] == 3).unwrap();
    assert_eq!(fs_w3["fullscreen"], true);
    assert_eq!(
        fs_w3["geometry"],
        serde_json::json!([0, 0, 1920, 1080]),
        "fullscreen window must cover entire output"
    );

    // Toggle fullscreen back off
    let fs_off = host.twmctl(&["dispatch", "toggle-fullscreen", "3"])?;
    assert_eq!(fs_off["success"], true);

    // Test grid layout with 3 windows
    let grid_res = host.twmctl(&["dispatch", "set-layout", "grid"])?;
    assert_eq!(grid_res["success"], true);
    std::thread::sleep(Duration::from_millis(50));

    let win_grid = host.twmctl(&["get", "windows"])?;
    let arr_grid = win_grid.as_array().unwrap();
    for w in arr_grid {
        let g = w["geometry"].as_array().unwrap();
        assert!(g[2].as_i64().unwrap() > 0 && g[3].as_i64().unwrap() > 0);
    }

    // Test toggle-floating on window 1
    let float_res = host.twmctl(&["dispatch", "toggle-floating", "1"])?;
    assert_eq!(float_res["success"], true);
    std::thread::sleep(Duration::from_millis(50));

    let win_float = host.twmctl(&["get", "windows"])?;
    let arr_float = win_float.as_array().unwrap();
    let float_w1 = arr_float.iter().find(|w| w["id"] == 1).unwrap();
    assert_eq!(float_w1["floating"], true);

    // Test multi-tag toggle: tag toggle 2
    let toggle_tag = host.twmctl(&["dispatch", "tag", "toggle", "2"])?;
    assert_eq!(toggle_tag["success"], true);
    // Active tags should now be 1 | 2 = 3
    assert_eq!(toggle_tag["active_tags"], 3);

    // Clean up clients
    c1.unmap_and_close()?;
    c2.unmap_and_close()?;
    c3.unmap_and_close()?;
    std::thread::sleep(Duration::from_millis(50));

    Ok(())
}
