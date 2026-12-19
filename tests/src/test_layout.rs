// Layout, tag management, focus cycling, floating, fullscreen, and window close invariants.
// Asserts behavioral invariants (non-overlapping, positive bounds, output coverage,
// master slot ordering, focus transitions) rather than hardcoded pixel constants.

use anyhow::{anyhow, Result};
use serde_json::{json, Value};
use std::time::Duration;
use twm_tests::harness::{wait_until, HostProcess, SyntheticClient};

fn rect(v: &Value) -> [i64; 4] {
    let a = v["geometry"].as_array().expect("geometry array");
    [
        a[0].as_i64().unwrap(),
        a[1].as_i64().unwrap(),
        a[2].as_i64().unwrap(),
        a[3].as_i64().unwrap(),
    ]
}

fn rects_overlap(a: [i64; 4], b: [i64; 4]) -> bool {
    a[0] < b[0] + b[2] && a[0] + a[2] > b[0] && a[1] < b[1] + b[3] && a[1] + a[3] > b[1]
}

fn wait_window_count(host: &HostProcess, expected: usize) -> bool {
    wait_until(Duration::from_secs(2), || {
        host.rpc("get_windows", json!({}))
            .ok()
            .and_then(|v| v.as_array().map(Vec::len))
            == Some(expected)
    })
}

fn output_resolution(host: &HostProcess) -> Result<[i64; 2]> {
    let scene = host.rpc("inspect_scene", json!({}))?;
    let res = scene["resolution"]
        .as_array()
        .ok_or_else(|| anyhow!("missing resolution in inspect_scene"))?;
    Ok([res[0].as_i64().unwrap(), res[1].as_i64().unwrap()])
}

#[test]
fn test_tiling_layouts_tags_and_window_control() -> Result<()> {
    let host = HostProcess::spawn()?;
    let [out_w, out_h] = output_resolution(&host)?;

    let state = host.rpc("get_state", json!({}))?;
    assert_eq!(state["status"], "running");
    assert_eq!(state["active_tags"], 1);

    let mut client1 = SyntheticClient::connect_and_map(&host.wayland_sock_path, "Terminal 1", "foot")?;
    assert!(wait_window_count(&host, 1));
    let mut client2 = SyntheticClient::connect_and_map(&host.wayland_sock_path, "Editor 2", "tim")?;
    assert!(wait_window_count(&host, 2));

    let windows_val = host.rpc("get_windows", json!({}))?;
    let windows = windows_val.as_array().ok_or_else(|| anyhow!("expected windows array"))?;
    let win1 = windows.iter().find(|w| w["id"] == 1).expect("window 1 not found");
    let win2 = windows.iter().find(|w| w["id"] == 2).expect("window 2 not found");
    let g1 = rect(win1);
    let g2 = rect(win2);

    // Master-stack invariants: positive size, non-overlapping, side-by-side within output.
    assert!(g1[2] > 0 && g1[3] > 0 && g2[2] > 0 && g2[3] > 0);
    assert!(!rects_overlap(g1, g2), "tiled windows must not overlap: {g1:?} vs {g2:?}");
    assert!(g1[0] < g2[0], "master should be placed left of stack: {g1:?} vs {g2:?}");
    assert!(g1[2] + g2[2] <= out_w && g1[1] + g1[3] <= out_h);

    // Both clients should have received positive configure sizes.
    client1.roundtrip()?;
    client2.roundtrip()?;
    assert!(matches!(client1.state.last_configure, Some((w, h)) if w > 0 && h > 0));
    assert!(matches!(client2.state.last_configure, Some((w, h)) if w > 0 && h > 0));

    let set_layout_res = host.rpc("dispatch", json!({"action": "set_layout", "layout": "tile"}))?;
    assert_eq!(set_layout_res["success"], true);

    // Move focused window 2 to tag 2 -> only window 1 remains visible on tag 1 and widens.
    host.rpc("dispatch", json!({"action": "focus", "target": "2"}))?;
    let move_res = host.rpc(
        "dispatch",
        json!({"action": "tag", "op": "move_window", "id": null, "tag": 2}),
    )?;
    assert_eq!(move_res["success"], true);

    assert!(wait_until(Duration::from_secs(2), || {
        host.rpc("inspect_scene", json!({}))
            .ok()
            .and_then(|s| s["windows"].as_array().map(Vec::len))
            == Some(1)
    }));

    let all_windows = host.rpc("get_windows", json!({}))?;
    let all_list = all_windows.as_array().unwrap();
    let tag_win1 = all_list.iter().find(|w| w["id"] == 1).unwrap();
    let tag_win2 = all_list.iter().find(|w| w["id"] == 2).unwrap();
    assert_eq!(tag_win1["visible"], true);
    assert_eq!(rect(tag_win1)[2], out_w, "sole window on tag 1 should span full output width");
    assert_eq!(tag_win2["visible"], false);
    assert_eq!(tag_win2["tag"], 2);

    // Switch to tag 2 -> window 2 becomes visible and focused.
    let view_res = host.rpc(
        "dispatch",
        json!({"action": "tag", "op": "view", "tag": 2}),
    )?;
    assert_eq!(view_res["success"], true);
    assert_eq!(view_res["active_tags"], 2);

    assert!(wait_until(Duration::from_secs(2), || {
        host.rpc("inspect_scene", json!({}))
            .ok()
            .and_then(|s| s["windows"].as_array().map(|a| a.len() == 1 && a[0]["id"] == 2))
            == Some(true)
    }));
    assert_eq!(host.rpc("get_focus", json!({}))?["id"], 2);

    // Close window 2 -> client receives xdg_toplevel::close and unmaps cleanly.
    let close_res = host.rpc("dispatch", json!({"action": "close", "id": null}))?;
    assert_eq!(close_res["success"], true);
    assert_eq!(close_res["closed_id"], 2);

    assert!(
        wait_until(Duration::from_secs(2), || {
            let _ = client2.roundtrip();
            client2.state.closed
        }),
        "client2 must receive xdg_toplevel::close"
    );

    client2.unmap_and_close()?;
    assert!(wait_window_count(&host, 1));
    assert_eq!(host.rpc("get_windows", json!({}))?[0]["id"], 1);

    client1.unmap_and_close()?;
    assert!(wait_window_count(&host, 0));

    Ok(())
}

#[test]
fn test_window_actions_focus_cycle_floating_fullscreen_and_master() -> Result<()> {
    let host = HostProcess::spawn()?;
    let [out_w, out_h] = output_resolution(&host)?;

    let mut c1 = SyntheticClient::connect_and_map(&host.wayland_sock_path, "App 1", "app1")?;
    assert!(wait_window_count(&host, 1));
    let mut c2 = SyntheticClient::connect_and_map(&host.wayland_sock_path, "App 2", "app2")?;
    assert!(wait_window_count(&host, 2));
    let mut c3 = SyntheticClient::connect_and_map(&host.wayland_sock_path, "App 3", "app3")?;
    assert!(wait_window_count(&host, 3));

    // Most recently opened window is focused.
    assert_eq!(host.rpc("get_focus", json!({}))?["id"], 3);

    // Focus cycling wraps around cleanly.
    assert_eq!(
        host.rpc("dispatch", json!({"action": "focus", "target": "next"}))?["focused_id"],
        1
    );
    assert_eq!(
        host.rpc("dispatch", json!({"action": "focus", "target": "next"}))?["focused_id"],
        2
    );
    assert_eq!(
        host.rpc("dispatch", json!({"action": "focus", "target": "prev"}))?["focused_id"],
        1
    );

    // 3-window tile layout invariants: all non-overlapping, positive bounds, stack shares column.
    let arr = host.rpc("get_windows", json!({}))?;
    let list = arr.as_array().unwrap();
    let g1 = rect(list.iter().find(|w| w["id"] == 1).unwrap());
    let g2 = rect(list.iter().find(|w| w["id"] == 2).unwrap());
    let g3 = rect(list.iter().find(|w| w["id"] == 3).unwrap());
    assert!(!rects_overlap(g1, g2) && !rects_overlap(g1, g3) && !rects_overlap(g2, g3));
    assert!(g1[0] < g2[0] && g2[0] == g3[0]);
    assert!(g2[1] < g3[1], "stack windows should be split vertically");

    // Promote window 3 to master -> it moves to the left master column.
    let master_res = host.rpc("dispatch", json!({"action": "set_master", "id": 3}))?;
    assert_eq!(master_res["success"], true);
    assert!(wait_until(Duration::from_secs(2), || {
        host.rpc("get_windows", json!({}))
            .ok()
            .and_then(|v| {
                v.as_array()?
                    .iter()
                    .find(|w| w["id"] == 3)
                    .map(|w| rect(w)[0] == g1[0])
            })
            == Some(true)
    }));

    // Toggle fullscreen on window 3 -> covers full output.
    let fs_res = host.rpc("dispatch", json!({"action": "toggle_fullscreen", "id": 3}))?;
    assert_eq!(fs_res["success"], true);
    assert!(wait_until(Duration::from_secs(2), || {
        host.rpc("get_windows", json!({}))
            .ok()
            .and_then(|v| {
                v.as_array()?
                    .iter()
                    .find(|w| w["id"] == 3)
                    .map(|w| w["fullscreen"] == true && rect(w) == [0, 0, out_w, out_h])
            })
            == Some(true)
    }));

    host.rpc("dispatch", json!({"action": "toggle_fullscreen", "id": 3}))?;

    // Toggle floating on window 1.
    let float_res = host.rpc("dispatch", json!({"action": "toggle_floating", "id": 1}))?;
    assert_eq!(float_res["success"], true);
    assert!(wait_until(Duration::from_secs(2), || {
        host.rpc("get_windows", json!({}))
            .ok()
            .and_then(|v| {
                v.as_array()?
                    .iter()
                    .find(|w| w["id"] == 1)
                    .map(|w| w["floating"] == true)
            })
            == Some(true)
    }));

    // Multi-tag toggle: 1 | 2 = 3.
    let toggle_tag = host.rpc(
        "dispatch",
        json!({"action": "tag", "op": "toggle", "tag": 2}),
    )?;
    assert_eq!(toggle_tag["success"], true);
    assert_eq!(toggle_tag["active_tags"], 3);

    c1.unmap_and_close()?;
    c2.unmap_and_close()?;
    c3.unmap_and_close()?;
    assert!(wait_window_count(&host, 0));

    Ok(())
}
