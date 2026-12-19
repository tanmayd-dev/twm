//! Native Polkit Authentication Agent over system D-Bus (`/run/dbus/system_bus_socket`).

use super::dbus_wire::{
    align_buf, align_up, build_error, build_method_call, build_method_return, connect_and_hello,
    read_message, read_method_reply, write_array, write_string, Cursor, DbusMessage,
    DBUS_TYPE_METHOD_CALL,
};
use crate::ui::polkit::PolkitResponse;
use crate::ShellState;
use log::{info, warn};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

const AGENT_PATH: &str = "/org/twm/PolicyKit1/AuthenticationAgent";
const HELPER_SOCKET: &str = "/run/polkit/agent-helper.socket";
const HELPER_BIN: &str = "/usr/lib/polkit-1/polkit-agent-helper-1";

pub(super) fn spawn_polkit_agent(shell_state: Arc<Mutex<ShellState>>) {
    if current_session_id().is_none() {
        warn!("twm polkit agent disabled: no active logind session ID found");
        return;
    }
    std::thread::Builder::new()
        .name("twm-polkit-agent".to_string())
        .spawn(move || {
            let mut backoff_secs = 5u64;
            for attempt in 1..=5 {
                if let Err(err) = run_polkit_loop(&shell_state) {
                    warn!("twm polkit agent exited (attempt {attempt}/5): {err:#}");
                    if attempt == 5 {
                        return;
                    }
                    std::thread::sleep(Duration::from_secs(backoff_secs));
                    backoff_secs = (backoff_secs * 2).min(40);
                }
            }
        })
        .ok();
}

fn current_session_id() -> Option<String> {
    if let Ok(id) = std::env::var("XDG_SESSION_ID") {
        let trimmed = id.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    if let Ok(raw) = std::fs::read_to_string("/proc/self/sessionid") {
        let trimmed = raw.trim();
        if !trimmed.is_empty() && trimmed != "4294967295" {
            return Some(trimmed.to_string());
        }
    }
    None
}

fn current_username() -> String {
    std::env::var("USER")
        .ok()
        .filter(|u| !u.is_empty())
        .unwrap_or_else(|| "root".to_string())
}

fn run_polkit_loop(shell_state: &Arc<Mutex<ShellState>>) -> anyhow::Result<()> {
    let Some(session_id) = current_session_id() else {
        anyhow::bail!("No active logind session ID found for Polkit registration");
    };
    let (mut stream, start_serial) = connect_and_hello("/run/dbus/system_bus_socket")?;
    let serial = Arc::new(AtomicU32::new(start_serial));

    // RegisterAuthenticationAgent((sa{sv})ss)
    let mut reg_body = Vec::new();
    // Subject struct (sa{sv}) -> must be 8-byte aligned
    align_buf(&mut reg_body, 8);
    write_string(&mut reg_body, "unix-session");
    let mut subj_dict = Vec::new();
    align_buf(&mut subj_dict, 8);
    write_string(&mut subj_dict, "session-id");
    // Variant "s"
    subj_dict.push(1);
    subj_dict.push(b's');
    subj_dict.push(0);
    write_string(&mut subj_dict, &session_id);
    write_array(&mut reg_body, 8, &subj_dict);
    write_string(&mut reg_body, "en_US.UTF-8");
    write_string(&mut reg_body, AGENT_PATH);

    let reg_serial = serial.fetch_add(1, Ordering::Relaxed);
    let reg_msg = build_method_call(
        reg_serial,
        "org.freedesktop.PolicyKit1",
        "/org/freedesktop/PolicyKit1/Authority",
        "org.freedesktop.PolicyKit1.Authority",
        "RegisterAuthenticationAgent",
        "((sa{sv})ss)",
        &reg_body,
    );
    stream.write_all(&reg_msg)?;
    stream.flush()?;

    let _ = read_method_reply(&mut stream, reg_serial)?;
    info!("twm native Polkit agent registered for session {session_id}");

    let write_stream = Arc::new(Mutex::new(stream.try_clone()?));

    loop {
        let msg = read_message(&mut stream)?;
        if msg.msg_type != DBUS_TYPE_METHOD_CALL {
            continue;
        }
        let member = msg.member.as_deref().unwrap_or("");
        let iface = msg.interface.as_deref().unwrap_or("");
        let dest = msg.sender.clone();

        match (iface, member) {
            ("org.freedesktop.PolicyKit1.AuthenticationAgent", "BeginAuthentication")
            | ("", "BeginAuthentication") => {
                let shell_clone = Arc::clone(shell_state);
                let ws_clone = Arc::clone(&write_stream);
                let ser_clone = Arc::clone(&serial);
                std::thread::spawn(move || {
                    handle_begin_auth(shell_clone, ws_clone, ser_clone, msg);
                });
            }
            ("org.freedesktop.PolicyKit1.AuthenticationAgent", "CancelAuthentication")
            | ("", "CancelAuthentication") => {
                let mut cur = Cursor::new(&msg.body, msg.le);
                let cookie = cur.read_string().unwrap_or_default();
                if let Ok(mut shell) = shell_state.lock() {
                    if shell.polkit_prompt.visible && shell.polkit_prompt.cookie == cookie {
                        shell.polkit_prompt.cancel();
                        shell.wake_compositor();
                    }
                }
                if (msg.flags & 1) == 0 {
                    let s = serial.fetch_add(1, Ordering::Relaxed);
                    let reply = build_method_return(s, msg.serial, dest.as_deref(), "", &[]);
                    if let Ok(mut ws) = write_stream.lock() {
                        let _ = ws.write_all(&reply);
                        let _ = ws.flush();
                    }
                }
            }
            ("org.freedesktop.DBus.Peer", "Ping") => {
                if (msg.flags & 1) == 0 {
                    let s = serial.fetch_add(1, Ordering::Relaxed);
                    let reply = build_method_return(s, msg.serial, dest.as_deref(), "", &[]);
                    if let Ok(mut ws) = write_stream.lock() {
                        let _ = ws.write_all(&reply);
                        let _ = ws.flush();
                    }
                }
            }
            _ => {
                if (msg.flags & 1) == 0 {
                    let s = serial.fetch_add(1, Ordering::Relaxed);
                    let reply = build_error(
                        s,
                        msg.serial,
                        dest.as_deref(),
                        "org.freedesktop.DBus.Error.UnknownMethod",
                        "Unknown method",
                    );
                    if let Ok(mut ws) = write_stream.lock() {
                        let _ = ws.write_all(&reply);
                        let _ = ws.flush();
                    }
                }
            }
        }
    }
}

fn handle_begin_auth(
    shell_state: Arc<Mutex<ShellState>>,
    write_stream: Arc<Mutex<UnixStream>>,
    serial: Arc<AtomicU32>,
    msg: DbusMessage,
) {
    let mut cur = Cursor::new(&msg.body, msg.le);
    let action_id = cur.read_string().unwrap_or_default();
    let message = cur.read_string().unwrap_or_else(| | "Authentication is required".to_string());
    let _icon_name = cur.read_string().unwrap_or_default();
    let _ = cur.skip_dict_ss();
    let cookie = cur.read_string().unwrap_or_default();
    let username = current_username();

    let (tx, mut rx) = mpsc::channel();
    if let Ok(mut shell) = shell_state.lock() {
        let [ow, oh] = shell.output_size;
        shell.polkit_prompt.show(
            ow,
            oh,
            cookie.clone(),
            action_id,
            message,
            username.clone(),
            tx,
        );
        shell.wake_compositor();
    } else {
        return;
    }

    let mut succeeded = false;
    for attempt in 0..3 {
        let Ok(resp) = rx.recv() else {
            break;
        };
        match resp {
            PolkitResponse::Cancel => {
                break;
            }
            PolkitResponse::Submit(password) => {
                if verify_with_helper(&username, &cookie, &password) {
                    succeeded = true;
                    break;
                }
                if attempt < 2 {
                    let (new_tx, new_rx) = mpsc::channel();
                    rx = new_rx;
                    if let Ok(mut shell) = shell_state.lock() {
                        shell
                            .polkit_prompt
                            .retry_with_error("Authentication failed. Try again.".to_string(), new_tx);
                        shell.wake_compositor();
                    }
                }
            }
        }
    }

    if let Ok(mut shell) = shell_state.lock() {
        if shell.polkit_prompt.cookie == cookie {
            shell.polkit_prompt.hide();
            shell.wake_compositor();
        }
    }

    if (msg.flags & 1) == 0 {
        let s = serial.fetch_add(1, Ordering::Relaxed);
        let reply = if succeeded {
            build_method_return(s, msg.serial, msg.sender.as_deref(), "", &[])
        } else {
            build_error(
                s,
                msg.serial,
                msg.sender.as_deref(),
                "org.freedesktop.PolicyKit1.Error.Cancelled",
                "Authentication cancelled",
            )
        };
        if let Ok(mut ws) = write_stream.lock() {
            let _ = ws.write_all(&reply);
            let _ = ws.flush();
        }
    }
}

fn verify_with_helper(username: &str, cookie: &str, password: &str) -> bool {
    if let Ok(stream) = UnixStream::connect(HELPER_SOCKET) {
        return run_helper_io(stream.try_clone().unwrap(), stream, username, cookie, password, true);
    }
    if let Ok(mut child) = std::process::Command::new(HELPER_BIN)
        .arg(username)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
    {
        if let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) {
            let ok = run_helper_io(stdout, stdin, username, cookie, password, false);
            let _ = child.wait();
            return ok;
        }
        let _ = child.wait();
    }
    false
}

fn run_helper_io<R: std::io::Read, W: Write>(
    reader: R,
    mut writer: W,
    username: &str,
    cookie: &str,
    password: &str,
    send_username: bool,
) -> bool {
    if send_username && writeln!(writer, "{username}").is_err() {
        return false;
    }
    if writeln!(writer, "{cookie}").is_err() || writer.flush().is_err() {
        return false;
    }
    let mut buf = BufReader::new(reader);
    let mut line = String::new();
    let mut sent_pw = false;
    loop {
        line.clear();
        match buf.read_line(&mut line) {
            Ok(0) | Err(_) => return false,
            Ok(_) => {
                let trimmed = line.trim();
                if trimmed.starts_with("PAM_PROMPT_ECHO_OFF")
                    || trimmed.starts_with("PAM_PROMPT_ECHO_ON")
                {
                    if !sent_pw {
                        sent_pw = true;
                        if writeln!(writer, "{password}").is_err() || writer.flush().is_err() {
                            return false;
                        }
                    } else {
                        return false;
                    }
                } else if trimmed == "SUCCESS" {
                    return true;
                } else if trimmed == "FAILURE" {
                    return false;
                }
            }
        }
    }
}

#[allow(dead_code)]
fn _unused_align(_: usize) -> usize {
    align_up(0, 4)
}
