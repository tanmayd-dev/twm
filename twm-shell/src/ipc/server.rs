//! UNIX domain socket IPC server.
//!
//! Listens at `$XDG_RUNTIME_DIR/twm-ipc.sock` (or fallback).
//! Each accepted connection gets its own thread which reads NDJSON requests
//! and writes NDJSON responses.

use crate::ipc::observer::{ObserverHub, TwmEvent};
use crate::ipc::protocol::{method, ErrorResponse, Request, Response};
use crate::wm::{is_window_visible, recompute_layout, tag_to_mask, update_focus, LayoutKind};
use crate::ShellState;
use anyhow::{Context, Result};
use log::{debug, error, info, warn};
use serde_json::json;
use std::{
    collections::HashMap,
    env,
    io::{BufRead, BufReader, Write},
    os::unix::net::{UnixListener, UnixStream},
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex,
    },
    thread,
};

static NEXT_CONN_ID: AtomicU64 = AtomicU64::new(1);

struct ConnGuard {
    conn_id: u64,
    active_streams: Arc<Mutex<HashMap<u64, UnixStream>>>,
}

impl Drop for ConnGuard {
    fn drop(&mut self) {
        if let Ok(mut streams) = self.active_streams.lock() {
            streams.remove(&self.conn_id);
        }
    }
}

// ---------------------------------------------------------------------------
// IpcServer
// ---------------------------------------------------------------------------

pub struct IpcServer {
    /// Thread join handle (kept so we can join on shutdown)
    listener_thread: Option<thread::JoinHandle<()>>,
    /// Setting this to true causes the listener thread to stop after the next loop check
    stop_flag: Arc<AtomicBool>,
    /// Socket path — removed when the server drops
    socket_path: PathBuf,
    /// Inode of the socket file when bound, to prevent unlinking replacement sockets
    bound_ino: u64,
    /// Active connection streams (to shut down on stop)
    active_streams: Arc<Mutex<HashMap<u64, UnixStream>>>,
    /// Spawned connection worker threads (joined on stop)
    connection_threads: Arc<Mutex<Vec<thread::JoinHandle<()>>>>,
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

        // Non-blocking so listener thread can poll stop_flag without hanging
        listener
            .set_nonblocking(true)
            .context("set_nonblocking failed")?;

        info!("IPC server listening at {} (ino={})", socket_path.display(), bound_ino);

        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_flag_clone = Arc::clone(&stop_flag);
        let active_streams = Arc::new(Mutex::new(HashMap::new()));
        let active_streams_clone = Arc::clone(&active_streams);
        let connection_threads = Arc::new(Mutex::new(Vec::new()));
        let connection_threads_clone = Arc::clone(&connection_threads);

        let handle = thread::Builder::new()
            .name("twm-ipc-listener".to_string())
            .spawn(move || {
                listener_loop(
                    listener,
                    state,
                    observer,
                    stop_flag_clone,
                    active_streams_clone,
                    connection_threads_clone,
                );
            })
            .context("spawning IPC listener thread")?;

        Ok(IpcServer {
            listener_thread: Some(handle),
            stop_flag,
            socket_path,
            bound_ino,
            active_streams,
            connection_threads,
        })
    }

    /// Signal the listener thread to shut down, terminate client streams, and join all threads.
    pub fn stop(&mut self) {
        self.stop_flag.store(true, Ordering::SeqCst);

        // 1. Join listener thread first so NO new connections are accepted
        if let Some(h) = self.listener_thread.take() {
            let _ = h.join();
        }

        // 2. Shut down all active client streams so blocked readers/writers return immediately
        if let Ok(streams) = self.active_streams.lock() {
            for s in streams.values() {
                let _ = s.shutdown(std::net::Shutdown::Both);
            }
        }

        // 3. Join all connection worker threads
        if let Ok(mut threads) = self.connection_threads.lock() {
            for h in threads.drain(..) {
                let _ = h.join();
            }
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
    active_streams: Arc<Mutex<HashMap<u64, UnixStream>>>,
    conn_threads: Arc<Mutex<Vec<thread::JoinHandle<()>>>>,
) {
    while !stop_flag.load(Ordering::SeqCst) {
        match listener.accept() {
            Ok((stream, _)) => {
                let conn_id = NEXT_CONN_ID.fetch_add(1, Ordering::SeqCst);
                if let Ok(s_clone) = stream.try_clone() {
                    if let Ok(mut streams) = active_streams.lock() {
                        streams.insert(conn_id, s_clone);
                    }
                }
                let state = Arc::clone(&state);
                let observer = Arc::clone(&observer);
                let stop = Arc::clone(&stop_flag);
                let streams_ref = Arc::clone(&active_streams);
                if let Ok(handle) = thread::Builder::new()
                    .name("twm-ipc-conn".to_string())
                    .spawn(move || {
                        handle_connection(stream, conn_id, streams_ref, state, observer, stop);
                    })
                {
                    if let Ok(mut threads) = conn_threads.lock() {
                        threads.retain(|h| !h.is_finished());
                        threads.push(handle);
                    }
                }
            }
            Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(std::time::Duration::from_millis(20));
            }
            Err(e) => {
                if stop_flag.load(Ordering::SeqCst) {
                    break;
                }
                warn!("Transient IPC accept error: {e}");
                thread::sleep(std::time::Duration::from_millis(20));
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
    conn_id: u64,
    active_streams: Arc<Mutex<HashMap<u64, UnixStream>>>,
    state: Arc<Mutex<ShellState>>,
    observer: Arc<ObserverHub>,
    stop_flag: Arc<AtomicBool>,
) {
    let _guard = ConnGuard { conn_id, active_streams };
    let _ = stream.set_read_timeout(Some(std::time::Duration::from_millis(200)));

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
        if stop_flag.load(Ordering::SeqCst) {
            break;
        }
        let line = match line {
            Ok(l) => l,
            Err(ref e) if e.kind() == std::io::ErrorKind::TimedOut || e.kind() == std::io::ErrorKind::WouldBlock => {
                // Timeout elapsed, check stop_flag and continue
                continue;
            }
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
            handle_subscribe(&mut writer, sub, events_filter, &stop_flag);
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
    stop_flag: &Arc<AtomicBool>,
) {
    // Poll events with timeout so server shutdown unblocks and joins promptly
    while !stop_flag.load(Ordering::SeqCst) {
        match sub.rx.recv_timeout(std::time::Duration::from_millis(50)) {
            Ok(event) => {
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
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                // Check stop_flag in loop condition
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                break;
            }
        }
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
                        "occupied": s.windows.iter().any(|w| (w.tag & bit) != 0),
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
            match handle_dispatch(req.params, state, observer) {
                Ok(val) => Ok(Response::ok(id, val)),
                Err(err_msg) => Err(ErrorResponse::err(id, -32602, err_msg)),
            }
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
            let visible_windows: Vec<crate::WindowEntry> = s
                .windows
                .iter()
                .filter(|w| is_window_visible(w.tag, s.active_tags))
                .cloned()
                .collect();
            let active_tag_num = if s.active_tags.count_ones() == 1 {
                s.active_tags.trailing_zeros() + 1
            } else {
                1
            };
            Ok(Response::ok(
                id,
                json!({
                    "output": s.output,
                    "resolution": [1920, 1080],
                    "bar": {"geometry": [0, 0, 1920, crate::config::BAR_HEIGHT], "visible": true},
                    "active_tags": s.active_tags,
                    "active_tag": active_tag_num,
                    "layout": s.layout,
                    "master_factor": s.mfact,
                    "windows": visible_windows,
                    "all_windows": s.windows,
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

fn handle_dispatch(
    params: serde_json::Value,
    state: &Arc<Mutex<ShellState>>,
    observer: &Arc<ObserverHub>,
) -> std::result::Result<serde_json::Value, String> {
    let action = params.get("action").and_then(|v| v.as_str()).unwrap_or("");
    let mut s = state.lock().map_err(|e| format!("State lock poisoned: {e}"))?;

    match action {
        "focus" => {
            let target_str = match params.get("target") {
                Some(serde_json::Value::String(st)) => st.clone(),
                Some(serde_json::Value::Number(n)) => n.to_string(),
                _ => "next".to_string(),
            };

            let visible: Vec<u32> = s
                .windows
                .iter()
                .filter(|w| is_window_visible(w.tag, s.active_tags))
                .map(|w| w.id)
                .collect();

            if visible.is_empty() {
                return Ok(json!({"success": true, "focused_id": 0}));
            }

            match target_str.to_lowercase().as_str() {
                "next" => {
                    let curr_idx = visible.iter().position(|&id| id == s.focused_id).unwrap_or(0);
                    let next_id = visible[(curr_idx + 1) % visible.len()];
                    update_focus(&mut s, observer, Some(next_id));
                }
                "prev" => {
                    let curr_idx = visible.iter().position(|&id| id == s.focused_id).unwrap_or(0);
                    let prev_id = visible[(curr_idx + visible.len() - 1) % visible.len()];
                    update_focus(&mut s, observer, Some(prev_id));
                }
                other => {
                    if let Ok(id) = other.parse::<u32>() {
                        update_focus(&mut s, observer, Some(id));
                    } else {
                        return Err(format!("Invalid focus target: '{other}'"));
                    }
                }
            }
            Ok(json!({"success": true, "focused_id": s.focused_id}))
        }

        "close" => {
            let target_id = params
                .get("id")
                .and_then(|v| v.as_u64())
                .map(|v| v as u32)
                .or_else(|| if s.focused_id != 0 { Some(s.focused_id) } else { None });

            if let Some(id) = target_id {
                s.pending_closes.push(id);
                Ok(json!({"success": true, "closed_id": id}))
            } else {
                Ok(json!({"success": false, "reason": "No window to close"}))
            }
        }

        "toggle_floating" => {
            let target_id = params
                .get("id")
                .and_then(|v| v.as_u64())
                .map(|v| v as u32)
                .or_else(|| if s.focused_id != 0 { Some(s.focused_id) } else { None });

            if let Some(id) = target_id {
                if let Some(w) = s.windows.iter_mut().find(|w| w.id == id) {
                    w.floating = !w.floating;
                }
                recompute_layout(&mut s, [0, 0, 1920, 1080], crate::config::BAR_HEIGHT);
                Ok(json!({"success": true, "id": id}))
            } else {
                Ok(json!({"success": false, "reason": "No window found"}))
            }
        }

        "toggle_fullscreen" => {
            let target_id = params
                .get("id")
                .and_then(|v| v.as_u64())
                .map(|v| v as u32)
                .or_else(|| if s.focused_id != 0 { Some(s.focused_id) } else { None });

            if let Some(id) = target_id {
                if let Some(w) = s.windows.iter_mut().find(|w| w.id == id) {
                    w.fullscreen = !w.fullscreen;
                }
                recompute_layout(&mut s, [0, 0, 1920, 1080], crate::config::BAR_HEIGHT);
                Ok(json!({"success": true, "id": id}))
            } else {
                Ok(json!({"success": false, "reason": "No window found"}))
            }
        }

        "set_master" => {
            let target_id = params
                .get("id")
                .and_then(|v| v.as_u64())
                .map(|v| v as u32)
                .or_else(|| if s.focused_id != 0 { Some(s.focused_id) } else { None });

            if let Some(id) = target_id {
                if let Some(pos) = s.windows.iter().position(|w| w.id == id) {
                    let win = s.windows.remove(pos);
                    s.windows.insert(0, win);
                }
                update_focus(&mut s, observer, Some(id));
                recompute_layout(&mut s, [0, 0, 1920, 1080], crate::config::BAR_HEIGHT);
                Ok(json!({"success": true, "master_id": id}))
            } else {
                Ok(json!({"success": false, "reason": "No window found"}))
            }
        }

        "set_layout" => {
            let layout_str = params.get("layout").and_then(|v| v.as_str()).unwrap_or("tile");
            let kind: LayoutKind = layout_str.parse()?;
            s.layout = kind.name().to_string();
            recompute_layout(&mut s, [0, 0, 1920, 1080], crate::config::BAR_HEIGHT);
            Ok(json!({"success": true, "layout": s.layout}))
        }

        "tag" => {
            let op = params.get("op").and_then(|v| v.as_str()).unwrap_or("");
            match op {
                "view" => {
                    let tag_num = params.get("tag").and_then(|v| v.as_u64()).unwrap_or(1) as u32;
                    let new_mask = tag_to_mask(tag_num);
                    let prev_mask = s.active_tags;
                    s.active_tags = new_mask;
                    observer.broadcast(TwmEvent::TagChanged {
                        previous: prev_mask,
                        current: new_mask,
                    });
                    update_focus(&mut s, observer, None);
                    recompute_layout(&mut s, [0, 0, 1920, 1080], crate::config::BAR_HEIGHT);
                    Ok(json!({"success": true, "active_tags": s.active_tags, "active_tag": tag_num}))
                }
                "toggle" => {
                    let tag_num = params.get("tag").and_then(|v| v.as_u64()).unwrap_or(1) as u32;
                    let bit = tag_to_mask(tag_num);
                    let new_mask = s.active_tags ^ bit;
                    let prev_mask = s.active_tags;
                    if new_mask != 0 {
                        s.active_tags = new_mask;
                        observer.broadcast(TwmEvent::TagChanged {
                            previous: prev_mask,
                            current: s.active_tags,
                        });
                        update_focus(&mut s, observer, None);
                        recompute_layout(&mut s, [0, 0, 1920, 1080], crate::config::BAR_HEIGHT);
                    }
                    Ok(json!({"success": true, "active_tags": s.active_tags}))
                }
                "move_window" => {
                    let target_id = params
                        .get("id")
                        .and_then(|v| v.as_u64())
                        .map(|v| v as u32)
                        .or_else(|| if s.focused_id != 0 { Some(s.focused_id) } else { None });

                    let tag_num = params.get("tag").and_then(|v| v.as_u64()).unwrap_or(1) as u32;
                    let new_tag_mask = tag_to_mask(tag_num);

                    if let Some(id) = target_id {
                        if let Some(w) = s.windows.iter_mut().find(|w| w.id == id) {
                            w.tag = new_tag_mask;
                        }
                        if s.focused_id == id && !is_window_visible(new_tag_mask, s.active_tags) {
                            update_focus(&mut s, observer, None);
                        }
                        recompute_layout(&mut s, [0, 0, 1920, 1080], crate::config::BAR_HEIGHT);
                        Ok(json!({"success": true, "id": id, "tag": tag_num}))
                    } else {
                        Ok(json!({"success": false, "reason": "No window found"}))
                    }
                }
                unknown => Err(format!("Unknown tag op: '{unknown}'")),
            }
        }

        unknown => Err(format!("Unknown dispatch action: '{unknown}'")),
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
