// Headless Wayland client lifecycle integration test:
// - toplevel without attached buffer must NOT be mapped
// - attaching a buffer maps it with title/app_id/focus
// - null-buffer commit unmaps without destroying the role
// - re-attaching re-maps it
// - closing removes it cleanly

use anyhow::Result;
use serde_json::json;
use std::time::Duration;
use twm_tests::harness::{wait_until, HostProcess, SyntheticClient};

fn window_count(host: &HostProcess) -> usize {
    host.rpc("get_windows", json!({}))
        .ok()
        .and_then(|v| v.as_array().map(Vec::len))
        .unwrap_or(usize::MAX)
}

#[test]
fn test_headless_synthetic_client_lifecycle() -> Result<()> {
    let host = HostProcess::spawn()?;

    let state = host.rpc("get_state", json!({}))?;
    assert_eq!(state["status"], "running");
    assert_eq!(state["windows"].as_array().map(Vec::len), Some(0));

    let title = "Synthetic Client Window";
    let app_id = "synthetic-client-app";
    let mut client = SyntheticClient::connect_unmapped(&host.wayland_sock_path, title, app_id)?;

    // Give compositor a roundtrip and ensure unbuffered toplevel stays unmapped.
    client.roundtrip()?;
    assert_eq!(
        window_count(&host),
        0,
        "toplevel without an attached buffer must not be mapped"
    );

    // Attach buffer -> window maps.
    client.attach_buffer()?;
    assert!(
        wait_until(Duration::from_secs(2), || window_count(&host) == 1),
        "expected 1 window after buffer commit"
    );

    let windows = host.rpc("get_windows", json!({}))?;
    let win = &windows.as_array().unwrap()[0];
    assert_eq!(win["title"], title);
    assert_eq!(win["app_id"], app_id);
    assert_eq!(win["focused"], true);
    assert!(win["geometry"].is_array());

    // Null-buffer commit unmaps the window without destroying role.
    client.detach_buffer()?;
    assert!(
        wait_until(Duration::from_secs(2), || window_count(&host) == 0),
        "null-buffer commit should unmap window"
    );

    // Re-attaching buffer re-maps the window.
    client.attach_buffer()?;
    assert!(
        wait_until(Duration::from_secs(2), || window_count(&host) == 1),
        "re-attaching buffer should re-map window"
    );

    // Close removes window cleanly.
    client.unmap_and_close()?;
    assert!(
        wait_until(Duration::from_secs(2), || window_count(&host) == 0),
        "window should be removed after unmap/close"
    );

    Ok(())
}
