// tests/src/test_ipc.rs
//
// Integration tests for the IPC server.
// These tests start a real IpcServer (in-process, not via dlopen) and talk to
// it over a UNIX socket, so they work without a display server.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

// Pull in the shell library as an rlib
use twm_shell::{
    ipc::server::{ipc_socket_path, IpcServer},
    ipc::observer::ObserverHub,
    ShellState,
};

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn unique_sock_path(test_name: &str) -> PathBuf {
    // Use /tmp so tests don't depend on XDG_RUNTIME_DIR being set
    PathBuf::from(format!("/tmp/twm-test-{}-{}.sock", test_name, std::process::id()))
}

struct TestServer {
    _server: IpcServer,
    sock_path: PathBuf,
}

impl TestServer {
    fn start(test_name: &str) -> anyhow::Result<Self> {
        let sock_path = unique_sock_path(test_name);
        // Override the env var so IpcServer picks up our path
        std::env::set_var("XDG_RUNTIME_DIR", "/tmp");
        // But we cannot control the filename that IpcServer picks, so we
        // need to override it differently. We'll set a custom env var and
        // rely on IpcServer using XDG_RUNTIME_DIR/twm-ipc.sock convention.
        // For tests, we give each test a unique XDG_RUNTIME_DIR sub-path.
        let test_dir = format!("/tmp/twm-test-{}-{}", test_name, std::process::id());
        std::fs::create_dir_all(&test_dir)?;
        std::env::set_var("XDG_RUNTIME_DIR", &test_dir);

        let state = Arc::new(Mutex::new(ShellState::new()));
        let observer = Arc::new(ObserverHub::new());
        let server = IpcServer::start(Arc::clone(&state), Arc::clone(&observer))?;

        let sock = PathBuf::from(&test_dir).join("twm-ipc.sock");
        // Give the thread a moment to bind
        std::thread::sleep(Duration::from_millis(50));

        Ok(TestServer {
            _server: server,
            sock_path: sock,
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
