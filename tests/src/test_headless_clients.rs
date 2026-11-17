// tests/src/test_headless_clients.rs
//
// Autonomous Headless Integration Test Harness for Milestone 2.
//
// Verifies:
// 1. Spawning `twm-host --headless --socket <test-sock-name> --ipc-socket <test-ipc-sock>`
// 2. Synthetic client connects, binds globals, commits buffer, and maps XDG toplevel
// 3. `twmctl get state` shows active output and compositor status
// 4. `twmctl get windows` lists synthetic client with correct title, app_id, geometry
// 5. Zero-downtime hot reload (`twmctl reload` / `SIGUSR1`) keeps synthetic client connected
// 6. Window unmap / client close event updates window list

use anyhow::Result;
use std::time::Duration;
use twm_tests::harness::{HostProcess, SyntheticClient};

#[test]
fn test_headless_synthetic_client_lifecycle() -> Result<()> {
    // Step 1: Boot twm-host in headless mode
    let host = HostProcess::spawn()?;

    // Step 2: Verify `twmctl get state` shows active output and compositor status
    let state = host.twmctl(&["get", "state"])?;
    assert_eq!(
        state["output"], "HEADLESS-1",
        "expected output HEADLESS-1, got: {state}"
    );
    assert_eq!(
        state["status"], "running",
        "expected status 'running', got: {state}"
    );
    assert_eq!(
        state["windows"].as_array().map(|a| a.len()),
        Some(0),
        "windows should initially be empty"
    );

    // Step 3: Connect synthetic client with XDG toplevel role, but NO buffer attached yet.
    // Sol S2 finding: verify that a toplevel without an attached buffer is NOT mapped!
    let title = "Synthetic Client Window";
    let app_id = "synthetic-client-app";
    let mut client = SyntheticClient::connect_unmapped(&host.wayland_sock_path, title, app_id)?;

    // Give compositor a tick to process commit
    std::thread::sleep(Duration::from_millis(50));

    let unmapped_windows = host.twmctl(&["get", "windows"])?;
    let unmapped_list = unmapped_windows.as_array().expect("windows must be an array");
    assert_eq!(
        unmapped_list.len(),
        0,
        "toplevel without an attached buffer should not be mapped in window list: {:?}",
        unmapped_list
    );

    // Step 4: Attach buffer and commit -> window is now mapped
    client.attach_buffer()?;
    std::thread::sleep(Duration::from_millis(50));

    let windows = host.twmctl(&["get", "windows"])?;
    let window_list = windows.as_array().expect("windows must be an array");
    assert_eq!(
        window_list.len(),
        1,
        "expected 1 window after buffer commit, got: {:?}",
        window_list
    );

    let win = &window_list[0];
    assert_eq!(win["title"], title, "window title mismatch");
    assert_eq!(win["app_id"], app_id, "window app_id mismatch");
    assert_eq!(win["focused"], true, "first window should be focused");
    assert!(win["geometry"].is_array(), "geometry should be an array");

    // Step 5: Null-buffer commit unmaps the window without destroying role
    client.detach_buffer()?;
    std::thread::sleep(Duration::from_millis(50));

    let null_buf_windows = host.twmctl(&["get", "windows"])?;
    let null_buf_list = null_buf_windows.as_array().expect("windows must be an array");
    assert_eq!(
        null_buf_list.len(),
        0,
        "null-buffer commit should unmap window from window list: {:?}",
        null_buf_list
    );

    // Step 6: Re-attaching buffer re-maps the window
    client.attach_buffer()?;
    std::thread::sleep(Duration::from_millis(50));

    let reattached_windows = host.twmctl(&["get", "windows"])?;
    let reattached_list = reattached_windows.as_array().expect("windows must be an array");
    assert_eq!(
        reattached_list.len(),
        1,
        "re-attaching buffer should re-map window: {:?}",
        reattached_list
    );

    // Step 7: Hot reload via `twmctl reload` / SIGUSR1
    host.reload()?;

    // Assert that the synthetic client is STILL connected without disconnection!
    assert!(
        client.roundtrip().is_ok(),
        "synthetic client connection dropped after hot-reload!"
    );

    // Assert that window state is preserved across hot reload
    let windows_after_reload = host.twmctl(&["get", "windows"])?;
    let reload_list = windows_after_reload.as_array().expect("windows must be an array");
    assert_eq!(
        reload_list.len(),
        1,
        "window disappeared after hot reload: {:?}",
        reload_list
    );
    assert_eq!(reload_list[0]["title"], title);
    assert_eq!(reload_list[0]["app_id"], app_id);

    // Step 8: Window unmap / client close event updates window list
    client.unmap_and_close()?;
    std::thread::sleep(Duration::from_millis(80));

    let windows_after_close = host.twmctl(&["get", "windows"])?;
    let close_list = windows_after_close.as_array().expect("windows must be an array");
    assert_eq!(
        close_list.len(),
        0,
        "window should be removed from window list after unmap/close, got: {:?}",
        close_list
    );

    Ok(())
}
