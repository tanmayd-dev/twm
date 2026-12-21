//! twmctl — command-line IPC client for twm compositor
//!
//! Connects to `$XDG_RUNTIME_DIR/twm-ipc.sock` and sends JSON-RPC 2.0
//! requests, pretty-printing the response.

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use serde_json::{json, Value};
use std::{
    env,
    io::{self, BufRead, BufReader, Read, Write},
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
};

// ---------------------------------------------------------------------------
// CLI definition
// ---------------------------------------------------------------------------

#[derive(Parser, Debug)]
#[command(
    name = "twmctl",
    about = "Control and inspect the twm Wayland compositor",
    version
)]
struct Cli {
    /// IPC socket path (overrides $XDG_RUNTIME_DIR/twm-ipc.sock)
    #[arg(long, global = true)]
    socket: Option<PathBuf>,

    /// Socket read timeout in milliseconds (0 = no timeout)
    #[arg(long, global = true, default_value_t = 10_000)]
    timeout: u64,

    /// Emit multi-line pretty-printed JSON output
    #[arg(long, global = true, conflicts_with = "compact")]
    pretty: bool,

    /// Emit compact single-line JSON output (default)
    #[arg(long, global = true)]
    compact: bool,

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Health-check the compositor IPC socket
    Ping,
    /// Query compositor state
    Get {
        #[command(subcommand)]
        what: GetSubcommand,
    },
    /// Dispatch a window manager action
    Dispatch {
        #[command(subcommand)]
        action: DispatchSubcommand,
    },
    /// Spotlight HUD control
    Spotlight {
        #[command(subcommand)]
        action: SpotlightSubcommand,
    },
    /// Dock control
    Dock {
        #[command(subcommand)]
        action: DockSubcommand,
    },
    /// Radial menu control
    RadialMenu {
        #[command(subcommand)]
        action: Option<RadialMenuSubcommand>,
    },
    /// On-screen keyboard control
    Osk {
        #[command(subcommand)]
        action: Option<OskSubcommand>,
    },
    /// Native system menu overlay control
    Sysmenu {
        #[command(subcommand)]
        action: Option<SysmenuSubcommand>,
    },
    /// Gracefully quit the compositor
    Quit,
    /// Subscribe to live event stream (blocks until Ctrl-C / --count / --timeout-ms / disconnect)
    Subscribe {
        /// Event filter names (omit to receive all)
        events: Vec<String>,
        /// Stop after receiving N events
        #[arg(long)]
        count: Option<usize>,
        /// Stop after T milliseconds
        #[arg(long)]
        timeout_ms: Option<u64>,
    },
    /// Inject synthetic input events
    Inject {
        #[command(subcommand)]
        kind: InjectSubcommand,
    },
    /// Mock system state for testing
    Mock {
        #[command(subcommand)]
        kind: MockSubcommand,
    },
    /// Inspect or control hardware-safe game mode
    Gamemode {
        #[command(subcommand)]
        action: Option<GameModeSubcommand>,
    },
    /// Inspect or toggle the Zen browser scratchpad
    Scratchpad {
        #[command(subcommand)]
        action: Option<ScratchpadSubcommand>,
    },
    /// Show compositor performance metrics
    Metrics {
        /// Trigger an on-demand CPU scene-composition sample
        #[arg(long)]
        sample: bool,
        /// Reset accumulated latency samples
        #[arg(long)]
        reset: bool,
    },
    /// Inspect or control the supervised foot --server process
    Foot {
        #[arg(value_enum, default_value_t = FootAction::Status)]
        action: FootAction,
    },
    /// Dump the compositor scene graph
    InspectScene,
    /// Structured UI snapshot (windows, bar, overlays, hitboxes, animations)
    Snapshot,
    /// Control any overlay or bar popup (spotlight, sysmenu, volume_popup, etc.)
    Overlay {
        /// Overlay/popup name
        name: String,
        /// Action: show, hide, toggle, or status
        #[arg(default_value = "status")]
        op: String,
    },
    /// Wait deterministically for an event, window, overlay, or idle state
    WaitFor {
        #[command(subcommand)]
        target: WaitForSubcommand,
    },
    /// Spawn a command detached on the compositor's session
    Spawn {
        /// Switch to this tag before spawning
        #[arg(long)]
        tag: Option<u32>,
        /// Command and arguments
        #[arg(required = true, trailing_var_arg = true, allow_hyphen_values = true)]
        cmd: Vec<String>,
    },
    /// Capture a screenshot
    Screenshot {
        /// Output file path (PNG)
        #[arg(long, default_value = "/tmp/twm-screenshot.png")]
        output: PathBuf,
        /// Optional crop region as x,y,w,h
        #[arg(long)]
        region: Option<String>,
        /// Optional window id to crop to
        #[arg(long)]
        window: Option<u32>,
        /// Trigger native interactive/direct capture mode (region|window|screen)
        #[arg(long)]
        mode: Option<String>,
    },
    /// Record an MP4 video via compositor screenshots piped into ffmpeg
    Record {
        /// Output video file path (MP4)
        #[arg(long, default_value = "/tmp/twm-recording.mp4")]
        output: PathBuf,
        /// Recording duration in seconds
        #[arg(long, default_value_t = 3.0)]
        duration: f64,
        /// Target frames per second
        #[arg(long, default_value_t = 10)]
        fps: u32,
    },
    /// Bar widget management
    Bar {
        #[command(subcommand)]
        action: BarSubcommand,
    },
}

// ---------------------------------------------------------------------------
// Sub-command enums
// ---------------------------------------------------------------------------

#[derive(Subcommand, Debug)]
enum GetSubcommand {
    /// Full compositor state
    State,
    /// All mapped windows
    Windows,
    /// Currently focused window
    Focus,
    /// Tag (workspace) states
    Tags,
    /// Current power mode
    PowerMode,
}

#[derive(Subcommand, Debug)]
enum DispatchSubcommand {
    /// Change window focus
    Focus {
        /// next, prev, or a numeric window id
        target: String,
    },
    /// Close a window (omit id for focused window)
    Close { id: Option<u32> },
    /// Toggle floating state
    ToggleFloating { id: Option<u32> },
    /// Toggle fullscreen state
    ToggleFullscreen { id: Option<u32> },
    /// Promote window to master position
    SetMaster { id: Option<u32> },
    /// Set the active layout
    SetLayout {
        /// tile (per-window floating is toggled separately)
        layout: String,
    },
    /// Move focused window to/from scratchpad
    ScratchpadMove,
    /// Toggle scratchpad window visibility
    ScratchpadToggle,
    /// Tag (workspace) operations
    Tag {
        #[command(subcommand)]
        op: TagSubcommand,
    },
    /// Toggle tablet surface confinement to focused window
    ToggleTabletConfinement,
    /// Set window geometry [x, y, w, h]
    SetGeometry {
        #[arg(long)]
        id: Option<u32>,
        #[arg(num_args = 4)]
        geometry: Vec<i32>,
    },
}

#[derive(Subcommand, Debug)]
enum TagSubcommand {
    /// Switch to tag
    View { tag: u32 },
    /// Toggle multi-tag view
    Toggle { tag: u32 },
    /// Move a window to a tag (e.g. `move-window 2` or `move-window <id> 2`)
    MoveWindow {
        #[arg(num_args = 1..=2)]
        args: Vec<u32>,
    },
}

#[derive(Subcommand, Debug)]
enum SpotlightSubcommand {
    Show,
    Hide,
    Toggle,
    /// Send a search query
    Query {
        text: String,
    },
}

#[derive(Subcommand, Debug)]
enum DockSubcommand {
    Show,
    Hide,
}

#[derive(Subcommand, Debug)]
enum RadialMenuSubcommand {
    Show,
    Hide,
    /// Select a slice by index
    Select {
        slice: u32,
    },
}

#[derive(Subcommand, Debug)]
enum OskSubcommand {
    Show,
    Hide,
    Toggle,
    Navigate { d_row: i32, d_col: i32 },
    Press,
}

#[derive(Subcommand, Debug)]
enum SysmenuSubcommand {
    Show,
    Hide,
    Toggle,
}

#[derive(Subcommand, Debug)]
enum InjectSubcommand {
    /// Inject a keyboard event
    Key {
        keysym: String,
        /// press or release
        #[arg(default_value = "press")]
        state: String,
        /// Modifier chord, for example super, super+shift, or super+ctrl
        #[arg(long, default_value = "")]
        modifiers: String,
    },
    /// Inject pointer motion / click
    Pointer {
        x: f64,
        y: f64,
        /// Mouse button number to click
        click: Option<u32>,
        /// Pointer state: motion, press, release, or click
        #[arg(long)]
        state: Option<String>,
    },
    /// Inject gamepad input
    Gamepad {
        button_or_axis: String,
        #[arg(allow_hyphen_values = true)]
        value: f64,
    },
    /// Inject tablet stylus input
    Tablet {
        #[arg(allow_hyphen_values = true)]
        x: f64,
        #[arg(allow_hyphen_values = true)]
        y: f64,
        #[arg(allow_hyphen_values = true)]
        pressure: f64,
        #[arg(allow_hyphen_values = true)]
        tilt_x: f64,
        #[arg(allow_hyphen_values = true)]
        tilt_y: f64,
    },
}

#[derive(Subcommand, Debug)]
enum MockSubcommand {
    /// Mock battery state
    Battery {
        percent: u32,
        /// charging or discharging
        #[arg(default_value = "discharging")]
        state: String,
    },
    /// Mock game launch
    GameStart { app_id: String },
    /// Mock game exit
    GameStop,
}

#[derive(Subcommand, Debug)]
enum GameModeSubcommand {
    Status,
    Enable,
    Disable,
    TrackPid { pid: i32 },
}
#[derive(Subcommand, Debug)]
enum ScratchpadSubcommand {
    Status,
    Toggle,
}

#[derive(clap::ValueEnum, Clone, Debug)]
enum FootAction {
    Start,
    Stop,
    Restart,
    Status,
}

#[derive(Subcommand, Debug)]
enum WaitForSubcommand {
    /// Wait for a compositor event by name
    Event {
        name: String,
        #[arg(long, default_value_t = 5000)]
        timeout_ms: u64,
    },
    /// Wait for a window matching criteria to appear (or disappear with --gone)
    Window {
        #[arg(long)]
        app_id: Option<String>,
        #[arg(long)]
        title: Option<String>,
        #[arg(long)]
        id: Option<u32>,
        #[arg(long)]
        gone: bool,
        #[arg(long, default_value_t = 5000)]
        timeout_ms: u64,
    },
    /// Wait for an overlay/popup to reach a visibility state
    Overlay {
        name: String,
        #[arg(long, default_value_t = true, action = clap::ArgAction::Set)]
        visible: bool,
        #[arg(long, default_value_t = 5000)]
        timeout_ms: u64,
    },
    /// Wait until all animations and pending configures settle
    Idle {
        #[arg(long, default_value_t = 5000)]
        timeout_ms: u64,
    },
}

#[derive(Subcommand, Debug)]
enum BarSubcommand {
    /// Push a custom widget to the status bar
    PushWidget {
        #[arg(long)]
        id: String,
        #[arg(long)]
        icon: Option<String>,
        #[arg(long)]
        text: String,
        #[arg(long)]
        click: Option<String>,
    },
}

// ---------------------------------------------------------------------------
// IPC connection helpers
// ---------------------------------------------------------------------------

fn socket_path(override_path: Option<&PathBuf>) -> PathBuf {
    if let Some(p) = override_path {
        return p.clone();
    }
    if let Ok(sock) = env::var("TWM_IPC_SOCKET") {
        if !sock.is_empty() {
            return PathBuf::from(sock);
        }
    }
    if let Ok(dir) = env::var("XDG_RUNTIME_DIR") {
        return PathBuf::from(dir).join("twm-ipc.sock");
    }
    PathBuf::from("/tmp/twm-ipc.sock")
}

fn send_raw_bytes(sock_path: &Path, payload: &[u8]) -> Result<()> {
    let mut stream = UnixStream::connect(sock_path)
        .with_context(|| format!("connecting to {}", sock_path.display()))?;
    let _ = stream.set_read_timeout(Some(std::time::Duration::from_millis(10_000)));
    stream.write_all(payload)?;

    let mut resp = Vec::with_capacity(4096);
    let mut chunk = [0u8; 4096];
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                if let Some(nl) = chunk[..n].iter().position(|&b| b == b'\n') {
                    resp.extend_from_slice(&chunk[..=nl]);
                    break;
                }
                resp.extend_from_slice(&chunk[..n]);
            }
            Err(ref e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e.into()),
        }
    }

    let stdout = io::stdout();
    let mut out = stdout.lock();
    out.write_all(&resp)?;
    out.flush()?;

    if let Ok(val) = serde_json::from_slice::<Value>(&resp) {
        check_rpc_error(&val)?;
    }
    Ok(())
}

fn check_rpc_error(resp: &Value) -> Result<()> {
    if let Some(err) = resp.get("error") {
        let code = err.get("code").and_then(|v| v.as_i64()).unwrap_or(-1);
        let msg = err
            .get("message")
            .and_then(|v| v.as_str())
            .unwrap_or("unknown IPC error");
        anyhow::bail!("IPC error {code}: {msg}");
    }
    if let Some(result) = resp.get("result") {
        if result.get("success").and_then(|v| v.as_bool()) == Some(false) {
            let reason = result
                .get("reason")
                .and_then(|v| v.as_str())
                .unwrap_or("operation returned success=false");
            anyhow::bail!("IPC failed: {reason}");
        }
    }
    Ok(())
}

fn send_request_raw(sock_path: &Path, method: &str, params: Value) -> Result<()> {
    let mut payload = Vec::with_capacity(128);
    payload.extend_from_slice(br#"{"jsonrpc":"2.0","id":1,"method":"#);
    serde_json::to_writer(&mut payload, method)?;
    payload.extend_from_slice(br#","params":"#);
    serde_json::to_writer(&mut payload, &params)?;
    payload.extend_from_slice(b"}\n");
    send_raw_bytes(sock_path, &payload)
}

fn try_fast_path() -> Result<bool> {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() {
        return Ok(false);
    }
    if args.iter().any(|a| {
        matches!(
            a.as_str(),
            "-h" | "--help"
                | "-V"
                | "--version"
                | "--socket"
                | "--timeout"
                | "--pretty"
                | "--compact"
        )
    }) {
        return Ok(false);
    }

    let slices: Vec<&str> = args.iter().map(String::as_str).collect();
    let sock = socket_path(None);

    let static_req: Option<&[u8]> = match slices.as_slice() {
        ["get", "state"] => Some(br#"{"jsonrpc":"2.0","id":1,"method":"get_state","params":{}}
"#),
        ["get", "windows"] => Some(br#"{"jsonrpc":"2.0","id":1,"method":"get_windows","params":{}}
"#),
        ["get", "focus"] => Some(br#"{"jsonrpc":"2.0","id":1,"method":"get_focus","params":{}}
"#),
        ["get", "tags"] => Some(br#"{"jsonrpc":"2.0","id":1,"method":"get_tags","params":{}}
"#),
        ["get", "power-mode"] => Some(br#"{"jsonrpc":"2.0","id":1,"method":"get_power_mode","params":{}}
"#),
        ["inspect-scene"] => Some(br#"{"jsonrpc":"2.0","id":1,"method":"inspect_scene","params":{}}
"#),
        ["snapshot"] => Some(br#"{"jsonrpc":"2.0","id":1,"method":"snapshot","params":{}}
"#),
        ["ping"] => Some(br#"{"jsonrpc":"2.0","id":1,"method":"ping","params":{}}
"#),
        ["metrics"] => Some(br#"{"jsonrpc":"2.0","id":1,"method":"metrics","params":{}}
"#),
        ["quit"] => Some(br#"{"jsonrpc":"2.0","id":1,"method":"quit","params":{}}
"#),
        ["spotlight", "show"] => Some(br#"{"jsonrpc":"2.0","id":1,"method":"spotlight","params":{"op":"show"}}
"#),
        ["spotlight", "hide"] => Some(br#"{"jsonrpc":"2.0","id":1,"method":"spotlight","params":{"op":"hide"}}
"#),
        ["spotlight", "toggle"] => Some(br#"{"jsonrpc":"2.0","id":1,"method":"spotlight","params":{"op":"toggle"}}
"#),
        ["dock", "show"] => Some(br#"{"jsonrpc":"2.0","id":1,"method":"dock","params":{"op":"show"}}
"#),
        ["dock", "hide"] => Some(br#"{"jsonrpc":"2.0","id":1,"method":"dock","params":{"op":"hide"}}
"#),
        ["sysmenu"] | ["sysmenu", "toggle"] => Some(br#"{"jsonrpc":"2.0","id":1,"method":"sysmenu","params":{"op":"toggle"}}
"#),
        ["sysmenu", "show"] => Some(br#"{"jsonrpc":"2.0","id":1,"method":"sysmenu","params":{"op":"show"}}
"#),
        ["sysmenu", "hide"] => Some(br#"{"jsonrpc":"2.0","id":1,"method":"sysmenu","params":{"op":"hide"}}
"#),
        ["gamemode"] | ["gamemode", "status"] => Some(br#"{"jsonrpc":"2.0","id":1,"method":"gamemode","params":{"action":"status"}}
"#),
        ["gamemode", "enable"] => Some(br#"{"jsonrpc":"2.0","id":1,"method":"gamemode","params":{"action":"enable"}}
"#),
        ["gamemode", "disable"] => Some(br#"{"jsonrpc":"2.0","id":1,"method":"gamemode","params":{"action":"disable"}}
"#),
        ["scratchpad"] | ["scratchpad", "status"] => Some(br#"{"jsonrpc":"2.0","id":1,"method":"scratchpad","params":{"action":"status"}}
"#),
        ["scratchpad", "toggle"] => Some(br#"{"jsonrpc":"2.0","id":1,"method":"scratchpad","params":{"action":"toggle"}}
"#),
        ["dispatch", "close"] => Some(br#"{"jsonrpc":"2.0","id":1,"method":"dispatch","params":{"action":"close","id":null}}
"#),
        ["dispatch", "toggle-floating"] => Some(br#"{"jsonrpc":"2.0","id":1,"method":"dispatch","params":{"action":"toggle_floating","id":null}}
"#),
        ["dispatch", "toggle-fullscreen"] => Some(br#"{"jsonrpc":"2.0","id":1,"method":"dispatch","params":{"action":"toggle_fullscreen","id":null}}
"#),
        ["dispatch", "set-master"] => Some(br#"{"jsonrpc":"2.0","id":1,"method":"dispatch","params":{"action":"set_master","id":null}}
"#),
        ["dispatch", "scratchpad-move"] => Some(br#"{"jsonrpc":"2.0","id":1,"method":"dispatch","params":{"action":"scratchpad_move"}}
"#),
        ["dispatch", "scratchpad-toggle"] => Some(br#"{"jsonrpc":"2.0","id":1,"method":"dispatch","params":{"action":"scratchpad_toggle"}}
"#),
        ["dispatch", "toggle-tablet-confinement"] => Some(br#"{"jsonrpc":"2.0","id":1,"method":"dispatch","params":{"action":"toggle_tablet_confinement"}}
"#),
        ["dispatch", "focus", "next"] => Some(br#"{"jsonrpc":"2.0","id":1,"method":"dispatch","params":{"action":"focus","target":"next"}}
"#),
        ["dispatch", "focus", "prev"] => Some(br#"{"jsonrpc":"2.0","id":1,"method":"dispatch","params":{"action":"focus","target":"prev"}}
"#),
        _ => None,
    };

    if let Some(payload) = static_req {
        send_raw_bytes(&sock, payload)?;
        return Ok(true);
    }

    match slices.as_slice() {
        ["dispatch", "focus", target] => {
            send_request_raw(&sock, "dispatch", json!({"action": "focus", "target": target}))?;
            Ok(true)
        }
        ["dispatch", "set-layout", layout] => {
            send_request_raw(&sock, "dispatch", json!({"action": "set_layout", "layout": layout}))?;
            Ok(true)
        }
        ["dispatch", "tag", "view", tag_str] => {
            if let Ok(tag) = tag_str.parse::<u32>() {
                send_request_raw(&sock, "dispatch", json!({"action": "tag", "op": "view", "tag": tag}))?;
                return Ok(true);
            }
            Ok(false)
        }
        ["dispatch", "tag", "toggle", tag_str] => {
            if let Ok(tag) = tag_str.parse::<u32>() {
                send_request_raw(&sock, "dispatch", json!({"action": "tag", "op": "toggle", "tag": tag}))?;
                return Ok(true);
            }
            Ok(false)
        }
        ["dispatch", "tag", "move-window", tag_str] => {
            if let Ok(tag) = tag_str.parse::<u32>() {
                send_request_raw(&sock, "dispatch", json!({"action": "tag", "op": "move_window", "id": null, "tag": tag}))?;
                return Ok(true);
            }
            Ok(false)
        }
        ["spotlight", "query", text] => {
            send_request_raw(&sock, "spotlight", json!({"op": "query", "text": text}))?;
            Ok(true)
        }
        _ => Ok(false),
    }
}

fn send_request(
    sock_path: &PathBuf,
    method: &str,
    params: Value,
    timeout_ms: u64,
) -> Result<Value> {
    let mut stream = UnixStream::connect(sock_path)
        .with_context(|| format!("connecting to {}", sock_path.display()))?;
    if timeout_ms > 0 {
        stream.set_read_timeout(Some(std::time::Duration::from_millis(timeout_ms)))?;
    }

    let mut payload = Vec::with_capacity(128);
    payload.extend_from_slice(br#"{"jsonrpc":"2.0","id":1,"method":"#);
    serde_json::to_writer(&mut payload, method)?;
    payload.extend_from_slice(br#","params":"#);
    serde_json::to_writer(&mut payload, &params)?;
    payload.extend_from_slice(b"}\n");
    stream.write_all(&payload)?;

    let mut resp_bytes = Vec::with_capacity(4096);
    let mut chunk = [0u8; 4096];
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                if let Some(nl) = chunk[..n].iter().position(|&b| b == b'\n') {
                    resp_bytes.extend_from_slice(&chunk[..nl]);
                    break;
                }
                resp_bytes.extend_from_slice(&chunk[..n]);
            }
            Err(ref e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e.into()),
        }
    }

    let response: Value =
        serde_json::from_slice(&resp_bytes).context("parsing server response")?;
    Ok(response)
}

fn emit_response(value: &Value, pretty: bool) -> Result<()> {
    let stdout = io::stdout();
    let mut out = stdout.lock();
    if pretty {
        serde_json::to_writer_pretty(&mut out, value)?;
    } else {
        serde_json::to_writer(&mut out, value)?;
    }
    out.write_all(b"\n")?;
    out.flush()?;
    check_rpc_error(value)
}

// ---------------------------------------------------------------------------
// Subscribe (streaming)
// ---------------------------------------------------------------------------

fn subscribe(
    sock_path: &PathBuf,
    events: Vec<String>,
    count: Option<usize>,
    timeout_ms: Option<u64>,
    pretty: bool,
) -> Result<()> {
    let stream = UnixStream::connect(sock_path)
        .with_context(|| format!("connecting to {}", sock_path.display()))?;
    if let Some(ms) = timeout_ms {
        if ms > 0 {
            stream.set_read_timeout(Some(std::time::Duration::from_millis(ms.min(200))))?;
        }
    }

    let mut writer = stream.try_clone().context("cloning stream for write")?;
    let mut reader = BufReader::new(stream);

    let request = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "subscribe",
        "params": {"events": events},
    });
    let mut line = serde_json::to_string(&request)?;
    line.push('\n');
    writer.write_all(line.as_bytes())?;
    writer.flush()?;

    eprintln!("Subscribed. Listening for events (Ctrl-C to quit)…");
    let deadline = timeout_ms
        .filter(|&ms| ms > 0)
        .map(|ms| std::time::Instant::now() + std::time::Duration::from_millis(ms));
    let mut seen_ack = false;
    let mut received = 0usize;
    let mut buf = String::new();
    loop {
        if let Some(dl) = deadline {
            if std::time::Instant::now() >= dl {
                break;
            }
        }
        buf.clear();
        match reader.read_line(&mut buf) {
            Ok(0) => break,
            Ok(_) => {
                let l = buf.trim_end_matches(['\r', '\n']);
                if l.is_empty() {
                    continue;
                }
                if let Ok(val) = serde_json::from_str::<Value>(l) {
                    if pretty {
                        println!("{}", serde_json::to_string_pretty(&val)?);
                    } else {
                        println!("{}", serde_json::to_string(&val)?);
                    }
                    if !seen_ack && val.get("result").is_some() {
                        seen_ack = true;
                        continue;
                    }
                } else {
                    println!("{l}");
                }
                received += 1;
                if let Some(max) = count {
                    if received >= max {
                        break;
                    }
                }
            }
            Err(ref e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut | io::ErrorKind::Interrupted
                ) =>
            {
                continue;
            }
            Err(_) => break,
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Record (screenshot sequence -> ffmpeg MP4)
// ---------------------------------------------------------------------------

fn run_record(
    sock_path: &PathBuf,
    output: &Path,
    duration: f64,
    fps: u32,
    timeout_ms: u64,
    pretty: bool,
) -> Result<()> {
    use std::process::{Command as ProcCommand, Stdio};

    let fps = fps.max(1);
    let total_frames = (duration.max(0.1) * fps as f64).ceil() as usize;
    let frame_interval = std::time::Duration::from_secs_f64(1.0 / fps as f64);
    let tmp_dir = env::temp_dir().join(format!(
        "twm-record-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis()
    ));
    std::fs::create_dir_all(&tmp_dir)
        .with_context(|| format!("creating temp dir {}", tmp_dir.display()))?;

    let mut captured = 0usize;
    let mut gpu_frames = 0usize;
    let mut cpu_frames = 0usize;
    let started = std::time::Instant::now();

    for idx in 0..total_frames {
        let frame_start = std::time::Instant::now();
        let frame_path = tmp_dir.join(format!("frame-{idx:05}.png"));
        let resp = send_request(
            sock_path,
            "screenshot",
            json!({"output": frame_path.to_str()}),
            timeout_ms,
        )?;
        check_rpc_error(&resp)?;
        match resp
            .get("result")
            .and_then(|r| r.get("source"))
            .and_then(|s| s.as_str())
        {
            Some("gpu") => gpu_frames += 1,
            _ => cpu_frames += 1,
        }
        captured += 1;
        let elapsed = frame_start.elapsed();
        if idx + 1 < total_frames && elapsed < frame_interval {
            std::thread::sleep(frame_interval - elapsed);
        }
    }

    let pattern = tmp_dir.join("frame-%05d.png");
    let status = ProcCommand::new("ffmpeg")
        .args([
            "-y",
            "-loglevel",
            "error",
            "-framerate",
            &fps.to_string(),
            "-i",
            pattern.to_str().unwrap_or_default(),
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
            "-movflags",
            "+faststart",
            output.to_str().unwrap_or_default(),
        ])
        .stdin(Stdio::null())
        .status()
        .context("running ffmpeg (ensure ffmpeg is installed)")?;

    let _ = std::fs::remove_dir_all(&tmp_dir);

    if !status.success() {
        anyhow::bail!("ffmpeg exited with status {status}");
    }

    let source = if gpu_frames == captured && captured > 0 {
        "gpu"
    } else if gpu_frames > 0 {
        "mixed"
    } else {
        "cpu_fallback"
    };
    let summary = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "result": {
            "success": true,
            "output": output.to_str(),
            "frames": captured,
            "fps": fps,
            "elapsed_ms": started.elapsed().as_millis() as u64,
            "gpu_frames": gpu_frames,
            "cpu_fallback_frames": cpu_frames,
            "source": source,
        }
    });
    emit_response(&summary, pretty)
}

// ---------------------------------------------------------------------------
// main
// ---------------------------------------------------------------------------

fn main() -> Result<()> {
    if try_fast_path()? {
        return Ok(());
    }
    let cli = Cli::parse();
    let sock = socket_path(cli.socket.as_ref());
    let timeout_ms = cli.timeout;
    let pretty = cli.pretty;

    match cli.command {
        // ---- Ping ----
        Command::Ping => {
            let resp = send_request(&sock, "ping", json!({}), timeout_ms)?;
            emit_response(&resp, pretty)?;
        }

        // ---- Get ----
        Command::Get { what } => {
            let (method, params) = match what {
                GetSubcommand::State => ("get_state", json!({})),
                GetSubcommand::Windows => ("get_windows", json!({})),
                GetSubcommand::Focus => ("get_focus", json!({})),
                GetSubcommand::Tags => ("get_tags", json!({})),
                GetSubcommand::PowerMode => ("get_power_mode", json!({})),
            };
            let resp = send_request(&sock, method, params, timeout_ms)?;
            emit_response(&resp, pretty)?;
        }

        // ---- Dispatch ----
        Command::Dispatch { action } => {
            let params = match action {
                DispatchSubcommand::Focus { target } => {
                    json!({"action": "focus", "target": target})
                }
                DispatchSubcommand::Close { id } => {
                    json!({"action": "close", "id": id})
                }
                DispatchSubcommand::ToggleFloating { id } => {
                    json!({"action": "toggle_floating", "id": id})
                }
                DispatchSubcommand::ToggleFullscreen { id } => {
                    json!({"action": "toggle_fullscreen", "id": id})
                }
                DispatchSubcommand::SetMaster { id } => {
                    json!({"action": "set_master", "id": id})
                }
                DispatchSubcommand::SetLayout { layout } => {
                    json!({"action": "set_layout", "layout": layout})
                }
                DispatchSubcommand::ScratchpadMove => {
                    json!({"action": "scratchpad_move"})
                }
                DispatchSubcommand::ScratchpadToggle => {
                    json!({"action": "scratchpad_toggle"})
                }
                DispatchSubcommand::Tag { op } => match op {
                    TagSubcommand::View { tag } => {
                        json!({"action": "tag", "op": "view", "tag": tag})
                    }
                    TagSubcommand::Toggle { tag } => {
                        json!({"action": "tag", "op": "toggle", "tag": tag})
                    }
                    TagSubcommand::MoveWindow { args } => {
                        let (id, tag) = match args.as_slice() {
                            [t] => (None, *t),
                            [i, t] => (Some(*i), *t),
                            _ => (None, 1),
                        };
                        json!({"action": "tag", "op": "move_window", "id": id, "tag": tag})
                    }
                },
                DispatchSubcommand::ToggleTabletConfinement => {
                    json!({"action": "toggle_tablet_confinement"})
                }
                DispatchSubcommand::SetGeometry { id, geometry } => {
                    json!({"action": "set_geometry", "id": id, "geometry": geometry})
                }
            };
            let resp = send_request(&sock, "dispatch", params, timeout_ms)?;
            emit_response(&resp, pretty)?;
        }

        // ---- Spotlight ----
        Command::Spotlight { action } => {
            let params = match action {
                SpotlightSubcommand::Show => json!({"op": "show"}),
                SpotlightSubcommand::Hide => json!({"op": "hide"}),
                SpotlightSubcommand::Toggle => json!({"op": "toggle"}),
                SpotlightSubcommand::Query { text } => json!({"op": "query", "text": text}),
            };
            let resp = send_request(&sock, "spotlight", params, timeout_ms)?;
            emit_response(&resp, pretty)?;
        }

        // ---- Dock ----
        Command::Dock { action } => {
            let params = match action {
                DockSubcommand::Show => json!({"op": "show"}),
                DockSubcommand::Hide => json!({"op": "hide"}),
            };
            let resp = send_request(&sock, "dock", params, timeout_ms)?;
            emit_response(&resp, pretty)?;
        }

        // ---- Radial menu ----
        Command::RadialMenu { action } => {
            let params = match action {
                Some(RadialMenuSubcommand::Show) => json!({"op": "show"}),
                Some(RadialMenuSubcommand::Hide) => json!({"op": "hide"}),
                Some(RadialMenuSubcommand::Select { slice }) => {
                    json!({"op": "select", "slice": slice})
                }
                None => json!({"op": "status"}),
            };
            let resp = send_request(&sock, "radial_menu", params, timeout_ms)?;
            emit_response(&resp, pretty)?;
        }

        // ---- On-screen keyboard ----
        Command::Osk { action } => {
            let params = match action {
                Some(OskSubcommand::Show) => json!({"op": "show"}),
                Some(OskSubcommand::Hide) => json!({"op": "hide"}),
                Some(OskSubcommand::Toggle) => json!({"op": "toggle"}),
                Some(OskSubcommand::Navigate { d_row, d_col }) => {
                    json!({"op": "navigate", "d_row": d_row, "d_col": d_col})
                }
                Some(OskSubcommand::Press) => json!({"op": "press"}),
                None => json!({"op": "status"}),
            };
            let resp = send_request(&sock, "osk", params, timeout_ms)?;
            emit_response(&resp, pretty)?;
        }

        // ---- System menu ----
        Command::Sysmenu { action } => {
            let params = match action {
                Some(SysmenuSubcommand::Show) => json!({"op": "show"}),
                Some(SysmenuSubcommand::Hide) => json!({"op": "hide"}),
                Some(SysmenuSubcommand::Toggle) | None => json!({"op": "toggle"}),
            };
            let resp = send_request(&sock, "sysmenu", params, timeout_ms)?;
            emit_response(&resp, pretty)?;
        }

        // ---- Lifecycle ----
        Command::Quit => {
            let resp = send_request(&sock, "quit", json!({}), timeout_ms)?;
            emit_response(&resp, pretty)?;
        }

        // ---- Subscribe ----
        Command::Subscribe {
            events,
            count,
            timeout_ms: sub_timeout,
        } => {
            subscribe(&sock, events, count, sub_timeout, pretty)?;
        }

        // ---- Inject ----
        Command::Inject { kind } => {
            let (method, params) = match kind {
                InjectSubcommand::Key { keysym, state, modifiers } => {
                    ("inject_key", json!({"keysym": keysym, "state": state, "modifiers": modifiers}))
                }
                InjectSubcommand::Pointer { x, y, click, state } => {
                    ("inject_pointer", json!({"x": x, "y": y, "click": click, "state": state}))
                }
                InjectSubcommand::Gamepad {
                    button_or_axis,
                    value,
                } => (
                    "inject_gamepad",
                    json!({"button_or_axis": button_or_axis, "value": value}),
                ),
                InjectSubcommand::Tablet {
                    x,
                    y,
                    pressure,
                    tilt_x,
                    tilt_y,
                } => (
                    "inject_tablet",
                    json!({"x": x, "y": y, "pressure": pressure, "tilt_x": tilt_x, "tilt_y": tilt_y}),
                ),
            };
            let resp = send_request(&sock, method, params, timeout_ms)?;
            emit_response(&resp, pretty)?;
        }

        // ---- Mock ----
        Command::Mock { kind } => {
            let (method, params) = match kind {
                MockSubcommand::Battery { percent, state } => {
                    ("mock_battery", json!({"percent": percent, "state": state}))
                }
                MockSubcommand::GameStart { app_id } => {
                    ("mock_game_start", json!({"app_id": app_id}))
                }
                MockSubcommand::GameStop => ("mock_game_stop", json!({})),
            };
            let resp = send_request(&sock, method, params, timeout_ms)?;
            emit_response(&resp, pretty)?;
        }

        Command::Gamemode { action } => {
            let params = match action {
                Some(GameModeSubcommand::Enable) => json!({"action": "enable"}),
                Some(GameModeSubcommand::Disable) => json!({"action": "disable"}),
                Some(GameModeSubcommand::TrackPid { pid }) => {
                    json!({"action": "track_pid", "pid": pid})
                }
                _ => json!({"action": "status"}),
            };
            emit_response(&send_request(&sock, "gamemode", params, timeout_ms)?, pretty)?;
        }
        Command::Scratchpad { action } => {
            let action = match action {
                Some(ScratchpadSubcommand::Toggle) => "toggle",
                _ => "status",
            };
            emit_response(
                &send_request(&sock, "scratchpad", json!({"action": action}), timeout_ms)?,
                pretty,
            )?;
        }

        // ---- Observability ----
        Command::Metrics { sample, reset } => {
            let params = if reset {
                json!({"action": "reset"})
            } else {
                json!({"sample": sample})
            };
            let resp = send_request(&sock, "metrics", params, timeout_ms)?;
            emit_response(&resp, pretty)?;
        }
        Command::Foot { action } => {
            let action = match action {
                FootAction::Start => "start",
                FootAction::Stop => "stop",
                FootAction::Restart => "restart",
                FootAction::Status => "status",
            };
            emit_response(
                &send_request(&sock, "foot", json!({"action": action}), timeout_ms)?,
                pretty,
            )?;
        }
        Command::InspectScene => {
            let resp = send_request(&sock, "inspect_scene", json!({}), timeout_ms)?;
            emit_response(&resp, pretty)?;
        }
        Command::Snapshot => {
            let resp = send_request(&sock, "snapshot", json!({}), timeout_ms)?;
            emit_response(&resp, pretty)?;
        }
        Command::Overlay { name, op } => {
            let resp = send_request(&sock, "overlay", json!({"name": name, "op": op}), timeout_ms)?;
            emit_response(&resp, pretty)?;
        }
        Command::WaitFor { target } => {
            let (params, req_timeout) = match target {
                WaitForSubcommand::Event {
                    name,
                    timeout_ms: t,
                } => (json!({"kind": "event", "name": name, "timeout_ms": t}), t.saturating_add(1000)),
                WaitForSubcommand::Window {
                    app_id,
                    title,
                    id,
                    gone,
                    timeout_ms: t,
                } => (
                    json!({
                        "kind": "window",
                        "app_id": app_id,
                        "title": title,
                        "id": id,
                        "gone": gone,
                        "timeout_ms": t,
                    }),
                    t.saturating_add(1000),
                ),
                WaitForSubcommand::Overlay {
                    name,
                    visible,
                    timeout_ms: t,
                } => (
                    json!({"kind": "overlay", "name": name, "visible": visible, "timeout_ms": t}),
                    t.saturating_add(1000),
                ),
                WaitForSubcommand::Idle { timeout_ms: t } => {
                    (json!({"kind": "idle", "timeout_ms": t}), t.saturating_add(1000))
                }
            };
            let resp = send_request(&sock, "wait_for", params, req_timeout)?;
            emit_response(&resp, pretty)?;
        }
        Command::Spawn { tag, cmd } => {
            let resp = send_request(&sock, "spawn", json!({"tag": tag, "cmd": cmd}), timeout_ms)?;
            emit_response(&resp, pretty)?;
        }
        Command::Screenshot {
            output,
            region,
            window,
            mode,
        } => {
            let parsed_region = region
                .as_deref()
                .map(|r| -> Result<Vec<i32>> {
                    let parts: Vec<i32> = r
                        .split(',')
                        .map(|p| p.trim().parse::<i32>().context("invalid region integer"))
                        .collect::<Result<Vec<_>>>()?;
                    if parts.len() != 4 {
                        anyhow::bail!("--region must be x,y,w,h");
                    }
                    Ok(parts)
                })
                .transpose()?;
            let mut params = json!({
                "output": output.to_str(),
                "region": parsed_region,
                "window_id": window,
            });
            if let Some(m) = mode {
                params["mode"] = json!(m);
            }
            let resp = send_request(&sock, "screenshot", params, timeout_ms)?;
            emit_response(&resp, pretty)?;
        }
        Command::Record {
            output,
            duration,
            fps,
        } => {
            run_record(&sock, &output, duration, fps, timeout_ms, pretty)?;
        }

        // ---- Bar ----
        Command::Bar { action } => {
            let params = match action {
                BarSubcommand::PushWidget {
                    id,
                    icon,
                    text,
                    click,
                } => json!({
                    "id": id,
                    "icon": icon,
                    "text": text,
                    "click": click,
                }),
            };
            let resp = send_request(&sock, "bar_push_widget", params, timeout_ms)?;
            emit_response(&resp, pretty)?;
        }
    }

    Ok(())
}
