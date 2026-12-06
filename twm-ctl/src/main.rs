//! twmctl — command-line IPC client for twm compositor
//!
//! Connects to `$XDG_RUNTIME_DIR/twm-ipc.sock` and sends JSON-RPC 2.0
//! requests, pretty-printing the response.

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use serde_json::{json, Value};
use std::{
    env,
    io::{BufRead, BufReader, Write},
    os::unix::net::UnixStream,
    path::PathBuf,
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

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand, Debug)]
enum Command {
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
    /// Trigger a zero-downtime hot reload
    Reload,
    /// Gracefully quit the compositor
    Quit,
    /// Subscribe to live event stream (blocks until Ctrl-C / server disconnect)
    Subscribe {
        /// Event filter names (omit to receive all)
        events: Vec<String>,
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
    Metrics,
    /// Inspect or control the supervised foot --server process
    Foot {
        #[arg(value_enum, default_value_t = FootAction::Status)]
        action: FootAction,
    },
    /// Dump the compositor scene graph
    InspectScene,
    /// Capture a screenshot
    Screenshot {
        /// Output file path (PNG)
        #[arg(long, default_value = "/tmp/twm-screenshot.png")]
        output: PathBuf,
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
        /// tile | float | monocle | grid | dwindle
        layout: String,
    },
    /// Set inner and outer window gaps
    SetGaps {
        inner: i32,
        outer: i32,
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

fn send_request(sock_path: &PathBuf, method: &str, params: Value) -> Result<Value> {
    let stream = UnixStream::connect(sock_path)
        .with_context(|| format!("connecting to {}", sock_path.display()))?;

    let mut writer = stream.try_clone().context("cloning stream for write")?;
    let reader = BufReader::new(stream);

    let request = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": method,
        "params": params,
    });
    let mut line = serde_json::to_string(&request)?;
    line.push('\n');
    writer.write_all(line.as_bytes())?;
    writer.flush()?;

    let mut response_line = String::new();
    let mut lines = reader.lines();
    if let Some(Ok(l)) = lines.next() {
        response_line = l;
    }

    let response: Value =
        serde_json::from_str(&response_line).context("parsing server response")?;
    Ok(response)
}

fn pretty_print(value: &Value) {
    println!(
        "{}",
        serde_json::to_string_pretty(value).unwrap_or_default()
    );
}

// ---------------------------------------------------------------------------
// Subscribe (streaming)
// ---------------------------------------------------------------------------

fn subscribe(sock_path: &PathBuf, events: Vec<String>) -> Result<()> {
    let stream = UnixStream::connect(sock_path)
        .with_context(|| format!("connecting to {}", sock_path.display()))?;

    let mut writer = stream.try_clone().context("cloning stream for write")?;
    let reader = BufReader::new(stream);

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
    for line in reader.lines() {
        match line {
            Ok(l) => {
                // Pretty-print if parseable, otherwise emit raw
                if let Ok(val) = serde_json::from_str::<Value>(&l) {
                    println!("{}", serde_json::to_string_pretty(&val)?);
                } else {
                    println!("{l}");
                }
            }
            Err(_) => break,
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// main
// ---------------------------------------------------------------------------

fn main() -> Result<()> {
    let cli = Cli::parse();
    let sock = socket_path(cli.socket.as_ref());

    match cli.command {
        // ---- Get ----
        Command::Get { what } => {
            let (method, params) = match what {
                GetSubcommand::State => ("get_state", json!({})),
                GetSubcommand::Windows => ("get_windows", json!({})),
                GetSubcommand::Focus => ("get_focus", json!({})),
                GetSubcommand::Tags => ("get_tags", json!({})),
                GetSubcommand::PowerMode => ("get_power_mode", json!({})),
            };
            let resp = send_request(&sock, method, params)?;
            pretty_print(&resp);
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
                DispatchSubcommand::SetGaps { inner, outer } => {
                    json!({"action": "set_gaps", "inner": inner, "outer": outer})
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
            let resp = send_request(&sock, "dispatch", params)?;
            pretty_print(&resp);
        }

        // ---- Spotlight ----
        Command::Spotlight { action } => {
            let params = match action {
                SpotlightSubcommand::Show => json!({"op": "show"}),
                SpotlightSubcommand::Hide => json!({"op": "hide"}),
                SpotlightSubcommand::Toggle => json!({"op": "toggle"}),
                SpotlightSubcommand::Query { text } => json!({"op": "query", "text": text}),
            };
            let resp = send_request(&sock, "spotlight", params)?;
            pretty_print(&resp);
        }

        // ---- Dock ----
        Command::Dock { action } => {
            let params = match action {
                DockSubcommand::Show => json!({"op": "show"}),
                DockSubcommand::Hide => json!({"op": "hide"}),
            };
            let resp = send_request(&sock, "dock", params)?;
            pretty_print(&resp);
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
            let resp = send_request(&sock, "radial_menu", params)?;
            pretty_print(&resp);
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
            let resp = send_request(&sock, "osk", params)?;
            pretty_print(&resp);
        }

        // ---- System menu ----
        Command::Sysmenu { action } => {
            let params = match action {
                Some(SysmenuSubcommand::Show) => json!({"op": "show"}),
                Some(SysmenuSubcommand::Hide) => json!({"op": "hide"}),
                Some(SysmenuSubcommand::Toggle) | None => json!({"op": "toggle"}),
            };
            let resp = send_request(&sock, "sysmenu", params)?;
            pretty_print(&resp);
        }

        // ---- Lifecycle ----
        Command::Reload => {
            let resp = send_request(&sock, "reload", json!({}))?;
            pretty_print(&resp);
        }
        Command::Quit => {
            let resp = send_request(&sock, "quit", json!({}))?;
            pretty_print(&resp);
        }

        // ---- Subscribe ----
        Command::Subscribe { events } => {
            subscribe(&sock, events)?;
        }

        // ---- Inject ----
        Command::Inject { kind } => {
            let (method, params) = match kind {
                InjectSubcommand::Key { keysym, state, modifiers } => {
                    ("inject_key", json!({"keysym": keysym, "state": state, "modifiers": modifiers}))
                }
                InjectSubcommand::Pointer { x, y, click } => {
                    ("inject_pointer", json!({"x": x, "y": y, "click": click}))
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
            let resp = send_request(&sock, method, params)?;
            pretty_print(&resp);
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
            let resp = send_request(&sock, method, params)?;
            pretty_print(&resp);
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
            pretty_print(&send_request(&sock, "gamemode", params)?);
        }
        Command::Scratchpad { action } => {
            let action = match action {
                Some(ScratchpadSubcommand::Toggle) => "toggle",
                _ => "status",
            };
            pretty_print(&send_request(
                &sock,
                "scratchpad",
                json!({"action": action}),
            )?);
        }

        // ---- Observability ----
        Command::Metrics => {
            let resp = send_request(&sock, "metrics", json!({}))?;
            pretty_print(&resp);
        }
        Command::Foot { action } => {
            let action = match action {
                FootAction::Start => "start",
                FootAction::Stop => "stop",
                FootAction::Restart => "restart",
                FootAction::Status => "status",
            };
            pretty_print(&send_request(&sock, "foot", json!({"action": action}))?);
        }
        Command::InspectScene => {
            let resp = send_request(&sock, "inspect_scene", json!({}))?;
            pretty_print(&resp);
        }
        Command::Screenshot { output } => {
            let resp = send_request(&sock, "screenshot", json!({"output": output.to_str()}))?;
            pretty_print(&resp);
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
            let resp = send_request(&sock, "bar_push_widget", params)?;
            pretty_print(&resp);
        }
    }

    Ok(())
}
