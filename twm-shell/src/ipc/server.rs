//! UNIX domain socket IPC server.
//!
//! Listens at `$XDG_RUNTIME_DIR/twm-ipc.sock` (or fallback).
//! Each accepted connection gets its own thread which reads NDJSON requests
//! and writes NDJSON responses.

use crate::ipc::observer::{ObserverHub, TwmEvent};
use crate::ipc::protocol::{method, ErrorResponse, Request, Response};
use crate::wm::{
    is_window_visible, recompute_current_layout, tag_to_mask, update_focus, LayoutKind,
};
use crate::ShellState;
use anyhow::{Context, Result};
use log::{debug, info, warn};
use serde_json::json;
use std::{
    collections::HashMap,
    env,
    io::{Read, Write},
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
    /// Setting this to true causes the listener thread to stop after the next loop check
    stop_flag: Arc<AtomicBool>,
    /// Pipe write fd used to wake the poll()ing listener thread immediately on stop()
    wake_write_fd: Option<std::os::unix::io::OwnedFd>,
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
    pub fn start(state: Arc<Mutex<ShellState>>, observer: Arc<ObserverHub>) -> Result<Self> {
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

        let listener = UnixListener::bind(&socket_path)
            .with_context(|| format!("binding IPC socket at {}", socket_path.display()))?;

        use std::os::unix::fs::MetadataExt;
        let bound_ino = std::fs::metadata(&socket_path)
            .map(|m| m.ino())
            .unwrap_or(0);

        // Non-blocking so listener thread can poll stop_flag without hanging
        listener
            .set_nonblocking(true)
            .context("set_nonblocking failed")?;

        info!(
            "IPC server listening at {} (ino={})",
            socket_path.display(),
            bound_ino
        );

        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_flag_clone = Arc::clone(&stop_flag);
        let active_streams = Arc::new(Mutex::new(HashMap::new()));
        let active_streams_clone = Arc::clone(&active_streams);
        let connection_threads = Arc::new(Mutex::new(Vec::new()));
        let connection_threads_clone = Arc::clone(&connection_threads);

        let (wake_read_fd, wake_write_fd) = nix::unistd::pipe()
            .map(|(r, w)| (Some(r), Some(w)))
            .unwrap_or((None, None));
        if let Some(ref r) = wake_read_fd {
            use std::os::unix::io::AsRawFd;
            let flags = unsafe { libc::fcntl(r.as_raw_fd(), libc::F_GETFL) };
            if flags >= 0 {
                unsafe { libc::fcntl(r.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK) };
            }
        }

        let handle = thread::Builder::new()
            .name("twm-ipc-listener".to_string())
            .spawn(move || {
                listener_loop(
                    listener,
                    wake_read_fd,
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
            wake_write_fd,
            socket_path,
            bound_ino,
            active_streams,
            connection_threads,
        })
    }

    /// Signal the listener thread to shut down, terminate client streams, and join all threads.
    pub fn stop(&mut self) {
        self.stop_flag.store(true, Ordering::SeqCst);
        if let Some(ref wfd) = self.wake_write_fd {
            use std::os::unix::io::AsRawFd;
            let byte = [1u8; 1];
            unsafe { libc::write(wfd.as_raw_fd(), byte.as_ptr().cast(), 1) };
        }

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

struct ClientConn {
    stream: UnixStream,
    read_buf: Vec<u8>,
}

fn listener_loop(
    listener: UnixListener,
    wake_read_fd: Option<std::os::unix::io::OwnedFd>,
    state: Arc<Mutex<ShellState>>,
    observer: Arc<ObserverHub>,
    stop_flag: Arc<AtomicBool>,
    active_streams: Arc<Mutex<HashMap<u64, UnixStream>>>,
    conn_threads: Arc<Mutex<Vec<thread::JoinHandle<()>>>>,
) {
    use std::os::unix::io::AsRawFd;
    let listener_fd = listener.as_raw_fd();
    let wake_fd = wake_read_fd.as_ref().map(|f| f.as_raw_fd()).unwrap_or(-1);

    let mut clients: Vec<ClientConn> = Vec::with_capacity(8);
    let mut pollfds: Vec<libc::pollfd> = Vec::with_capacity(16);
    let mut read_tmp = [0u8; 4096];
    let mut write_buf: Vec<u8> = Vec::with_capacity(4096);
    let mut next_sub_id: u64 = 1;

    while !stop_flag.load(Ordering::SeqCst) {
        pollfds.clear();
        pollfds.push(libc::pollfd {
            fd: listener_fd,
            events: libc::POLLIN,
            revents: 0,
        });
        if wake_fd >= 0 {
            pollfds.push(libc::pollfd {
                fd: wake_fd,
                events: libc::POLLIN,
                revents: 0,
            });
        }
        let clients_start = pollfds.len();
        for c in &clients {
            pollfds.push(libc::pollfd {
                fd: c.stream.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            });
        }

        let rc = unsafe { libc::poll(pollfds.as_mut_ptr(), pollfds.len() as libc::nfds_t, -1) };
        if rc < 0 {
            let err = std::io::Error::last_os_error();
            if err.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            warn!("IPC poll error: {err}");
            thread::sleep(std::time::Duration::from_millis(5));
            continue;
        }

        if wake_fd >= 0 && (pollfds[1].revents & libc::POLLIN) != 0 {
            let mut drain = [0u8; 64];
            unsafe { libc::read(wake_fd, drain.as_mut_ptr().cast(), drain.len()) };
            if stop_flag.load(Ordering::SeqCst) {
                break;
            }
        }

        // Accept all ready connections and process their first request immediately if available
        if (pollfds[0].revents & libc::POLLIN) != 0 {
            loop {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let _ = stream.set_nonblocking(true);
                        let mut conn = ClientConn {
                            stream,
                            read_buf: Vec::with_capacity(256),
                        };
                        match process_client_conn(
                            &mut conn,
                            &mut read_tmp,
                            &mut write_buf,
                            &state,
                            &observer,
                            &stop_flag,
                            &active_streams,
                            &conn_threads,
                            &mut next_sub_id,
                        ) {
                            ClientStatus::KeepOpen => clients.push(conn),
                            ClientStatus::Close | ClientStatus::HandedOff => {}
                        }
                    }
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                    Err(e) => {
                        if stop_flag.load(Ordering::SeqCst) {
                            break;
                        }
                        warn!("Transient IPC accept error: {e}");
                        break;
                    }
                }
            }
        }

        // Service existing ready clients in reverse order so swap_remove is O(1)
        let mut idx = clients.len();
        while idx > 0 {
            idx -= 1;
            let revents = pollfds
                .get(clients_start + idx)
                .map(|p| p.revents)
                .unwrap_or(0);
            if revents == 0 {
                continue;
            }
            if (revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR)) != 0 {
                let status = process_client_conn(
                    &mut clients[idx],
                    &mut read_tmp,
                    &mut write_buf,
                    &state,
                    &observer,
                    &stop_flag,
                    &active_streams,
                    &conn_threads,
                    &mut next_sub_id,
                );
                if matches!(status, ClientStatus::Close | ClientStatus::HandedOff) {
                    clients.swap_remove(idx);
                }
            }
        }
    }
    info!("IPC listener thread exiting.");
}

enum ClientStatus {
    KeepOpen,
    Close,
    HandedOff,
}

#[allow(clippy::too_many_arguments)]
fn process_client_conn(
    conn: &mut ClientConn,
    read_tmp: &mut [u8; 4096],
    write_buf: &mut Vec<u8>,
    state: &Arc<Mutex<ShellState>>,
    observer: &Arc<ObserverHub>,
    stop_flag: &Arc<AtomicBool>,
    active_streams: &Arc<Mutex<HashMap<u64, UnixStream>>>,
    conn_threads: &Arc<Mutex<Vec<thread::JoinHandle<()>>>>,
    next_sub_id: &mut u64,
) -> ClientStatus {
    loop {
        match conn.stream.read(read_tmp) {
            Ok(0) => return ClientStatus::Close,
            Ok(n) => {
                conn.read_buf.extend_from_slice(&read_tmp[..n]);
                if n < read_tmp.len() {
                    break;
                }
            }
            Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
            Err(ref e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return ClientStatus::Close,
        }
    }

    while let Some(nl_pos) = conn.read_buf.iter().position(|&b| b == b'\n') {
        let line_res = std::str::from_utf8(&conn.read_buf[..nl_pos]);
        let request: Request = match line_res {
            Ok(line) => {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    conn.read_buf.drain(..=nl_pos);
                    continue;
                }
                debug!("IPC << {}", trimmed);
                match serde_json::from_str(trimmed) {
                    Ok(r) => r,
                    Err(e) => {
                        let err = ErrorResponse::err(json!(null), -32700, format!("Parse error: {e}"));
                        let ok = write_response_buf(&mut conn.stream, write_buf, &err).is_ok();
                        conn.read_buf.drain(..=nl_pos);
                        if !ok {
                            return ClientStatus::Close;
                        }
                        continue;
                    }
                }
            }
            Err(e) => {
                let err = ErrorResponse::err(json!(null), -32700, format!("Parse error: {e}"));
                let ok = write_response_buf(&mut conn.stream, write_buf, &err).is_ok();
                conn.read_buf.drain(..=nl_pos);
                if !ok {
                    return ClientStatus::Close;
                }
                continue;
            }
        };
        conn.read_buf.drain(..=nl_pos);

        if request.method == method::SUBSCRIBE {
            let events_filter: Vec<String> = request
                .params
                .get("events")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|s| s.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default();
            let sub = observer.subscribe();
            let _ = conn.stream.set_nonblocking(false);
            let ack = Response::ok(request.id, json!({"subscribed": true}));
            if write_response_buf(&mut conn.stream, write_buf, &ack).is_err() {
                return ClientStatus::Close;
            }
            // Hand off the long-lived subscribe stream to its own thread.
            let dummy = UnixStream::pair().map(|(a, _)| a);
            let sub_stream = if let Ok(d) = dummy {
                std::mem::replace(&mut conn.stream, d)
            } else {
                return ClientStatus::Close;
            };
            let sub_id = *next_sub_id;
            *next_sub_id += 1;
            if let Ok(s_clone) = sub_stream.try_clone() {
                if let Ok(mut streams) = active_streams.lock() {
                    streams.insert(sub_id, s_clone);
                }
            }
            let stop = Arc::clone(stop_flag);
            let streams_ref = Arc::clone(active_streams);
            if let Ok(handle) = thread::Builder::new()
                .name("twm-ipc-sub".to_string())
                .spawn(move || {
                    struct SubGuard {
                        id: u64,
                        streams: Arc<Mutex<HashMap<u64, UnixStream>>>,
                    }
                    impl Drop for SubGuard {
                        fn drop(&mut self) {
                            if let Ok(mut s) = self.streams.lock() {
                                s.remove(&self.id);
                            }
                        }
                    }
                    let _guard = SubGuard {
                        id: sub_id,
                        streams: streams_ref,
                    };
                    let mut writer = std::io::BufWriter::new(sub_stream);
                    handle_subscribe(&mut writer, sub, events_filter, &stop);
                })
            {
                if let Ok(mut threads) = conn_threads.lock() {
                    threads.retain(|h| !h.is_finished());
                    threads.push(handle);
                }
            }
            return ClientStatus::HandedOff;
        }

        let mutates_visual_state = !matches!(
            request.method.as_str(),
            method::PING
                | method::GET_STATE
                | method::GET_WINDOWS
                | method::GET_FOCUS
                | method::GET_TAGS
                | method::GET_POWER_MODE
                | method::METRICS
                | method::INSPECT_SCENE
                | method::SNAPSHOT
                | method::WAIT_FOR
                | method::SPAWN
        );

        let write_ok = if try_write_fast_response(&request, state, write_buf, &mut conn.stream) {
            true
        } else {
            let response = dispatch_request(request, state, observer);
            if mutates_visual_state {
                if let Ok(s) = state.lock() {
                    s.wake_compositor();
                }
            }
            match response {
                Ok(resp) => write_response_buf(&mut conn.stream, write_buf, &resp).is_ok(),
                Err(err_resp) => write_response_buf(&mut conn.stream, write_buf, &err_resp).is_ok(),
            }
        };

        if !write_ok {
            return ClientStatus::Close;
        }
    }

    ClientStatus::KeepOpen
}

/// Zero-DOM fast path for high-frequency read-only IPC queries.
/// Serializes straight into `write_buf` without allocating an intermediate `serde_json::Value`.
fn try_write_fast_response(
    req: &Request,
    state: &Arc<Mutex<ShellState>>,
    write_buf: &mut Vec<u8>,
    stream: &mut UnixStream,
) -> bool {
    let write_header = |buf: &mut Vec<u8>, id: &serde_json::Value| {
        buf.clear();
        buf.extend_from_slice(br#"{"jsonrpc":"2.0","id":"#);
        let _ = serde_json::to_writer(&mut *buf, id);
        buf.extend_from_slice(br#","result":"#);
    };

    match req.method.as_str() {
        method::PING => {
            write_header(write_buf, &req.id);
            write_buf.extend_from_slice(br#"{"result":"pong"}}"#);
            write_buf.push(b'\n');
            let _ = write_all_nonblocking(stream, write_buf);
            true
        }
        method::GET_STATE => {
            let Ok(s) = state.lock() else {
                return false;
            };
            write_header(write_buf, &req.id);
            if serde_json::to_writer(&mut *write_buf, &*s).is_err() {
                return false;
            }
            drop(s);
            write_buf.extend_from_slice(b"}\n");
            let _ = write_all_nonblocking(stream, write_buf);
            true
        }
        method::GET_WINDOWS => {
            let Ok(s) = state.lock() else {
                return false;
            };
            write_header(write_buf, &req.id);
            if serde_json::to_writer(&mut *write_buf, &s.windows).is_err() {
                return false;
            }
            drop(s);
            write_buf.extend_from_slice(b"}\n");
            let _ = write_all_nonblocking(stream, write_buf);
            true
        }
        method::GET_FOCUS => {
            let Ok(s) = state.lock() else {
                return false;
            };
            write_header(write_buf, &req.id);
            if let Some(w) = s.windows.iter().find(|w| w.id == s.focused_id) {
                if serde_json::to_writer(&mut *write_buf, w).is_err() {
                    return false;
                }
            } else {
                write_buf.extend_from_slice(br#"{"id":0,"title":null}"#);
            }
            drop(s);
            write_buf.extend_from_slice(b"}\n");
            let _ = write_all_nonblocking(stream, write_buf);
            true
        }
        method::GET_TAGS => {
            let Ok(s) = state.lock() else {
                return false;
            };
            let active_tags = s.active_tags;
            let mut occupied_mask = 0u32;
            for w in &s.windows {
                occupied_mask |= w.tag;
            }
            drop(s);

            write_header(write_buf, &req.id);
            write_buf.push(b'[');
            for t in 1u32..=crate::config::NUM_TAGS as u32 {
                if t > 1 {
                    write_buf.push(b',');
                }
                let bit = 1u32 << (t - 1);
                let active = if (active_tags & bit) != 0 { "true" } else { "false" };
                let occupied = if (occupied_mask & bit) != 0 { "true" } else { "false" };
                let _ = write!(
                    write_buf,
                    r#"{{"tag":{t},"active":{active},"occupied":{occupied},"urgent":false}}"#
                );
            }
            write_buf.extend_from_slice(b"]}\n");
            let _ = write_all_nonblocking(stream, write_buf);
            true
        }
        method::GET_POWER_MODE => {
            let Ok(s) = state.lock() else {
                return false;
            };
            write_header(write_buf, &req.id);
            write_buf.extend_from_slice(br#"{"power_mode":"#);
            let _ = serde_json::to_writer(&mut *write_buf, &s.power_mode);
            let scanout = if s.direct_scanout { "true" } else { "false" };
            drop(s);
            let _ = write!(write_buf, r#","direct_scanout":{scanout}}}}}"#);
            write_buf.push(b'\n');
            let _ = write_all_nonblocking(stream, write_buf);
            true
        }
        _ => false,
    }
}

fn write_all_nonblocking(stream: &mut UnixStream, mut data: &[u8]) -> std::io::Result<()> {
    let mut retries = 0u32;
    while !data.is_empty() {
        match stream.write(data) {
            Ok(0) => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::WriteZero,
                    "failed to write response",
                ));
            }
            Ok(n) => {
                data = &data[n..];
                retries = 0;
            }
            Err(ref e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock && retries < 200 => {
                retries += 1;
                std::thread::yield_now();
            }
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

fn write_response_buf<T: serde::Serialize>(
    stream: &mut UnixStream,
    buf: &mut Vec<u8>,
    value: &T,
) -> Result<()> {
    buf.clear();
    serde_json::to_writer(&mut *buf, value)?;
    buf.push(b'\n');
    write_all_nonblocking(stream, buf)?;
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
                // Emit as a plain NDJSON object (not JSON-RPC envelope)
                let mut json = match serde_json::to_string(&json!({
                    "event": name,
                    "timestamp": timestamp_ms(),
                    "data": serde_json::to_value(&*event).unwrap_or(json!(null)),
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
        method::PING => Ok(Response::ok(id, json!({"result": "pong"}))),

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
                    "direct_scanout": s.direct_scanout,
                }),
            ))
        }

        method::DISPATCH => match handle_dispatch(req.params, state, observer) {
            Ok(val) => Ok(Response::ok(id, val)),
            Err(err_msg) => Err(ErrorResponse::err(id, -32602, err_msg)),
        },

        method::QUIT => {
            info!("IPC quit request received — sending SIGTERM to self.");
            if let Ok(mut s) = state.lock() {
                if !s.paused_pids.is_empty() {
                    crate::power::resume_clients(&s.paused_pids);
                    s.paused_pids.clear();
                }
            }
            let pid = nix::unistd::getpid();
            let _ = nix::sys::signal::kill(pid, nix::sys::signal::Signal::SIGTERM);
            Ok(Response::ok(id, json!({"success": true})))
        }

        method::MOCK_BATTERY => {
            let percent = req
                .params
                .get("percent")
                .and_then(|v| v.as_u64())
                .unwrap_or(100) as u32;
            let state_str = req
                .params
                .get("state")
                .and_then(|v| v.as_str())
                .unwrap_or("discharging");
            let charge_state = state_str
                .parse::<crate::ui::battery::BatteryChargeState>()
                .unwrap_or(crate::ui::battery::BatteryChargeState::Discharging);

            let perimeter = {
                let mut s = state.lock().map_err(|_| {
                    ErrorResponse::err(id.clone(), -32603, "Internal: state lock poisoned")
                })?;
                s.battery.update(percent, charge_state);
                s.battery.perimeter_border.active
            };

            observer.broadcast(TwmEvent::BatteryAlert {
                capacity: percent,
                perimeter_border: perimeter,
            });

            Ok(Response::ok(
                id,
                json!({
                    "success": true,
                    "percent": percent,
                    "state": state_str,
                    "perimeter_border": perimeter,
                }),
            ))
        }

        method::MOCK_GAME_START => {
            let app_id = req
                .params
                .get("app_id")
                .and_then(|v| v.as_str())
                .unwrap_or("unknown")
                .to_string();
            let start_timer = crate::power::start_game_detection(&app_id, state, observer);
            Ok(Response::ok(
                id,
                json!({"success": start_timer, "app_id": app_id, "debounce_ms": 3000}),
            ))
        }

        method::MOCK_GAME_STOP | method::GAMEMODE | method::SCRATCHPAD => {
            let operation = req
                .params
                .get("action")
                .and_then(|v| v.as_str())
                .unwrap_or("status");
            match req.method.as_str() {
                method::MOCK_GAME_STOP => {
                    set_game_mode(false, "mock_game_stop", state, observer, id)
                }
                method::GAMEMODE if operation == "enable" => {
                    set_game_mode(true, "manual", state, observer, id)
                }
                method::GAMEMODE if operation == "disable" => {
                    set_game_mode(false, "manual", state, observer, id)
                }
                method::GAMEMODE if operation == "track-pid" || operation == "track_pid" => {
                    let pid = req
                        .params
                        .get("pid")
                        .and_then(|v| v.as_i64())
                        .map(|v| v as i32)
                        .unwrap_or(0);
                    let mut s = state.lock().map_err(|_| {
                        ErrorResponse::err(id.clone(), -32603, "state lock poisoned")
                    })?;
                    if pid > 1
                        && pid != std::process::id() as i32
                        && !s.background_pids.contains(&pid)
                    {
                        s.background_pids.push(pid);
                    }
                    Ok(Response::ok(
                        id,
                        json!({"success": true, "background_pids": s.background_pids}),
                    ))
                }
                method::GAMEMODE => {
                    let s = state.lock().map_err(|_| {
                        ErrorResponse::err(id.clone(), -32603, "state lock poisoned")
                    })?;
                    Ok(Response::ok(
                        id,
                        json!({
                            "active": s.power_mode == "game",
                            "direct_scanout": s.direct_scanout,
                            "power_mode": s.power_mode,
                            "background_pids": s.background_pids,
                            "paused_pids": s.paused_pids,
                        }),
                    ))
                }
                method::SCRATCHPAD if operation == "toggle" => {
                    let mut s = state.lock().map_err(|_| {
                        ErrorResponse::err(id.clone(), -32603, "state lock poisoned")
                    })?;
                    if s.scratchpad.available_memory_kib.is_none() {
                        s.scratchpad
                            .prewarm(crate::power::scratchpad::available_memory_kib());
                    }
                    let visible = s.scratchpad.toggle();
                    Ok(Response::ok(
                        id,
                        json!({"prewarmed": s.scratchpad.prewarmed, "visible": visible, "app_id": s.scratchpad.app_id}),
                    ))
                }
                _ => {
                    let s = state.lock().map_err(|_| {
                        ErrorResponse::err(id.clone(), -32603, "state lock poisoned")
                    })?;
                    Ok(Response::ok(
                        id,
                        json!({"prewarmed": s.scratchpad.prewarmed, "visible": s.scratchpad.visible, "app_id": s.scratchpad.app_id, "available_memory_kib": s.scratchpad.available_memory_kib}),
                    ))
                }
            }
        }

        method::METRICS => {
            let mut s = state.lock().map_err(|_| {
                ErrorResponse::err(id.clone(), -32603, "Internal: state lock poisoned")
            })?;
            let action = req
                .params
                .get("action")
                .and_then(|v| v.as_str())
                .unwrap_or("get");
            if action == "reset" {
                s.scene_composition_latencies_us.clear();
                s.render_latencies_us.clear();
                return Ok(Response::ok(id, json!({"success": true, "reset": true})));
            }
            let sample = req
                .params
                .get("sample")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let [ow, oh] = s.output_size;
            if sample {
                let render_started = std::time::Instant::now();
                let _frame = crate::ui::render::render_frame(&s, ow.max(1) as u32, oh.max(1) as u32);
                let render_us = render_started.elapsed().as_micros().min(u64::MAX as u128) as u64;
                s.scene_composition_latencies_us.push(render_us);
                if s.scene_composition_latencies_us.len() > 600 {
                    s.scene_composition_latencies_us.remove(0);
                }
            }
            let mut composition_samples = s.scene_composition_latencies_us.clone();
            composition_samples.sort_unstable();
            let pct = |samples: &[u64], p: usize| -> u64 {
                samples
                    .get(samples.len().saturating_sub(1).saturating_mul(p) / 100)
                    .copied()
                    .unwrap_or(0)
            };
            let composition_min = composition_samples.first().copied().unwrap_or(0);
            let composition_avg = if composition_samples.is_empty() {
                0
            } else {
                composition_samples.iter().sum::<u64>() / composition_samples.len() as u64
            };
            let composition_p50 = pct(&composition_samples, 50);
            let composition_p95 = pct(&composition_samples, 95);
            let composition_p99 = pct(&composition_samples, 99);
            let foot_path = s
                .socket_path
                .as_ref()
                .map(|p| std::path::PathBuf::from(format!("{p}.foot.json")));
            let foot = foot_path
                .and_then(|p| std::fs::read(p).ok())
                .and_then(|data| serde_json::from_slice::<serde_json::Value>(&data).ok())
                .unwrap_or(json!({"status":"stopped","pid":null,"restart_count":0,"uptime_seconds":0,"memory_rss_kib":null,"backend_tick_latencies_us":{"min":0,"avg":0,"p99":0,"samples":0},"frame_drops":0,"host_rss_kib":null}));
            let gpu_render = if s.gpu_backend_active && !s.render_latencies_us.is_empty() {
                let mut r_samples: Vec<u64> = s.render_latencies_us.iter().copied().collect();
                r_samples.sort_unstable();
                let r_min = r_samples.first().copied().unwrap_or(0);
                let r_avg = r_samples.iter().sum::<u64>() / r_samples.len() as u64;
                let r_p50 = pct(&r_samples, 50);
                let r_p95 = pct(&r_samples, 95);
                let r_p99 = pct(&r_samples, 99);
                json!({
                    "available": true,
                    "min": r_min,
                    "avg": r_avg,
                    "p50": r_p50,
                    "p95": r_p95,
                    "p99": r_p99,
                    "samples": r_samples.len(),
                })
            } else {
                json!({
                    "available": false,
                    "min": null,
                    "avg": null,
                    "p50": null,
                    "p95": null,
                    "p99": null,
                    "samples": 0,
                    "reason": "backend does not expose presented frame rendering",
                })
            };
            let actual_scanout = s.direct_scanout && s.gpu_backend_active;
            let scanout_reason = if actual_scanout {
                "direct KMS scanout active"
            } else {
                "active DRM/KMS scanout is not implemented by the current backend"
            };
            Ok(Response::ok(
                id,
                json!({
                    "output_size": s.output_size,
                    "gpu_backend_active": s.gpu_backend_active,
                    "backend_mode": s.backend_mode,
                    "sampled": sample,
                    "render_latencies_us": gpu_render,
                    "scene_composition_latencies_us": {
                        "available": !composition_samples.is_empty(),
                        "min": composition_min,
                        "avg": composition_avg,
                        "p50": composition_p50,
                        "p95": composition_p95,
                        "p99": composition_p99,
                        "samples": composition_samples.len(),
                    },
                    "render_latency_us": {"available": s.gpu_backend_active && !s.render_latencies_us.is_empty(), "min": gpu_render["min"], "avg": gpu_render["avg"], "p99": gpu_render["p99"]},
                    "backend_tick_latencies_us": foot["backend_tick_latencies_us"],
                    "direct_scanout": actual_scanout,
                    "direct_scanout_requested": s.direct_scanout,
                    "direct_scanout_detail": {"active": actual_scanout, "requested": s.direct_scanout, "mode": if actual_scanout { "direct_kms" } else { "composited" }, "reason": scanout_reason},
                    "frame_drops": foot["frame_drops"],
                    "frame_drop_source": "host event-loop misses against its 16ms frame deadline; presentation timestamps are unavailable",
                    "scene_composition_latency_source": "on-demand CPU scene composition (only recorded when sample=true)",
                    "memory": {"host_rss_kib": foot["host_rss_kib"], "shell_rss_kib": foot["host_rss_kib"], "shell_rss_shared_with_host": true, "foot_server_rss_kib": foot["memory_rss_kib"], "scratchpad_rss_kib": null, "scratchpad_rss_available": false, "scratchpad_prewarmed": s.scratchpad.prewarmed, "scratchpad_memory_note": "scratchpad is an in-process eligibility state and does not own a child process"},
                    "foot_daemon": foot,
                    "input": {"gamepad_mode": s.gamepad_mode, "tablet_confined": s.tablet_confined, "injection_active": s.input_injection_active},
                    "tablet": {
                        "confined": s.tablet_confined,
                        "cursor": s.tablet.cursor,
                        "pressure": s.tablet.pressure,
                        "tilt": s.tablet.tilt,
                    },
                    "gamepad": {
                        "mode": s.gamepad_mode,
                        "cursor": s.gamepad.cursor,
                        "scroll": s.gamepad.scroll,
                        "l1_held": s.gamepad.l1_held,
                    },
                }),
            ))
        }

        method::FOOT => {
            let action = req
                .params
                .get("action")
                .and_then(|v| v.as_str())
                .unwrap_or("status");
            let path = {
                let s = state.lock().map_err(|_| {
                    ErrorResponse::err(id.clone(), -32603, "Internal: state lock poisoned")
                })?;
                s.socket_path
                    .as_ref()
                    .map(|p| std::path::PathBuf::from(format!("{p}.foot.command")))
            };
            if matches!(action, "start" | "stop" | "restart") {
                if let Some(path) = path {
                    std::fs::write(path, action).map_err(|e| {
                        ErrorResponse::err(
                            id.clone(),
                            -32603,
                            format!("Could not send foot daemon command: {e}"),
                        )
                    })?;
                }
            }
            let status_path = {
                let s = state.lock().map_err(|_| {
                    ErrorResponse::err(id.clone(), -32603, "Internal: state lock poisoned")
                })?;
                s.socket_path
                    .as_ref()
                    .map(|p| std::path::PathBuf::from(format!("{p}.foot.json")))
            };
            let status = status_path.and_then(|p| std::fs::read(p).ok()).and_then(|d| serde_json::from_slice::<serde_json::Value>(&d).ok()).unwrap_or(json!({"status":"stopped","pid":null,"restart_count":0,"uptime_seconds":0,"enabled":false}));
            Ok(Response::ok(id, status))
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
            let dock_visible = s.dock.is_visible(visible_windows.len());
            let now = std::time::Instant::now();
            Ok(Response::ok(
                id,
                json!({
                    "output": s.output,
                    "resolution": s.output_size,
                    "outputs": s.outputs,
                    "work_area": s.work_area,
                    "animations_active": s.is_animating(now),
                    "bar": {
                        "geometry": s.bar.geometry,
                        "visible": s.bar.visible,
                        "widgets": s.bar.widgets,
                    },
                    "battery_perimeter_border": {
                        "active": s.battery.perimeter_border.active,
                        "thickness_px": s.battery.perimeter_border.thickness_px,
                        "color": s.battery.perimeter_border.color,
                    },
                    "active_tags": s.active_tags,
                    "active_tag": active_tag_num,
                    "layout": s.layout,
                    "master_factor": s.mfact,
                    "windows": visible_windows,
                    "all_windows": s.windows,
                    "notifications": {
                        "count": s.notifications.items.len(),
                        "items": s.notifications.items,
                    },
                    "overlays": {
                        "spotlight": {
                            "visible": s.spotlight.visible,
                            "geometry": s.spotlight.geometry,
                        },
                        "dock": {
                            "visible": dock_visible,
                            "geometry": s.dock.geometry,
                        },
                        "wordle": {
                            "visible": s.wordle.visible,
                            "focused": s.wordle.focused,
                            "geometry": s.wordle.geometry,
                            "streak": s.wordle.streak,
                            "best_streak": s.wordle.best_streak,
                            "solved_total": s.wordle.solved_total,
                            "rows": s.wordle.rows.len(),
                        },
                        "mpris_card": {
                            "visible": s.mpris_card.visible,
                            "active": s.mpris_card.active,
                            "playing": s.mpris_card.playing,
                            "title": s.mpris_card.title,
                            "artist": s.mpris_card.artist,
                            "geometry": s.mpris_card.geometry,
                        },
                        "type_sprint": {
                            "visible": s.type_sprint.visible,
                            "focused": s.type_sprint.focused,
                            "geometry": s.type_sprint.geometry,
                        },
                        "scratch_board": {
                            "visible": s.scratch_board.visible,
                            "focused": s.scratch_board.focused,
                            "tab": format!("{:?}", s.scratch_board.tab).to_lowercase(),
                            "geometry": s.scratch_board.geometry,
                        },
                        "radial_menu": {
                            "visible": s.radial_menu.visible,
                            "center": s.radial_menu.center,
                            "radius": s.radial_menu.radius,
                            "selected_slice": s.radial_menu.selected_slice,
                            "slices": s.radial_menu.slices,
                        },
                        "osk": {
                            "visible": s.osk.visible,
                            "geometry": s.osk.geometry,
                            "selected_key": s.osk.selected_key,
                        },
                        "sysmenu": {
                            "visible": s.sysmenu.visible,
                            "geometry": s.sysmenu.geometry,
                            "selected_index": s.sysmenu.selected_index,
                            "selected_id": s.sysmenu.selected_id(),
                        },
                        "clipboard": {
                            "visible": s.clipboard.visible,
                            "geometry": s.clipboard.geometry,
                            "selected_index": s.clipboard.selected_index,
                        },
                        "emoji": {
                            "visible": s.emoji.visible,
                            "geometry": s.emoji.geometry,
                            "selected_index": s.emoji.selected_index,
                        },
                        "file_picker": {
                            "visible": s.file_picker.visible,
                        },
                        "share_picker": {
                            "visible": s.share_picker.visible,
                        },
                        "volume_popup": {
                            "visible": s.volume_popup.visible,
                            "geometry": s.volume_popup.geometry,
                        },
                        "brightness_popup": {
                            "visible": s.brightness_popup.visible,
                            "geometry": s.brightness_popup.geometry,
                        },
                        "battery_popup": {
                            "visible": s.battery_popup.visible,
                            "geometry": s.battery_popup.geometry,
                        },
                        "clock_popup": {
                            "visible": s.clock_popup.visible,
                            "geometry": s.clock_popup.geometry,
                        },
                        "network_popup": {
                            "visible": s.network_popup.visible,
                            "geometry": s.network_popup.geometry,
                            "selected_index": s.network_popup.selected_index,
                        },
                        "bt_popup": {
                            "visible": s.bt_popup.visible,
                            "geometry": s.bt_popup.geometry,
                        },
                        "sysmon": {
                            "visible": s.sysmon.visible,
                            "geometry": s.sysmon.geometry,
                        },
                        "night_light": {
                            "visible": s.night_light.visible,
                            "enabled": s.night_light.enabled,
                            "kelvin": s.night_light.kelvin,
                            "geometry": s.night_light.geometry,
                        },
                        "lockscreen": {
                            "locked": s.lockscreen.locked,
                        },
                        "polkit_prompt": {
                            "visible": s.polkit_prompt.visible,
                        },
                    },
                }),
            ))
        }

        method::SCREENSHOT => {
            if let Some(mode_str) = req.params.get("mode").and_then(|v| v.as_str()) {
                let Some(mode) = crate::ui::screenshot::ScreenshotMode::parse(mode_str) else {
                    return Err(ErrorResponse::err(
                        id,
                        -32602,
                        format!("unknown screenshot mode: {mode_str} (expected region|window|screen)"),
                    ));
                };
                if let Ok(mut s) = state.lock() {
                    s.screenshot.request(mode);
                    s.wake_compositor();
                } else {
                    return Err(ErrorResponse::err(
                        id,
                        -32603,
                        "Internal: state lock poisoned",
                    ));
                }
                return Ok(Response::ok(
                    id,
                    json!({
                        "success": true,
                        "native": true,
                        "mode": mode_str,
                    }),
                ));
            }
            let output_path = req
                .params
                .get("output")
                .and_then(|v| v.as_str())
                .unwrap_or("/tmp/twm-screenshot.png")
                .to_string();
            let region = req
                .params
                .get("region")
                .and_then(|v| v.as_array())
                .and_then(|a| {
                    if a.len() == 4 {
                        Some([
                            a[0].as_i64()? as i32,
                            a[1].as_i64()? as i32,
                            a[2].as_i64()? as i32,
                            a[3].as_i64()? as i32,
                        ])
                    } else {
                        None
                    }
                });
            let window_id = req
                .params
                .get("window_id")
                .and_then(|v| v.as_u64())
                .map(|v| v as u32);
            let crop_rect = if region.is_some() {
                region
            } else if let Some(wid) = window_id {
                let s = state.lock().map_err(|_| {
                    ErrorResponse::err(id.clone(), -32603, "Internal: state lock poisoned")
                })?;
                s.windows.iter().find(|w| w.id == wid).map(|w| w.geometry)
            } else {
                None
            };

            if let Some(rect) = crop_rect {
                let s = state.lock().map_err(|_| {
                    ErrorResponse::err(id.clone(), -32603, "Internal: state lock poisoned")
                })?;
                let ow = s.output_size[0].max(1) as u32;
                let oh = s.output_size[1].max(1) as u32;
                let rgba = crate::ui::render::render_frame(&s, ow, oh);
                let cx = rect[0].max(0).min(ow as i32) as usize;
                let cy = rect[1].max(0).min(oh as i32) as usize;
                let cw = rect[2].max(1).min(ow as i32 - cx as i32) as usize;
                let ch = rect[3].max(1).min(oh as i32 - cy as i32) as usize;
                let mut cropped = Vec::with_capacity(cw * ch * 4);
                let stride = ow as usize * 4;
                for row in cy..(cy + ch) {
                    let start = row * stride + cx * 4;
                    let end = start + cw * 4;
                    cropped.extend_from_slice(&rgba[start..end]);
                }
                return match crate::ui::render::png::write_png_rgba(
                    cw as u32,
                    ch as u32,
                    &cropped,
                    std::path::Path::new(&output_path),
                ) {
                    Ok(()) => Ok(Response::ok(
                        id,
                        json!({
                            "success": true,
                            "output": output_path,
                            "width": cw,
                            "height": ch,
                            "source": "cpu_fallback",
                            "cropped": true,
                            "region": [cx, cy, cw, ch],
                        }),
                    )),
                    Err(e) => Err(ErrorResponse::err(
                        id,
                        -32603,
                        format!("Screenshot capture failed: {e}"),
                    )),
                };
            }

            let pending_req = {
                let mut s = state.lock().map_err(|_| {
                    ErrorResponse::err(id.clone(), -32603, "Internal: state lock poisoned")
                })?;
                if s.gpu_backend_active {
                    let pending = Arc::new(Mutex::new(crate::PendingScreenshot {
                        path: std::path::PathBuf::from(&output_path),
                        result: None,
                    }));
                    s.pending_screenshot = Some(Arc::clone(&pending));
                    s.wake_compositor();
                    Some(pending)
                } else {
                    None
                }
            };
            if let Some(pending) = pending_req {
                let deadline = std::time::Instant::now() + std::time::Duration::from_millis(1000);
                while std::time::Instant::now() < deadline {
                    if let Ok(guard) = pending.lock() {
                        if let Some(res) = guard.result.clone() {
                            return match res {
                                Ok((width, height)) => Ok(Response::ok(
                                    id,
                                    json!({
                                        "success": true,
                                        "output": output_path,
                                        "width": width,
                                        "height": height,
                                        "source": "gpu",
                                    }),
                                )),
                                Err(e) => Err(ErrorResponse::err(
                                    id,
                                    -32603,
                                    format!("Screenshot capture failed: {e}"),
                                )),
                            };
                        }
                    }
                    std::thread::sleep(std::time::Duration::from_millis(4));
                }
            }
            let s = state.lock().map_err(|_| {
                ErrorResponse::err(id.clone(), -32603, "Internal: state lock poisoned")
            })?;
            match crate::ui::render::capture_screenshot(&s, std::path::Path::new(&output_path)) {
                Ok(()) => Ok(Response::ok(
                    id,
                    json!({
                        "success": true,
                        "output": output_path,
                        "width": s.output_size[0],
                        "height": s.output_size[1],
                        "source": "cpu_fallback",
                    }),
                )),
                Err(e) => Err(ErrorResponse::err(
                    id,
                    -32603,
                    format!("Screenshot capture failed: {e}"),
                )),
            }
        }

        method::INJECT_KEY => {
            let keysym = req
                .params
                .get("keysym")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            let state_str = req
                .params
                .get("state")
                .and_then(|v| v.as_str())
                .unwrap_or("press");
            let pressed = state_str == "press";
            let mod_str = req
                .params
                .get("modifiers")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            let mut logo = false;
            let mut ctrl = false;
            let mut shift = false;
            let mut alt = false;
            for part in mod_str.split('+').map(str::trim).filter(|p| !p.is_empty()) {
                match part {
                    "logo" | "super" | "meta" | "mod4" => logo = true,
                    "ctrl" | "control" => ctrl = true,
                    "shift" => shift = true,
                    "alt" | "mod1" => alt = true,
                    _ => {}
                }
            }
            let modifiers = crate::input::KeyModifiers::new(logo, ctrl, shift, alt);
            let consumed = if pressed {
                let mut shell = state.lock().map_err(|_| {
                    ErrorResponse::err(id.clone(), -32603, "Internal: state lock poisoned")
                })?;
                shell.input_injection_active = true;
                crate::input::process_key_event(&mut shell, observer, &keysym, modifiers)
            } else {
                if let Ok(mut shell) = state.lock() {
                    shell.input_injection_active = false;
                }
                false
            };
            Ok(Response::ok(
                id,
                json!({
                    "success": true,
                    "keysym": keysym,
                    "state": if pressed { "press" } else { "release" },
                    "modifiers": mod_str,
                    "consumed": consumed,
                }),
            ))
        }

        method::INJECT_GAMEPAD => {
            let button_or_axis = req
                .params
                .get("button_or_axis")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let value = req
                .params
                .get("value")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0);

            let mut s = state.lock().map_err(|_| {
                ErrorResponse::err(id.clone(), -32603, "Internal: state lock poisoned")
            })?;

            crate::input::process_gamepad_event(&mut s, observer, &button_or_axis, value)
                .map_err(|e| ErrorResponse::err(id.clone(), -32602, e))?;
            s.input_injection_active = value.abs() > f64::EPSILON;

            Ok(Response::ok(
                id,
                json!({
                    "success": true,
                    "gamepad_mode": s.gamepad_mode,
                    "button_or_axis": button_or_axis,
                    "value": value,
                }),
            ))
        }

        method::INJECT_TABLET => {
            let x = req.params.get("x").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let y = req.params.get("y").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let pressure = req
                .params
                .get("pressure")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0);
            let tilt_x = req
                .params
                .get("tilt_x")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0);
            let tilt_y = req
                .params
                .get("tilt_y")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0);

            let mut s = state.lock().map_err(|_| {
                ErrorResponse::err(id.clone(), -32603, "Internal: state lock poisoned")
            })?;

            let mapped_cursor =
                crate::input::process_tablet_event(&mut s, x, y, pressure, tilt_x, tilt_y);
            s.input_injection_active = pressure > 0.0;

            Ok(Response::ok(
                id,
                json!({
                    "success": true,
                    "tablet_confined": s.tablet_confined,
                    "cursor": mapped_cursor,
                    "pressure": pressure,
                    "tilt": [tilt_x, tilt_y],
                }),
            ))
        }

        method::INJECT_POINTER => {
            let x = req.params.get("x").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let y = req.params.get("y").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let click = req.params.get("click").and_then(|v| v.as_u64());
            let ptr_state = req
                .params
                .get("state")
                .and_then(|v| v.as_str())
                .unwrap_or(if click.is_some() { "click" } else { "motion" });
            let in_rect = |r: [i32; 4]| {
                x >= r[0] as f64
                    && x < (r[0] + r[2]) as f64
                    && y >= r[1] as f64
                    && y < (r[1] + r[3]) as f64
            };
            let mut hit = "none".to_string();
            let is_click = matches!(ptr_state, "click" | "press");
            let mut s = state.lock().map_err(|_| {
                ErrorResponse::err(id.clone(), -32603, "Internal: state lock poisoned")
            })?;
            if is_click {
                if s.bar.is_close_button_hit(x, y) && s.focused_id != 0 {
                    let focused_id = s.focused_id;
                    info!("Close button [X] clicked at ({x}, {y}); queuing close for window #{focused_id}");
                    s.pending_closes.push(focused_id);
                    s.pending_configures = true;
                    hit = "bar_close_button".to_string();
                } else if s.spotlight.visible && in_rect(s.spotlight.geometry) {
                    hit = "spotlight".to_string();
                } else if s.sysmenu.visible && in_rect(s.sysmenu.geometry) {
                    hit = "sysmenu".to_string();
                } else if s.osk.visible && in_rect(s.osk.geometry) {
                    hit = "osk".to_string();
                } else if s.night_light.visible && in_rect(s.night_light.geometry) {
                    if in_rect(s.night_light.toggle_btn_rect()) {
                        s.night_light.toggle();
                        hit = "night_light_toggle".to_string();
                    } else {
                        hit = "night_light_popup".to_string();
                    }
                } else if s.volume_popup.visible && in_rect(s.volume_popup.geometry) {
                    hit = "volume_popup".to_string();
                } else if s.brightness_popup.visible && in_rect(s.brightness_popup.geometry) {
                    hit = "brightness_popup".to_string();
                } else if s.battery_popup.visible && in_rect(s.battery_popup.geometry) {
                    hit = "battery_popup".to_string();
                } else if s.clock_popup.visible && in_rect(s.clock_popup.geometry) {
                    hit = "clock_popup".to_string();
                } else if s.network_popup.visible && in_rect(s.network_popup.geometry) {
                    hit = "network_popup".to_string();
                } else if s.bt_popup.visible && in_rect(s.bt_popup.geometry) {
                    hit = "bt_popup".to_string();
                } else if s.sysmon.visible && in_rect(s.sysmon.geometry) {
                    hit = "sysmon".to_string();
                } else if s.bar.visible && in_rect(s.bar.geometry) {
                    hit = "bar".to_string();
                } else {
                    let target_id = s
                        .windows
                        .iter()
                        .rev()
                        .find(|w| is_window_visible(w.tag, s.active_tags) && in_rect(w.geometry))
                        .map(|w| w.id);
                    if let Some(wid) = target_id {
                        update_focus(&mut s, observer, Some(wid));
                        hit = format!("window:{wid}");
                    }
                }
            }
            s.input_injection_active = is_click;
            Ok(Response::ok(
                id,
                json!({
                    "success": true,
                    "x": x,
                    "y": y,
                    "click": click,
                    "state": ptr_state,
                    "hit": hit,
                }),
            ))
        }

        method::BAR_PUSH_WIDGET => {
            let id_str = req
                .params
                .get("id")
                .and_then(|v| v.as_str())
                .ok_or_else(|| ErrorResponse::err(id.clone(), -32602, "Missing parameter 'id'"))?
                .to_string();
            let text = req
                .params
                .get("text")
                .and_then(|v| v.as_str())
                .ok_or_else(|| ErrorResponse::err(id.clone(), -32602, "Missing parameter 'text'"))?
                .to_string();
            let icon = req
                .params
                .get("icon")
                .and_then(|v| v.as_str())
                .map(String::from);
            let click = req
                .params
                .get("click")
                .and_then(|v| v.as_str())
                .map(String::from);

            let widget = crate::ui::bar::BarWidget {
                id: id_str,
                icon,
                text,
                click,
            };

            let mut s = state.lock().map_err(|_| {
                ErrorResponse::err(id.clone(), -32603, "Internal: state lock poisoned")
            })?;
            s.bar.push_widget(widget.clone());

            Ok(Response::ok(
                id,
                json!({
                    "success": true,
                    "widget": widget,
                }),
            ))
        }

        method::DOCK => {
            let op = req.params.get("op").and_then(|v| v.as_str()).unwrap_or("");
            let mut s = state.lock().map_err(|_| {
                ErrorResponse::err(id.clone(), -32603, "Internal: state lock poisoned")
            })?;
            let visible_windows_count = s
                .windows
                .iter()
                .filter(|w| is_window_visible(w.tag, s.active_tags))
                .count();
            match op {
                "show" => {
                    s.dock.show();
                    Ok(Response::ok(id, json!({"success": true, "visible": true})))
                }
                "hide" => {
                    s.dock.hide();
                    Ok(Response::ok(id, json!({"success": true, "visible": false})))
                }
                _ => {
                    let vis = s.dock.is_visible(visible_windows_count);
                    Ok(Response::ok(id, json!({"success": true, "visible": vis})))
                }
            }
        }

        method::SPOTLIGHT => {
            let op = req.params.get("op").and_then(|v| v.as_str()).unwrap_or("");
            let mut s = state.lock().map_err(|_| {
                ErrorResponse::err(id.clone(), -32603, "Internal: state lock poisoned")
            })?;
            match op {
                "show" => {
                    s.spotlight.show();
                    Ok(Response::ok(id, json!({"success": true, "visible": true})))
                }
                "hide" => {
                    s.spotlight.hide();
                    Ok(Response::ok(id, json!({"success": true, "visible": false})))
                }
                "toggle" => {
                    s.spotlight.toggle();
                    Ok(Response::ok(
                        id,
                        json!({"success": true, "visible": s.spotlight.visible}),
                    ))
                }
                "query" => {
                    let text = req
                        .params
                        .get("text")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    let windows = s.windows.clone();
                    let candidates = s.spotlight.query(&text, &windows);
                    Ok(Response::ok(
                        id,
                        json!({
                            "success": true,
                            "query": text,
                            "candidates": candidates,
                        }),
                    ))
                }
                other => Err(ErrorResponse::err(
                    id,
                    -32602,
                    format!("Unknown spotlight op: {other}"),
                )),
            }
        }

        method::RADIAL_MENU => {
            let op = req.params.get("op").and_then(|v| v.as_str()).unwrap_or("");
            let mut s = state.lock().map_err(|_| {
                ErrorResponse::err(id.clone(), -32603, "Internal: state lock poisoned")
            })?;
            match op {
                "show" => {
                    let center = if let Some(w) = s.windows.iter().find(|w| w.id == s.focused_id) {
                        let [wx, wy, ww, wh] = w.geometry;
                        [wx.saturating_add(ww / 2), wy.saturating_add(wh / 2)]
                    } else {
                        [960, 540]
                    };
                    s.radial_menu.show(center);
                    Ok(Response::ok(
                        id,
                        json!({
                            "success": true,
                            "visible": true,
                            "center": center,
                        }),
                    ))
                }
                "hide" => {
                    s.radial_menu.hide();
                    Ok(Response::ok(id, json!({"success": true, "visible": false})))
                }
                "select" => {
                    let slice = req
                        .params
                        .get("slice")
                        .and_then(|v| v.as_u64())
                        .map(|v| v as u32)
                        .unwrap_or(0);
                    let res = crate::ui::radial::execute_radial_slice(&mut s, slice, observer)
                        .map_err(|e| ErrorResponse::err(id.clone(), -32602, e))?;
                    Ok(Response::ok(
                        id,
                        json!({
                            "success": true,
                            "selected_slice": slice,
                            "action": res,
                        }),
                    ))
                }
                _ => Ok(Response::ok(
                    id,
                    json!({
                        "success": true,
                        "visible": s.radial_menu.visible,
                        "center": s.radial_menu.center,
                        "radius": s.radial_menu.radius,
                        "selected_slice": s.radial_menu.selected_slice,
                        "slices": s.radial_menu.slices,
                    }),
                )),
            }
        }

        method::OSK => {
            let op = req.params.get("op").and_then(|v| v.as_str()).unwrap_or("");
            let mut s = state.lock().map_err(|_| {
                ErrorResponse::err(id.clone(), -32603, "Internal: state lock poisoned")
            })?;
            match op {
                "show" => {
                    s.osk.show();
                    Ok(Response::ok(id, json!({"success": true, "visible": true})))
                }
                "hide" => {
                    s.osk.hide();
                    Ok(Response::ok(id, json!({"success": true, "visible": false})))
                }
                "toggle" => {
                    s.osk.toggle();
                    Ok(Response::ok(
                        id,
                        json!({"success": true, "visible": s.osk.visible}),
                    ))
                }
                "navigate" => {
                    let d_row = req
                        .params
                        .get("d_row")
                        .and_then(|v| v.as_i64())
                        .unwrap_or(0) as i32;
                    let d_col = req
                        .params
                        .get("d_col")
                        .and_then(|v| v.as_i64())
                        .unwrap_or(0) as i32;
                    s.osk.navigate(d_row, d_col);
                    Ok(Response::ok(
                        id,
                        json!({
                            "success": true,
                            "selected_key": s.osk.selected_key,
                            "key": s.osk.current_key(),
                        }),
                    ))
                }
                "press" => {
                    let key = crate::ui::osk::press_osk_key(&mut s);
                    Ok(Response::ok(
                        id,
                        json!({"success": true, "pressed_key": key}),
                    ))
                }
                _ => Ok(Response::ok(
                    id,
                    json!({
                        "success": true,
                        "visible": s.osk.visible,
                        "geometry": s.osk.geometry,
                        "selected_key": s.osk.selected_key,
                        "key": s.osk.current_key(),
                    }),
                )),
            }
        }

        method::SYSMENU => {
            let op = req.params.get("op").and_then(|v| v.as_str()).unwrap_or("");
            let mut s = state.lock().map_err(|_| {
                ErrorResponse::err(id.clone(), -32603, "Internal: state lock poisoned")
            })?;
            let [ow, oh] = s.output_size;
            s.sysmenu.reposition(ow, oh);
            match op {
                "show" => {
                    s.sysmenu.show();
                    s.wake_compositor();
                    Ok(Response::ok(id, json!({"success": true, "visible": true})))
                }
                "hide" => {
                    s.sysmenu.hide();
                    s.wake_compositor();
                    Ok(Response::ok(id, json!({"success": true, "visible": false})))
                }
                "toggle" => {
                    s.sysmenu.toggle();
                    s.wake_compositor();
                    Ok(Response::ok(
                        id,
                        json!({"success": true, "visible": s.sysmenu.visible}),
                    ))
                }
                _ => Ok(Response::ok(
                    id,
                    json!({
                        "success": true,
                        "visible": s.sysmenu.visible,
                        "geometry": s.sysmenu.geometry,
                        "selected_index": s.sysmenu.selected_index,
                        "selected_id": s.sysmenu.selected_id(),
                    }),
                )),
            }
        }

        method::SNAPSHOT => {
            let s = state.lock().map_err(|_| {
                ErrorResponse::err(id.clone(), -32603, "Internal: state lock poisoned")
            })?;
            let now = std::time::Instant::now();
            let visible_count = s
                .windows
                .iter()
                .filter(|w| is_window_visible(w.tag, s.active_tags))
                .count();
            let windows: Vec<serde_json::Value> = s
                .windows
                .iter()
                .map(|w| {
                    json!({
                        "id": w.id,
                        "app_id": w.app_id,
                        "title": w.title,
                        "geometry": w.geometry,
                        "tag": w.tag,
                        "visible": is_window_visible(w.tag, s.active_tags),
                        "floating": w.floating,
                        "fullscreen": w.fullscreen,
                        "focused": w.id == s.focused_id,
                    })
                })
                .collect();
            let overlays = vec![
                json!({"name": "spotlight", "visible": s.spotlight.visible, "geometry": s.spotlight.geometry}),
                json!({"name": "dock", "visible": s.dock.is_visible(visible_count), "geometry": s.dock.geometry}),
                json!({"name": "wordle", "visible": s.wordle.visible, "focused": s.wordle.focused, "geometry": s.wordle.geometry, "streak": s.wordle.streak, "best_streak": s.wordle.best_streak, "solved_total": s.wordle.solved_total}),
                json!({"name": "mpris_card", "visible": s.mpris_card.visible, "geometry": s.mpris_card.geometry}),
                json!({"name": "type_sprint", "visible": s.type_sprint.visible, "focused": s.type_sprint.focused, "geometry": s.type_sprint.geometry}),
                json!({"name": "scratch_board", "visible": s.scratch_board.visible, "focused": s.scratch_board.focused, "geometry": s.scratch_board.geometry}),
                json!({"name": "radial_menu", "visible": s.radial_menu.visible, "center": s.radial_menu.center, "radius": s.radial_menu.radius, "selected_slice": s.radial_menu.selected_slice}),
                json!({"name": "osk", "visible": s.osk.visible, "geometry": s.osk.geometry, "selected_key": s.osk.selected_key}),
                json!({"name": "sysmenu", "visible": s.sysmenu.visible, "geometry": s.sysmenu.geometry, "selected_index": s.sysmenu.selected_index, "selected_id": s.sysmenu.selected_id()}),
                json!({"name": "clipboard", "visible": s.clipboard.visible, "geometry": s.clipboard.geometry, "selected_index": s.clipboard.selected_index}),
                json!({"name": "emoji", "visible": s.emoji.visible, "geometry": s.emoji.geometry, "selected_index": s.emoji.selected_index}),
                json!({"name": "volume_popup", "visible": s.volume_popup.visible, "geometry": s.volume_popup.geometry}),
                json!({"name": "brightness_popup", "visible": s.brightness_popup.visible, "geometry": s.brightness_popup.geometry}),
                json!({"name": "battery_popup", "visible": s.battery_popup.visible, "geometry": s.battery_popup.geometry}),
                json!({"name": "clock_popup", "visible": s.clock_popup.visible, "geometry": s.clock_popup.geometry}),
                json!({"name": "network_popup", "visible": s.network_popup.visible, "geometry": s.network_popup.geometry, "selected_index": s.network_popup.selected_index}),
                json!({"name": "bt_popup", "visible": s.bt_popup.visible, "geometry": s.bt_popup.geometry}),
                json!({"name": "sysmon", "visible": s.sysmon.visible, "geometry": s.sysmon.geometry}),
                json!({"name": "night_light", "visible": s.night_light.visible, "enabled": s.night_light.enabled, "kelvin": s.night_light.kelvin, "geometry": s.night_light.geometry}),
                json!({"name": "lockscreen", "visible": s.lockscreen.locked}),
                json!({"name": "polkit_prompt", "visible": s.polkit_prompt.visible}),
            ];
            Ok(Response::ok(
                id,
                json!({
                    "output": s.output,
                    "output_size": s.output_size,
                    "active_tags": s.active_tags,
                    "focused_id": s.focused_id,
                    "layout": s.layout,
                    "animations_active": s.is_animating(now),
                    "bar": {
                        "visible": s.bar.visible,
                        "geometry": s.bar.geometry,
                        "widgets": s.bar.widgets,
                    },
                    "notifications": s.notifications.items,
                    "windows": windows,
                    "overlays": overlays,
                }),
            ))
        }

        method::OVERLAY => {
            let name = req
                .params
                .get("name")
                .and_then(|v| v.as_str())
                .ok_or_else(|| ErrorResponse::err(id.clone(), -32602, "Missing parameter 'name'"))?
                .to_ascii_lowercase();
            let op = req
                .params
                .get("op")
                .and_then(|v| v.as_str())
                .unwrap_or("status");
            let mut s = state.lock().map_err(|_| {
                ErrorResponse::err(id.clone(), -32603, "Internal: state lock poisoned")
            })?;
            let [ow, oh] = s.output_size;
            let bar_h = s.effective_bar_height() as i32;
            let visible_count = s
                .windows
                .iter()
                .filter(|w| is_window_visible(w.tag, s.active_tags))
                .count();
            let (is_popup, vis) = match name.as_str() {
                "spotlight" => {
                    match op {
                        "show" => s.spotlight.show(),
                        "hide" => s.spotlight.hide(),
                        "toggle" => s.spotlight.toggle(),
                        _ => {}
                    }
                    (false, s.spotlight.visible)
                }
                "dock" => {
                    match op {
                        "show" => s.dock.show(),
                        "hide" => s.dock.hide(),
                        "toggle" => s.dock.toggle(visible_count),
                        _ => {}
                    }
                    (false, s.dock.is_visible(visible_count))
                }
                "wordle" => {
                    match op {
                        "show" => s.wordle.show(),
                        "hide" => s.wordle.hide(),
                        "toggle" => s.wordle.toggle(),
                        _ => {}
                    }
                    (false, s.wordle.visible)
                }
                "mpris_card" | "mpris" => {
                    match op {
                        "show" => s.mpris_card.visible = true,
                        "hide" => s.mpris_card.visible = false,
                        "toggle" => s.mpris_card.visible = !s.mpris_card.visible,
                        _ => {}
                    }
                    (false, s.mpris_card.visible)
                }
                "type_sprint" | "sprint" => {
                    match op {
                        "show" => s.type_sprint.visible = true,
                        "hide" => {
                            s.type_sprint.visible = false;
                            s.type_sprint.focused = false;
                        }
                        "toggle" => {
                            s.type_sprint.visible = !s.type_sprint.visible;
                            if !s.type_sprint.visible {
                                s.type_sprint.focused = false;
                            }
                        }
                        _ => {}
                    }
                    (false, s.type_sprint.visible)
                }
                "scratch_board" | "notes" | "sketch" => {
                    if name == "sketch" {
                        s.scratch_board.tab = crate::ui::scratch_board::BoardTab::Sketch;
                    } else if name == "notes" {
                        s.scratch_board.tab = crate::ui::scratch_board::BoardTab::Notes;
                    }
                    match op {
                        "show" => s.scratch_board.show(),
                        "hide" => s.scratch_board.hide(),
                        "toggle" => s.scratch_board.toggle(),
                        _ => {}
                    }
                    (false, s.scratch_board.visible)
                }
                "radial_menu" | "radial-menu" => {
                    match op {
                        "show" => {
                            let center = [ow / 2, oh / 2];
                            s.radial_menu.show(center);
                        }
                        "hide" => s.radial_menu.hide(),
                        "toggle" => {
                            if s.radial_menu.visible {
                                s.radial_menu.hide();
                            } else {
                                s.radial_menu.show([ow / 2, oh / 2]);
                            }
                        }
                        _ => {}
                    }
                    (false, s.radial_menu.visible)
                }
                "osk" => {
                    match op {
                        "show" => s.osk.show(),
                        "hide" => s.osk.hide(),
                        "toggle" => s.osk.toggle(),
                        _ => {}
                    }
                    (false, s.osk.visible)
                }
                "sysmenu" => {
                    s.sysmenu.reposition(ow, oh);
                    match op {
                        "show" => s.sysmenu.show(),
                        "hide" => s.sysmenu.hide(),
                        "toggle" => s.sysmenu.toggle(),
                        _ => {}
                    }
                    (false, s.sysmenu.visible)
                }
                "clipboard" => {
                    match op {
                        "show" => s.clipboard.open(false, ow, oh),
                        "hide" => s.clipboard.hide(),
                        "toggle" => {
                            if s.clipboard.visible {
                                s.clipboard.hide();
                            } else {
                                s.clipboard.open(false, ow, oh);
                            }
                        }
                        _ => {}
                    }
                    (false, s.clipboard.visible)
                }
                "emoji" => {
                    match op {
                        "show" => {
                            if !s.emoji.visible {
                                s.emoji.toggle(ow, oh);
                            }
                        }
                        "hide" => s.emoji.hide(),
                        "toggle" => s.emoji.toggle(ow, oh),
                        _ => {}
                    }
                    (false, s.emoji.visible)
                }
                "volume_popup" | "volume" => {
                    match op {
                        "show" => {
                            if !s.volume_popup.visible {
                                s.volume_popup.toggle(ow, bar_h);
                            }
                        }
                        "hide" => s.volume_popup.hide(),
                        "toggle" => s.volume_popup.toggle(ow, bar_h),
                        _ => {}
                    }
                    (true, s.volume_popup.visible)
                }
                "brightness_popup" | "brightness" => {
                    match op {
                        "show" => {
                            if !s.brightness_popup.visible {
                                s.brightness_popup.toggle(ow, bar_h);
                            }
                        }
                        "hide" => s.brightness_popup.hide(),
                        "toggle" => s.brightness_popup.toggle(ow, bar_h),
                        _ => {}
                    }
                    (true, s.brightness_popup.visible)
                }
                "battery_popup" | "battery" => {
                    let pct = s.battery.percent;
                    let charging = matches!(
                        s.battery.state,
                        crate::ui::battery::BatteryChargeState::Charging
                    );
                    match op {
                        "show" => {
                            if !s.battery_popup.visible {
                                s.battery_popup.toggle(ow, bar_h, pct, charging);
                            }
                        }
                        "hide" => s.battery_popup.hide(),
                        "toggle" => s.battery_popup.toggle(ow, bar_h, pct, charging),
                        _ => {}
                    }
                    (true, s.battery_popup.visible)
                }
                "clock_popup" | "clock" => {
                    match op {
                        "show" => {
                            if !s.clock_popup.visible {
                                s.clock_popup.toggle(ow, bar_h);
                            }
                        }
                        "hide" => s.clock_popup.hide(),
                        "toggle" => s.clock_popup.toggle(ow, bar_h),
                        _ => {}
                    }
                    (true, s.clock_popup.visible)
                }
                "network_popup" | "network" => {
                    match op {
                        "show" => {
                            if !s.network_popup.visible {
                                s.network_popup.toggle(ow, bar_h);
                            }
                        }
                        "hide" => s.network_popup.hide(),
                        "toggle" => s.network_popup.toggle(ow, bar_h),
                        _ => {}
                    }
                    (true, s.network_popup.visible)
                }
                "bt_popup" | "bt" | "bluetooth" => {
                    match op {
                        "show" => {
                            if !s.bt_popup.visible {
                                s.bt_popup.toggle(ow, bar_h);
                            }
                        }
                        "hide" => s.bt_popup.hide(),
                        "toggle" => s.bt_popup.toggle(ow, bar_h),
                        _ => {}
                    }
                    (true, s.bt_popup.visible)
                }
                "sysmon" => {
                    match op {
                        "show" => {
                            if !s.sysmon.visible {
                                s.sysmon.toggle(ow, bar_h);
                            }
                        }
                        "hide" => s.sysmon.hide(),
                        "toggle" => s.sysmon.toggle(ow, bar_h),
                        _ => {}
                    }
                    (true, s.sysmon.visible)
                }
                "night_light" | "night-light" => {
                    match op {
                        "show" => {
                            if !s.night_light.visible {
                                s.night_light.toggle_popup(ow, bar_h);
                            }
                        }
                        "hide" => s.night_light.hide_popup(),
                        "toggle" => s.night_light.toggle_popup(ow, bar_h),
                        _ => {}
                    }
                    (true, s.night_light.visible)
                }
                "lockscreen" => {
                    match op {
                        "show" => s.lockscreen.lock(),
                        "hide" => s.lockscreen.unlock(),
                        "toggle" => {
                            if s.lockscreen.locked {
                                s.lockscreen.unlock();
                            } else {
                                s.lockscreen.lock();
                            }
                        }
                        _ => {}
                    }
                    (false, s.lockscreen.locked)
                }
                other => {
                    return Err(ErrorResponse::err(
                        id,
                        -32602,
                        format!("Unknown overlay: {other}"),
                    ));
                }
            };
            if matches!(op, "show" | "hide" | "toggle") {
                s.wake_compositor();
                drop(s);
                if is_popup {
                    observer.broadcast(TwmEvent::PopupChanged {
                        name: name.clone(),
                        visible: vis,
                    });
                } else {
                    observer.broadcast(TwmEvent::OverlayChanged {
                        name: name.clone(),
                        visible: vis,
                    });
                }
            }
            Ok(Response::ok(
                id,
                json!({"success": true, "name": name, "op": op, "visible": vis}),
            ))
        }

        method::WAIT_FOR => {
            let kind = req
                .params
                .get("kind")
                .and_then(|v| v.as_str())
                .unwrap_or("idle");
            let timeout_ms = req
                .params
                .get("timeout_ms")
                .and_then(|v| v.as_u64())
                .unwrap_or(5000);
            let deadline =
                std::time::Instant::now() + std::time::Duration::from_millis(timeout_ms);
            match kind {
                "event" => {
                    let target = req.params.get("name").and_then(|v| v.as_str()).unwrap_or("");
                    let sub = observer.subscribe();
                    loop {
                        let now = std::time::Instant::now();
                        if now >= deadline {
                            return Err(ErrorResponse::err(
                                id,
                                -32001,
                                format!("Timed out after {timeout_ms}ms waiting for event '{target}'"),
                            ));
                        }
                        let wait = (deadline - now).min(std::time::Duration::from_millis(50));
                        match sub.rx.recv_timeout(wait) {
                            Ok(ev) if target.is_empty() || ev.name() == target => {
                                return Ok(Response::ok(
                                    id,
                                    json!({
                                        "success": true,
                                        "event": ev.name(),
                                        "data": serde_json::to_value(&*ev).unwrap_or(json!(null)),
                                    }),
                                ));
                            }
                            Ok(_) | Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                                return Err(ErrorResponse::err(id, -32603, "Event hub disconnected"));
                            }
                        }
                    }
                }
                "window" => {
                    let app_id = req.params.get("app_id").and_then(|v| v.as_str());
                    let title = req.params.get("title").and_then(|v| v.as_str());
                    let wid = req
                        .params
                        .get("id")
                        .and_then(|v| v.as_u64())
                        .map(|v| v as u32);
                    let gone = req
                        .params
                        .get("gone")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false);
                    loop {
                        if let Ok(s) = state.lock() {
                            let found = s.windows.iter().find(|w| {
                                let ok_id = wid.is_none_or(|x| w.id == x);
                                let ok_app = app_id.is_none_or(|a| w.app_id.contains(a));
                                let ok_title = title.is_none_or(|t| w.title.contains(t));
                                ok_id && ok_app && ok_title
                            });
                            if gone && found.is_none() {
                                return Ok(Response::ok(id, json!({"success": true, "gone": true})));
                            }
                            if let Some(w) = found {
                                if !gone {
                                    return Ok(Response::ok(
                                        id,
                                        json!({"success": true, "window": w}),
                                    ));
                                }
                            }
                        }
                        if std::time::Instant::now() >= deadline {
                            return Err(ErrorResponse::err(
                                id,
                                -32001,
                                format!("Timed out after {timeout_ms}ms waiting for window"),
                            ));
                        }
                        std::thread::sleep(std::time::Duration::from_millis(10));
                    }
                }
                "overlay" => {
                    let target = req
                        .params
                        .get("name")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_ascii_lowercase();
                    let want = req
                        .params
                        .get("visible")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(true);
                    loop {
                        if let Ok(s) = state.lock() {
                            let vis_count = s
                                .windows
                                .iter()
                                .filter(|w| is_window_visible(w.tag, s.active_tags))
                                .count();
                            let cur = match target.as_str() {
                                "spotlight" => Some(s.spotlight.visible),
                                "dock" => Some(s.dock.is_visible(vis_count)),
                                "wordle" => Some(s.wordle.visible),
                                "mpris_card" | "mpris" => Some(s.mpris_card.visible),
                                "type_sprint" | "sprint" => Some(s.type_sprint.visible),
                                "scratch_board" | "notes" | "sketch" => Some(s.scratch_board.visible),
                                "radial_menu" | "radial-menu" => Some(s.radial_menu.visible),
                                "osk" => Some(s.osk.visible),
                                "sysmenu" => Some(s.sysmenu.visible),
                                "clipboard" => Some(s.clipboard.visible),
                                "emoji" => Some(s.emoji.visible),
                                "volume_popup" | "volume" => Some(s.volume_popup.visible),
                                "brightness_popup" | "brightness" => Some(s.brightness_popup.visible),
                                "battery_popup" | "battery" => Some(s.battery_popup.visible),
                                "clock_popup" | "clock" => Some(s.clock_popup.visible),
                                "network_popup" | "network" => Some(s.network_popup.visible),
                                "bt_popup" | "bt" | "bluetooth" => Some(s.bt_popup.visible),
                                "sysmon" => Some(s.sysmon.visible),
                                "night_light" | "night-light" => Some(s.night_light.visible),
                                "lockscreen" => Some(s.lockscreen.locked),
                                _ => None,
                            };
                            match cur {
                                Some(v) if v == want => {
                                    return Ok(Response::ok(
                                        id,
                                        json!({"success": true, "name": target, "visible": v}),
                                    ));
                                }
                                None => {
                                    return Err(ErrorResponse::err(
                                        id,
                                        -32602,
                                        format!("Unknown overlay: {target}"),
                                    ));
                                }
                                _ => {}
                            }
                        }
                        if std::time::Instant::now() >= deadline {
                            return Err(ErrorResponse::err(
                                id,
                                -32001,
                                format!("Timed out after {timeout_ms}ms waiting for overlay '{target}' visible={want}"),
                            ));
                        }
                        std::thread::sleep(std::time::Duration::from_millis(10));
                    }
                }
                "idle" => loop {
                    if let Ok(s) = state.lock() {
                        if !s.is_animating(std::time::Instant::now()) && !s.pending_configures {
                            return Ok(Response::ok(id, json!({"success": true, "idle": true})));
                        }
                    }
                    if std::time::Instant::now() >= deadline {
                        return Err(ErrorResponse::err(
                            id,
                            -32001,
                            format!("Timed out after {timeout_ms}ms waiting for idle"),
                        ));
                    }
                    std::thread::sleep(std::time::Duration::from_millis(10));
                },
                other => Err(ErrorResponse::err(
                    id,
                    -32602,
                    format!("Unknown wait_for kind: {other}"),
                )),
            }
        }

        method::SPAWN => {
            let args: Vec<String> = if let Some(arr) = req.params.get("cmd").and_then(|v| v.as_array())
            {
                arr.iter()
                    .filter_map(|v| v.as_str().map(String::from))
                    .collect()
            } else if let Some(s) = req.params.get("cmd").and_then(|v| v.as_str()) {
                vec!["sh".to_string(), "-c".to_string(), s.to_string()]
            } else {
                return Err(ErrorResponse::err(id, -32602, "Missing parameter 'cmd'"));
            };
            if args.is_empty() {
                return Err(ErrorResponse::err(id, -32602, "Empty command"));
            }
            if let Some(tag) = req.params.get("tag").and_then(|v| v.as_u64()) {
                if let Ok(mut s) = state.lock() {
                    let prev = s.active_tags;
                    let next = tag_to_mask(tag as u32);
                    s.active_tags = next;
                    drop(s);
                    observer.broadcast(TwmEvent::TagChanged {
                        previous: prev,
                        current: next,
                    });
                }
            }
            let mut cmd = std::process::Command::new(&args[0]);
            cmd.args(&args[1..])
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null());
            match cmd.spawn() {
                Ok(child) => Ok(Response::ok(
                    id,
                    json!({"success": true, "pid": child.id(), "cmd": args}),
                )),
                Err(e) => Err(ErrorResponse::err(
                    id,
                    -32603,
                    format!("Failed to spawn '{}': {e}", args[0]),
                )),
            }
        }

        unknown => Err(ErrorResponse::err(
            id,
            -32601,
            format!("Method not found: {unknown}"),
        )),
    }
}

fn set_game_mode(
    active: bool,
    reason: &str,
    state: &Arc<Mutex<ShellState>>,
    observer: &Arc<ObserverHub>,
    id: serde_json::Value,
) -> std::result::Result<Response, ErrorResponse> {
    let mut s = state
        .lock()
        .map_err(|_| ErrorResponse::err(id.clone(), -32603, "state lock poisoned"))?;
    s.game_candidate = if active {
        Some(reason.to_owned())
    } else {
        None
    };
    s.game_candidate_since = None;
    if active {
        s.power_mode = "game".into();
        s.direct_scanout = true;
        s.paused_pids = crate::power::pause_clients(&s.background_pids.clone());
    } else {
        s.power_mode = "desktop".into();
        s.direct_scanout = false;
        crate::power::resume_clients(&s.paused_pids);
        s.paused_pids.clear();
    }
    drop(s);
    observer.broadcast(TwmEvent::GameModeChanged {
        active,
        reason: reason.to_owned(),
        scanout: if active { "direct_kms" } else { "composited" }.into(),
        direct_scanout: active,
    });
    Ok(Response::ok(
        id,
        json!({"success": true, "active": active, "direct_scanout": active}),
    ))
}

fn handle_dispatch(
    params: serde_json::Value,
    state: &Arc<Mutex<ShellState>>,
    observer: &Arc<ObserverHub>,
) -> std::result::Result<serde_json::Value, String> {
    let action = params.get("action").and_then(|v| v.as_str()).unwrap_or("");
    let mut s = state
        .lock()
        .map_err(|e| format!("State lock poisoned: {e}"))?;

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
                    let curr_idx = visible
                        .iter()
                        .position(|&id| id == s.focused_id)
                        .unwrap_or(0);
                    let next_id = visible[(curr_idx + 1) % visible.len()];
                    update_focus(&mut s, observer, Some(next_id));
                }
                "prev" => {
                    let curr_idx = visible
                        .iter()
                        .position(|&id| id == s.focused_id)
                        .unwrap_or(0);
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
                .or_else(|| {
                    if s.focused_id != 0 {
                        Some(s.focused_id)
                    } else {
                        None
                    }
                });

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
                .or_else(|| {
                    if s.focused_id != 0 {
                        Some(s.focused_id)
                    } else {
                        None
                    }
                });

            if let Some(id) = target_id {
                if let Some(w) = s.windows.iter_mut().find(|w| w.id == id) {
                    w.floating = !w.floating;
                }
                recompute_current_layout(&mut s);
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
                .or_else(|| {
                    if s.focused_id != 0 {
                        Some(s.focused_id)
                    } else {
                        None
                    }
                });

            if let Some(id) = target_id {
                if let Some(w) = s.windows.iter_mut().find(|w| w.id == id) {
                    w.fullscreen = !w.fullscreen;
                }
                recompute_current_layout(&mut s);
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
                .or_else(|| {
                    if s.focused_id != 0 {
                        Some(s.focused_id)
                    } else {
                        None
                    }
                });

            if let Some(id) = target_id {
                if let Some(pos) = s.windows.iter().position(|w| w.id == id) {
                    let win = s.windows.remove(pos);
                    s.windows.insert(0, win);
                }
                update_focus(&mut s, observer, Some(id));
                recompute_current_layout(&mut s);
                Ok(json!({"success": true, "master_id": id}))
            } else {
                Ok(json!({"success": false, "reason": "No window found"}))
            }
        }

        "set_layout" => {
            let layout_str = params
                .get("layout")
                .and_then(|v| v.as_str())
                .unwrap_or("tile");
            let kind: LayoutKind = layout_str.parse()?;
            s.layout = kind.name().to_string();
            recompute_current_layout(&mut s);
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
                    recompute_current_layout(&mut s);
                    Ok(
                        json!({"success": true, "active_tags": s.active_tags, "active_tag": tag_num}),
                    )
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
                        recompute_current_layout(&mut s);
                    }
                    Ok(json!({"success": true, "active_tags": s.active_tags}))
                }
                "move_window" => {
                    let target_id = params
                        .get("id")
                        .and_then(|v| v.as_u64())
                        .map(|v| v as u32)
                        .or_else(|| {
                            if s.focused_id != 0 {
                                Some(s.focused_id)
                            } else {
                                None
                            }
                        });

                    let tag_num = params.get("tag").and_then(|v| v.as_u64()).unwrap_or(1) as u32;
                    let new_tag_mask = tag_to_mask(tag_num);

                    if let Some(id) = target_id {
                        if let Some(w) = s.windows.iter_mut().find(|w| w.id == id) {
                            w.tag = new_tag_mask;
                        }
                        if s.focused_id == id && !is_window_visible(new_tag_mask, s.active_tags) {
                            update_focus(&mut s, observer, None);
                        }
                        recompute_current_layout(&mut s);
                        Ok(json!({"success": true, "id": id, "tag": tag_num}))
                    } else {
                        Ok(json!({"success": false, "reason": "No window found"}))
                    }
                }
                unknown => Err(format!("Unknown tag op: '{unknown}'")),
            }
        }

        "toggle_tablet_confinement" => {
            s.tablet_confined = !s.tablet_confined;
            observer.broadcast(TwmEvent::TabletConfinementChanged {
                confined: s.tablet_confined,
            });
            info!("Tablet confinement toggled: {}", s.tablet_confined);
            Ok(json!({"success": true, "tablet_confined": s.tablet_confined}))
        }

        "set_geometry" => {
            let target_id = params
                .get("id")
                .and_then(|v| v.as_u64())
                .map(|v| v as u32)
                .or_else(|| {
                    if s.focused_id != 0 {
                        Some(s.focused_id)
                    } else {
                        None
                    }
                });

            let geom = params.get("geometry").and_then(|v| v.as_array());
            if let (Some(id), Some(g_arr)) = (target_id, geom) {
                if g_arr.len() == 4 {
                    let w_dim = g_arr[2].as_i64().unwrap_or(0) as i32;
                    let h_dim = g_arr[3].as_i64().unwrap_or(0) as i32;
                    if w_dim <= 0 || h_dim <= 0 {
                        return Err("Geometry width and height must be positive".to_string());
                    }
                    let g = [
                        g_arr[0].as_i64().unwrap_or(0) as i32,
                        g_arr[1].as_i64().unwrap_or(0) as i32,
                        w_dim,
                        h_dim,
                    ];
                    if let Some(w) = s.windows.iter_mut().find(|w| w.id == id) {
                        w.geometry = g;
                        w.floating_geometry = Some(g);
                        w.floating = true;
                        s.pending_configures = true;
                        return Ok(json!({"success": true, "id": id, "geometry": g}));
                    } else {
                        return Err(format!("Window #{id} not found"));
                    }
                }
            }
            Err("Missing id or geometry [x, y, w, h]".to_string())
        }

        "scratchpad_move" => {
            let focused_id = s.focused_id;
            if let Some(w) = s.windows.iter_mut().find(|w| w.id == focused_id) {
                w.scratchpad = !w.scratchpad;
                if w.scratchpad {
                    w.floating = true;
                }
                let moved = w.scratchpad;
                let wid = w.id;
                update_focus(&mut s, observer, None);
                recompute_current_layout(&mut s);
                Ok(json!({"success": true, "id": wid, "scratchpad": moved}))
            } else {
                Ok(json!({"success": false, "reason": "No focused window"}))
            }
        }

        "scratchpad_toggle" => {
            let active_tags = s.active_tags.max(1);
            if let Some(w) = s.windows.iter_mut().find(|w| w.scratchpad) {
                let wid = w.id;
                w.scratchpad = false;
                w.tag = active_tags;
                w.floating = true;
                s.scratchpad_active = Some(wid);
                update_focus(&mut s, observer, Some(wid));
                recompute_current_layout(&mut s);
                Ok(json!({"success": true, "id": wid, "visible": true}))
            } else if let Some(active_id) = s.scratchpad_active {
                if let Some(w) = s.windows.iter_mut().find(|w| w.id == active_id && !w.scratchpad) {
                    let wid = w.id;
                    w.scratchpad = true;
                    s.scratchpad_active = None;
                    s.scratchpad_visited.clear();
                    update_focus(&mut s, observer, None);
                    recompute_current_layout(&mut s);
                    Ok(json!({"success": true, "id": wid, "visible": false}))
                } else {
                    s.scratchpad_active = None;
                    Ok(json!({"success": false, "reason": "No scratchpad windows"}))
                }
            } else {
                Ok(json!({"success": false, "reason": "No scratchpad windows"}))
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
