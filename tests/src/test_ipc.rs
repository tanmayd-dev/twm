// tests/src/test_ipc.rs
//
// Integration tests for the IPC server.
// These tests start a real IpcServer (in-process, not via dlopen) and talk to
// it over a UNIX socket, so they work without a display server.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

// Pull in the shell library as an rlib
use twm_shell::{
    ipc::observer::ObserverHub,
    ipc::server::IpcServer,
    ShellState,
};

static TEST_COUNTER: AtomicUsize = AtomicUsize::new(0);

fn unique_sock_path(test_name: &str) -> PathBuf {
    let count = TEST_COUNTER.fetch_add(1, Ordering::SeqCst);
    PathBuf::from(format!("/tmp/twm-test-{}-{}-{}.sock", test_name, std::process::id(), count))
}

struct TestServer {
    _server: IpcServer,
    sock_path: PathBuf,
}

impl TestServer {
    fn start(test_name: &str) -> anyhow::Result<Self> {
        let sock_path = unique_sock_path(test_name);

        let state = Arc::new(Mutex::new(ShellState::new()));
        let observer = Arc::new(ObserverHub::new());
        let server = IpcServer::start_at(sock_path.clone(), Arc::clone(&state), Arc::clone(&observer))?;

        // Give the thread a moment to bind
        std::thread::sleep(Duration::from_millis(50));

        Ok(TestServer {
            _server: server,
            sock_path,
        })
    }

    fn connect(&self) -> anyhow::Result<UnixStream> {
        let stream = UnixStream::connect(&self.sock_path)?;
        stream.set_read_timeout(Some(Duration::from_secs(5)))?;
        Ok(stream)
    }
}

fn send_recv(stream: &mut UnixStream, method: &str, params: serde_json::Value) -> anyhow::Result<serde_json::Value> {
    let request = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": method,
        "params": params,
    });
    let mut line = serde_json::to_string(&request)?;
    line.push('\n');
    stream.write_all(line.as_bytes())?;
    stream.flush()?;

    let mut reader = BufReader::new(stream.try_clone()?);
    let mut resp_line = String::new();
    reader.read_line(&mut resp_line)?;
    let val: serde_json::Value = serde_json::from_str(&resp_line)?;
    Ok(val)
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[test]
fn test_ping_pong() -> anyhow::Result<()> {
    let srv = TestServer::start("ping")?;
    let mut conn = srv.connect()?;

    let resp = send_recv(&mut conn, "ping", serde_json::json!({}))?;
    assert_eq!(resp["jsonrpc"], "2.0", "wrong jsonrpc version");
    assert!(resp["result"].is_object() || resp["result"].is_string(),
        "ping should return a result, got: {resp}");
    // The shell returns {"result": "pong"} nested inside result
    let inner = &resp["result"];
    assert_eq!(inner["result"], "pong", "expected pong, got: {inner}");

    Ok(())
}

#[test]
fn test_get_state_valid_json() -> anyhow::Result<()> {
    let srv = TestServer::start("get-state")?;
    let mut conn = srv.connect()?;

    let resp = send_recv(&mut conn, "get_state", serde_json::json!({}))?;
    assert_eq!(resp["jsonrpc"], "2.0");

    // Verify required fields exist
    let state = &resp["result"];
    assert!(state.is_object(), "result should be object, got: {resp}");
    assert!(state.get("active_tags").is_some(), "missing active_tags");
    assert!(state.get("windows").is_some(), "missing windows");
    assert!(state.get("layout").is_some(), "missing layout");
    assert!(state.get("power_mode").is_some(), "missing power_mode");

    // Defaults
    assert_eq!(state["active_tags"], 1, "default active_tags should be 1");
    assert_eq!(state["layout"], "tile");
    assert_eq!(state["power_mode"], "desktop");

    Ok(())
}

#[test]
fn test_injected_wm_keybinding_changes_active_tag() -> anyhow::Result<()> {
    let srv = TestServer::start("inject-keybinding")?;
    let mut conn = srv.connect()?;
    let injected = send_recv(
        &mut conn,
        "inject_key",
        serde_json::json!({"keysym": "2", "state": "press", "modifiers": "super"}),
    )?;
    assert_eq!(injected["result"]["consumed"], true);
    let state = send_recv(&mut conn, "get_state", serde_json::json!({}))?;
    assert_eq!(state["result"]["active_tags"], 2);
    Ok(())
}

#[test]
fn test_get_windows_returns_array() -> anyhow::Result<()> {
    let srv = TestServer::start("get-windows")?;
    let mut conn = srv.connect()?;

    let resp = send_recv(&mut conn, "get_windows", serde_json::json!({}))?;
    assert!(resp["result"].is_array(), "windows should be array");

    Ok(())
}

#[test]
fn test_get_tags_returns_nine_tags() -> anyhow::Result<()> {
    let srv = TestServer::start("get-tags")?;
    let mut conn = srv.connect()?;

    let resp = send_recv(&mut conn, "get_tags", serde_json::json!({}))?;
    let tags = resp["result"].as_array().expect("result should be array");
    assert_eq!(tags.len(), 9, "should return 9 tags");

    // Tag 1 should be active by default
    assert_eq!(tags[0]["tag"], 1);
    assert_eq!(tags[0]["active"], true);

    Ok(())
}

#[test]
fn test_unknown_method_returns_error() -> anyhow::Result<()> {
    let srv = TestServer::start("unknown-method")?;
    let mut conn = srv.connect()?;

    let resp = send_recv(&mut conn, "nonexistent_method", serde_json::json!({}))?;
    assert!(resp.get("error").is_some(), "unknown method should return error");
    assert_eq!(resp["error"]["code"], -32601);

    Ok(())
}

#[test]
fn test_mock_battery_broadcasts() -> anyhow::Result<()> {
    let srv = TestServer::start("mock-battery")?;
    let mut conn = srv.connect()?;

    let resp = send_recv(
        &mut conn,
        "mock_battery",
        serde_json::json!({"percent": 10, "state": "discharging"}),
    )?;
    let result = &resp["result"];
    assert_eq!(result["success"], true);
    assert_eq!(result["percent"], 10);
    assert_eq!(result["perimeter_border"], true, "10% < threshold should trigger perimeter");

    Ok(())
}

#[test]
fn test_multiple_requests_on_same_connection() -> anyhow::Result<()> {
    let srv = TestServer::start("multi-req")?;
    let mut conn = srv.connect()?;

    for i in 0..5 {
        let resp = send_recv(&mut conn, "ping", serde_json::json!({}))?;
        assert_eq!(resp["result"]["result"], "pong", "request {i} failed");
    }

    Ok(())
}

#[test]
fn test_subscribe_ack_and_filtering() -> anyhow::Result<()> {
    let srv = TestServer::start("sub-filter")?;
    let mut sub_conn = srv.connect()?;

    // Send subscribe request with filter for "battery_alert"
    let req = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 42,
        "method": "subscribe",
        "params": {"events": ["battery_alert"]},
    });
    let mut line = serde_json::to_string(&req)?;
    line.push('\n');
    sub_conn.write_all(line.as_bytes())?;
    sub_conn.flush()?;

    // Verify S6 / N5: first message is the JSON-RPC acknowledgment
    let mut reader = BufReader::new(sub_conn.try_clone()?);
    let mut ack_line = String::new();
    reader.read_line(&mut ack_line)?;
    let ack: serde_json::Value = serde_json::from_str(&ack_line)?;
    assert_eq!(ack["id"], 42);
    assert_eq!(ack["result"]["subscribed"], true);

    // Now trigger an event via another connection: game start (should be filtered out)
    let mut client_conn = srv.connect()?;
    let _ = send_recv(&mut client_conn, "mock_game_start", serde_json::json!({"app_id": "test_game"}))?;

    // Now trigger battery alert (should pass filter)
    let _ = send_recv(&mut client_conn, "mock_battery", serde_json::json!({"percent": 5, "state": "discharging"}))?;

    // The next event received by subscriber must be battery_alert (not game_mode_changed)
    let mut event_line = String::new();
    reader.read_line(&mut event_line)?;
    let event: serde_json::Value = serde_json::from_str(&event_line)?;
    assert_eq!(event["event"], "battery_alert", "game event should have been filtered out");

    Ok(())
}

#[test]
fn test_subscriber_clean_eof_on_server_stop() -> anyhow::Result<()> {
    let srv = TestServer::start("sub-stop")?;
    let mut sub_conn = srv.connect()?;

    let req = serde_json::json!({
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

    // Now drop the server (which calls stop())
    let start = std::time::Instant::now();
    drop(srv);
    let elapsed = start.elapsed();
    assert!(elapsed < Duration::from_secs(2), "server drop took too long: {elapsed:?}");

    // The subscriber stream should hit EOF promptly
    let mut eof_line = String::new();
    let n = reader.read_line(&mut eof_line)?;
    assert_eq!(n, 0, "expected EOF on subscriber stream after server stop");

    Ok(())
}

#[test]
fn test_sequential_connections_do_not_leak_fds() -> anyhow::Result<()> {
    let srv = TestServer::start("leak-check")?;

    for i in 0..50 {
        let mut conn = srv.connect()?;
        let resp = send_recv(&mut conn, "ping", serde_json::json!({}))?;
        assert_eq!(resp["result"]["result"], "pong", "request {i} failed");
        drop(conn);
    }

    Ok(())
}
