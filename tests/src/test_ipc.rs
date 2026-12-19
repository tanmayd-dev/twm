// Integration tests for the twm IPC server over a real headless compositor socket.
// Also includes a smoke test invoking the `twmctl` CLI binary directly.

use anyhow::Result;
use serde_json::json;
use std::io::{BufRead, BufReader, Write};
use std::time::{Duration, Instant};
use twm_tests::harness::{send_recv, HostProcess};

#[test]
fn test_ipc_core_rpc_and_cli_smoke() -> Result<()> {
    let host = HostProcess::spawn()?;
    let mut conn = host.connect_ipc()?;

    // ping/pong
    let resp = send_recv(&mut conn, "ping", json!({}))?;
    assert_eq!(resp["jsonrpc"], "2.0");
    assert_eq!(resp["result"]["result"], "pong");

    // get_state contract
    let state = send_recv(&mut conn, "get_state", json!({}))?;
    let s = &state["result"];
    assert!(s.is_object(), "expected object, got: {state}");
    assert!(s.get("active_tags").is_some());
    assert!(s.get("windows").is_some());
    assert!(s.get("layout").is_some());
    assert!(s.get("power_mode").is_some());
    assert_eq!(s["active_tags"], 1);

    // get_windows returns array
    let wins = send_recv(&mut conn, "get_windows", json!({}))?;
    assert!(wins["result"].is_array());

    // get_tags returns 9 tags with tag 1 active
    let tags_resp = send_recv(&mut conn, "get_tags", json!({}))?;
    let tags = tags_resp["result"].as_array().expect("tags should be array");
    assert_eq!(tags.len(), 9);
    assert_eq!(tags[0]["tag"], 1);
    assert_eq!(tags[0]["active"], true);

    // unknown method returns JSON-RPC -32601
    let err = send_recv(&mut conn, "nonexistent_method", json!({}))?;
    assert!(err.get("error").is_some());
    assert_eq!(err["error"]["code"], -32601);

    // injected WM keybinding changes active tag
    let injected = send_recv(
        &mut conn,
        "inject_key",
        json!({"keysym": "2", "state": "press", "modifiers": "super"}),
    )?;
    assert_eq!(injected["result"]["consumed"], true);
    let updated = send_recv(&mut conn, "get_state", json!({}))?;
    assert_eq!(updated["result"]["active_tags"], 2);

    // mock_battery flags perimeter border at low discharging charge
    let bat = send_recv(
        &mut conn,
        "mock_battery",
        json!({"percent": 10, "state": "discharging"}),
    )?;
    assert_eq!(bat["result"]["success"], true);
    assert_eq!(bat["result"]["perimeter_border"], true);

    // multiple requests on the same persistent connection
    for i in 0..5 {
        let ping = send_recv(&mut conn, "ping", json!({}))?;
        assert_eq!(ping["result"]["result"], "pong", "request {i} failed");
    }

    // CLI smoke test: invoke the actual `twmctl` binary once
    let cli_state = host.twmctl_cli(&["get", "state"])?;
    assert_eq!(cli_state["active_tags"], 2);
    assert_eq!(cli_state["status"], "running");

    Ok(())
}

#[test]
fn test_subscribe_ack_and_filtering() -> Result<()> {
    let host = HostProcess::spawn()?;
    let mut sub_conn = host.connect_ipc()?;

    let req = json!({
        "jsonrpc": "2.0",
        "id": 42,
        "method": "subscribe",
        "params": {"events": ["battery_alert"]},
    });
    let mut line = serde_json::to_string(&req)?;
    line.push('\n');
    sub_conn.write_all(line.as_bytes())?;
    sub_conn.flush()?;

    let mut reader = BufReader::new(sub_conn.try_clone()?);
    let mut ack_line = String::new();
    reader.read_line(&mut ack_line)?;
    let ack: serde_json::Value = serde_json::from_str(&ack_line)?;
    assert_eq!(ack["id"], 42);
    assert_eq!(ack["result"]["subscribed"], true);

    // Game event should be filtered out; battery alert should pass through.
    host.rpc("mock_game_start", json!({"app_id": "test_game"}))?;
    host.rpc(
        "mock_battery",
        json!({"percent": 5, "state": "discharging"}),
    )?;

    let mut event_line = String::new();
    reader.read_line(&mut event_line)?;
    let event: serde_json::Value = serde_json::from_str(&event_line)?;
    assert_eq!(
        event["event"], "battery_alert",
        "game event should have been filtered out"
    );

    Ok(())
}

#[test]
fn test_subscriber_clean_eof_on_server_stop() -> Result<()> {
    let host = HostProcess::spawn()?;
    let mut sub_conn = host.connect_ipc()?;

    let req = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "subscribe",
        "params": {"events": []},
    });
    let mut line = serde_json::to_string(&req)?;
    line.push('\n');
    sub_conn.write_all(line.as_bytes())?;
    sub_conn.flush()?;

    let mut reader = BufReader::new(sub_conn.try_clone()?);
    let mut ack_line = String::new();
    reader.read_line(&mut ack_line)?;

    let start = Instant::now();
    drop(host);
    let elapsed = start.elapsed();
    assert!(
        elapsed < Duration::from_secs(3),
        "host shutdown took too long: {elapsed:?}"
    );

    let mut eof_line = String::new();
    let n = reader.read_line(&mut eof_line)?;
    assert_eq!(n, 0, "expected EOF on subscriber stream after shutdown");

    Ok(())
}

#[test]
fn test_sequential_connections_do_not_leak_fds() -> Result<()> {
    let host = HostProcess::spawn()?;

    for i in 0..50 {
        let resp = host.rpc("ping", json!({}))?;
        assert_eq!(resp["result"], "pong", "request {i} failed");
    }

    Ok(())
}
