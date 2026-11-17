//! UNIX domain socket IPC server.
//!
//! Listens at `$XDG_RUNTIME_DIR/twm-ipc.sock` (or fallback).
//! Each accepted connection gets its own thread which reads NDJSON requests
//! and writes NDJSON responses.

use crate::ipc::observer::{ObserverHub, TwmEvent};
use crate::ipc::protocol::{method, ErrorResponse, Request, Response};
use crate::ShellState;
use anyhow::{Context, Result};
use log::{debug, error, info, warn};
use serde_json::json;
use std::{
    env,
    io::{BufRead, BufReader, Write},
    os::unix::net::{UnixListener, UnixStream},
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    thread,
};

// ---------------------------------------------------------------------------
// IpcServer
// ---------------------------------------------------------------------------

pub struct IpcServer {
    /// Thread join handle (kept so we can join on shutdown)
    listener_thread: Option<thread::JoinHandle<()>>,
    /// Setting this to true causes the listener thread to stop after the
    /// next accept() times out.
    stop_flag: Arc<AtomicBool>,
    /// Socket path — removed when the server drops
    socket_path: PathBuf,
    /// Inode of the socket file when bound, to prevent unlinking replacement sockets
    bound_ino: u64,
}

impl IpcServer {
    /// Start the IPC server on a background thread at default socket path.
    pub fn start(
        state: Arc<Mutex<ShellState>>,
        observer: Arc<ObserverHub>,
    ) -> Result<Self> {
        Self::start_at(ipc_socket_path(), state, observer)
    }

    /// Start the IPC server at a specified socket path.
    pub fn start_at(
        socket_path: PathBuf,
        state: Arc<Mutex<ShellState>>,
        observer: Arc<ObserverHub>,
    ) -> Result<Self> {
        // Remove stale socket
        if socket_path.exists() {
            std::fs::remove_file(&socket_path)
                .with_context(|| format!("removing stale socket {}", socket_path.display()))?;
        }

        let listener =
            UnixListener::bind(&socket_path).with_context(|| {
                format!("binding IPC socket at {}", socket_path.display())
            })?;

        use std::os::unix::fs::MetadataExt;
        let bound_ino = std::fs::metadata(&socket_path).map(|m| m.ino()).unwrap_or(0);

        // Set a timeout so the listener thread can poll stop_flag
        listener
            .set_nonblocking(false)
            .context("set_nonblocking failed")?;

        info!("IPC server listening at {} (ino={})", socket_path.display(), bound_ino);

        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_flag_clone = Arc::clone(&stop_flag);
        let path_clone = socket_path.clone();

        let handle = thread::Builder::new()
            .name("twm-ipc-listener".to_string())
            .spawn(move || {
                listener_loop(listener, state, observer, stop_flag_clone, path_clone);
            })
            .context("spawning IPC listener thread")?;

        Ok(IpcServer {
            listener_thread: Some(handle),
            stop_flag,
            socket_path,
            bound_ino,
        })
    }

    /// Signal the listener thread to shut down and join it.
    pub fn stop(&mut self) {
        self.stop_flag.store(true, Ordering::SeqCst);
        // Wake the blocking accept() by connecting briefly
        let _ = UnixStream::connect(&self.socket_path);
        if let Some(h) = self.listener_thread.take() {
            let _ = h.join();
        }
    }
}

impl Drop for IpcServer {
    fn drop(&mut self) {
        self.stop();
        // Clean up the socket file only if it still belongs to this server
        use std::os::unix::fs::MetadataExt;
        if let Ok(meta) = std::fs::metadata(&self.socket_path) {
            if meta.ino() == self.bound_ino {
                let _ = std::fs::remove_file(&self.socket_path);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Listener loop
// ---------------------------------------------------------------------------

fn listener_loop(
    listener: UnixListener,
    state: Arc<Mutex<ShellState>>,
    observer: Arc<ObserverHub>,
    stop_flag: Arc<AtomicBool>,
    _path: PathBuf,
) {
    for stream in listener.incoming() {
        if stop_flag.load(Ordering::SeqCst) {
            break;
        }
        match stream {
            Ok(stream) => {
                let state = Arc::clone(&state);
                let observer = Arc::clone(&observer);
                let stop = Arc::clone(&stop_flag);
                thread::Builder::new()
                    .name("twm-ipc-conn".to_string())
                    .spawn(move || {
                        handle_connection(stream, state, observer, stop);
                    })
                    .ok();
            }
            Err(e) => {
                if !stop_flag.load(Ordering::SeqCst) {
                    error!("IPC accept error: {e}");
                }
            }
        }
    }
    info!("IPC listener thread exiting.");
}

// ---------------------------------------------------------------------------
// Per-connection handler
// ---------------------------------------------------------------------------

fn handle_connection(
    stream: UnixStream,
    state: Arc<Mutex<ShellState>>,
    observer: Arc<ObserverHub>,
    _stop_flag: Arc<AtomicBool>,
) {
    let write_stream = match stream.try_clone() {
        Ok(s) => s,
        Err(e) => {
            error!("Failed to clone IPC stream: {e}");
            return;
        }
    };
    let mut writer = std::io::BufWriter::new(write_stream);
    let reader = BufReader::new(stream);

    for line in reader.lines() {
        let line = match line {
            Ok(l) => l,
            Err(_) => break,
        };
        if line.trim().is_empty() {
            continue;
        }
        debug!("IPC << {}", line);

        let request: Request = match serde_json::from_str(&line) {
            Ok(r) => r,
            Err(e) => {
                let err = ErrorResponse::err(json!(null), -32700, format!("Parse error: {e}"));
                let _ = write_response(&mut writer, &err);
                continue;
            }
        };

        let id = request.id.clone();
        let method = request.method.as_str();

        // Handle subscribe separately — it blocks until connection drops
        if method == method::SUBSCRIBE {
            let events_filter: Vec<String> = request.params.get("events")
                .and_then(|v| v.as_array())
                .map(|arr| arr.iter().filter_map(|s| s.as_str().map(String::from)).collect())
                .unwrap_or_default();

            // Subscribe before acknowledging so no events are missed in the transition
            let sub = observer.subscribe();

            // S6 / N5: acknowledge subscription before entering event loop
            let ack = Response::ok(id, json!({"subscribed": true}));
            if write_response(&mut writer, &ack).is_err() {
                return;
            }

            // S7: stream filtered events
            handle_subscribe(&mut writer, sub, events_filter);
            return; // connection is now event-only
        }

        let response = dispatch_request(request, &state, &observer);
        match response {
            Ok(resp) => {
                if write_response(&mut writer, &resp).is_err() {
                    break;
                }
            }
            Err(err_resp) => {
                if write_response(&mut writer, &err_resp).is_err() {
                    break;
                }
                let _ = id; // suppress unused warning
            }
        }
    }
}

fn write_response<T: serde::Serialize>(
    writer: &mut impl Write,
    value: &T,
) -> Result<()> {
    let mut line = serde_json::to_string(value)?;
    line.push('\n');
    writer.write_all(line.as_bytes())?;
    writer.flush()?;
    debug!("IPC >> {}", line.trim_end());
    Ok(())
}

// ---------------------------------------------------------------------------
// Subscribe handler (long-lived connection)
// ---------------------------------------------------------------------------

fn handle_subscribe(
    writer: &mut impl Write,
    sub: crate::ipc::observer::Subscription,
    events_filter: Vec<String>,
) {
    // Send events until the receiver is closed or write fails
    for event in &sub.rx {
        let name = event.name();
        if !events_filter.is_empty() && !events_filter.iter().any(|f| f == name) {
            continue;
        }
        // Emit as a plain NDJSON object (not JSON-RPC envelope, per PLAN.md)
        let mut json = match serde_json::to_string(&json!({
            "event": name,
            "timestamp": timestamp_ms(),
            "data": serde_json::to_value(&event).unwrap_or(json!(null)),
        })) {
            Ok(j) => j,
            Err(_) => continue,
        };
        json.push('\n');
        if writer.write_all(json.as_bytes()).is_err() {
            break;
        }
        let _ = writer.flush();
    }
}

fn timestamp_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

// ---------------------------------------------------------------------------
// Request dispatcher
// ---------------------------------------------------------------------------

fn dispatch_request(
    req: Request,
    state: &Arc<Mutex<ShellState>>,
    observer: &Arc<ObserverHub>,
) -> std::result::Result<Response, ErrorResponse> {
    let id = req.id.clone();

    match req.method.as_str() {
        method::PING => {
            Ok(Response::ok(id, json!({"result": "pong"})))
        }

        method::GET_STATE => {
            let s = state.lock().map_err(|_| {
                ErrorResponse::err(id.clone(), -32603, "Internal: state lock poisoned")
            })?;
            let val = serde_json::to_value(&*s).map_err(|e| {
                ErrorResponse::err(id.clone(), -32603, format!("Serialise error: {e}"))
            })?;
            Ok(Response::ok(id, val))
        }

        method::GET_WINDOWS => {
            let s = state.lock().map_err(|_| {
                ErrorResponse::err(id.clone(), -32603, "Internal: state lock poisoned")
            })?;
            let val = serde_json::to_value(&s.windows).map_err(|e| {
                ErrorResponse::err(id.clone(), -32603, format!("Serialise error: {e}"))
            })?;
            Ok(Response::ok(id, val))
        }

        method::GET_FOCUS => {
            let s = state.lock().map_err(|_| {
                ErrorResponse::err(id.clone(), -32603, "Internal: state lock poisoned")
            })?;
            let focused = s.windows.iter().find(|w| w.id == s.focused_id);
            let val = match focused {
                Some(w) => serde_json::to_value(w).unwrap_or(json!(null)),
                None => json!({"id": 0, "title": null}),
            };
            Ok(Response::ok(id, val))
        }

        method::GET_TAGS => {
            let s = state.lock().map_err(|_| {
                ErrorResponse::err(id.clone(), -32603, "Internal: state lock poisoned")
            })?;
            let tags: Vec<serde_json::Value> = (1u32..=crate::config::NUM_TAGS as u32)
                .map(|t| {
                    let bit = 1u32 << (t - 1);
                    json!({
                        "tag": t,
                        "active": (s.active_tags & bit) != 0,
                        "occupied": s.windows.iter().any(|w| w.tag == t),
                        "urgent": false,
                    })
                })
                .collect();
            Ok(Response::ok(id, json!(tags)))
        }

        method::GET_POWER_MODE => {
            let s = state.lock().map_err(|_| {
                ErrorResponse::err(id.clone(), -32603, "Internal: state lock poisoned")
            })?;
            Ok(Response::ok(
                id,
                json!({
                    "power_mode": s.power_mode,
                    "direct_scanout": false,
                }),
            ))
        }

        method::DISPATCH => {
            // Generic ack in M1 — real dispatch in M3
            warn!("dispatch stub: {:?}", req.params);
            Ok(Response::ok(id, json!({"success": true})))
        }

        method::RELOAD => {
            info!("IPC reload request received — sending SIGUSR1 to self.");
            let pid = nix::unistd::getpid();
            let _ = nix::sys::signal::kill(pid, nix::sys::signal::Signal::SIGUSR1);
            Ok(Response::ok(id, json!({"success": true})))
        }

        method::QUIT => {
            info!("IPC quit request received — sending SIGTERM to self.");
            let pid = nix::unistd::getpid();
            let _ = nix::sys::signal::kill(pid, nix::sys::signal::Signal::SIGTERM);
            Ok(Response::ok(id, json!({"success": true})))
        }

        method::MOCK_BATTERY => {
            let percent = req.params.get("percent")
                .and_then(|v| v.as_u64())
                .unwrap_or(100) as u32;
            let perimeter = percent < crate::config::BATTERY_ALERT_THRESHOLD;
            observer.broadcast(TwmEvent::BatteryAlert {
                capacity: percent,
                perimeter_border: perimeter,
            });
            Ok(Response::ok(
                id,
                json!({
                    "success": true,
                    "percent": percent,
                    "perimeter_border": perimeter,
                }),
            ))
        }

        method::MOCK_GAME_START => {
            let app_id = req.params.get("app_id")
                .and_then(|v| v.as_str())
                .unwrap_or("unknown")
                .to_string();
            {
                let mut s = state.lock().map_err(|_| {
                    ErrorResponse::err(id.clone(), -32603, "Internal: state lock poisoned")
                })?;
                s.power_mode = "game".to_string();
            }
            observer.broadcast(TwmEvent::GameModeChanged {
                active: true,
                reason: app_id.clone(),
                scanout: "direct_kms".to_string(),
            });
            Ok(Response::ok(id, json!({"success": true, "app_id": app_id})))
        }

        method::METRICS => {
            Ok(Response::ok(
                id,
                json!({
                    "render_latency_us": {"min": 0, "avg": 0, "p99": 0},
                    "direct_scanout": false,
                    "frame_drops": 0,
                    "note": "M1 stub — real metrics in M2",
                }),
            ))
        }

        method::INSPECT_SCENE => {
            let s = state.lock().map_err(|_| {
                ErrorResponse::err(id.clone(), -32603, "Internal: state lock poisoned")
            })?;
            Ok(Response::ok(
                id,
                json!({
                    "output": "headless",
                    "resolution": [1920, 1080],
                    "bar": {"geometry": [0, 0, 1920, crate::config::BAR_HEIGHT], "visible": true},
                    "active_tags": s.active_tags,
                    "layout": s.layout,
                    "master_factor": crate::config::MASTER_FACTOR,
                    "windows": s.windows,
                    "overlays": {
                        "spotlight": {"visible": false},
                        "dock": {"visible": false},
                        "radial_menu": {"visible": false},
                    },
                }),
            ))
        }

        method::SCREENSHOT => {
            Ok(Response::ok(
                id,
                json!({"success": false, "note": "Screenshot not implemented in M1 stub"}),
            ))
        }

        method::INJECT_KEY | method::INJECT_POINTER | method::INJECT_GAMEPAD | method::INJECT_TABLET => {
            warn!("Input injection stub: method={} params={:?}", req.method, req.params);
            Ok(Response::ok(id, json!({"success": true, "note": "M1 stub"})))
        }

        method::BAR_PUSH_WIDGET => {
            Ok(Response::ok(id, json!({"success": true, "note": "M1 stub"})))
        }

        method::SPOTLIGHT | method::DOCK | method::RADIAL_MENU => {
            Ok(Response::ok(id, json!({"success": true, "note": "M1 stub"})))
        }

        unknown => {
            Err(ErrorResponse::err(
                id,
                -32601,
                format!("Method not found: {unknown}"),
            ))
        }
    }
}

// ---------------------------------------------------------------------------
// Helper: determine socket path
// ---------------------------------------------------------------------------

pub fn ipc_socket_path() -> PathBuf {
    if let Ok(path) = env::var("TWM_IPC_SOCKET") {
        PathBuf::from(path)
    } else if let Ok(dir) = env::var("XDG_RUNTIME_DIR") {
        PathBuf::from(dir).join("twm-ipc.sock")
    } else {
        PathBuf::from(crate::config::IPC_SOCKET_FALLBACK)
    }
}
