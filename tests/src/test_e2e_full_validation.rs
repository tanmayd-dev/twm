//! Minimal end-to-end headless smoke test: boot -> map 2 clients -> CLI query -> shutdown.

use anyhow::Result;
use serde_json::json;
use std::time::Duration;
use twm_tests::harness::{wait_until, HostProcess, SyntheticClient};

#[test]
fn test_e2e_headless_smoke() -> Result<()> {
    let host = HostProcess::spawn()?;

    let mut first = SyntheticClient::connect_and_map(&host.wayland_sock_path, "terminal", "foot")?;
    let mut second = SyntheticClient::connect_and_map(&host.wayland_sock_path, "editor", "tim")?;

    assert!(
        wait_until(Duration::from_secs(2), || {
            host.rpc("get_windows", json!({}))
                .ok()
                .and_then(|v| v.as_array().map(Vec::len))
                == Some(2)
        }),
        "expected 2 mapped windows"
    );

    // Verify `twmctl` CLI sees both windows over the IPC socket.
    let cli_windows = host.twmctl_cli(&["get", "windows"])?;
    let arr = cli_windows.as_array().expect("windows array");
    assert_eq!(arr.len(), 2);
    for w in arr {
        let g = w["geometry"].as_array().expect("geometry array");
        assert!(g[2].as_i64().unwrap_or(0) > 0 && g[3].as_i64().unwrap_or(0) > 0);
    }

    first.roundtrip()?;
    second.roundtrip()?;

    first.unmap_and_close()?;
    second.unmap_and_close()?;
    assert!(
        wait_until(Duration::from_secs(2), || {
            host.rpc("get_windows", json!({}))
                .ok()
                .and_then(|v| v.as_array().map(Vec::len))
                == Some(0)
        }),
        "expected windows to unmap cleanly before shutdown"
    );

    Ok(())
}
