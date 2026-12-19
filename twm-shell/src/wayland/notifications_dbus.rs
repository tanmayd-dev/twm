//! Zero-dependency D-Bus `org.freedesktop.Notifications` server over `$DBUS_SESSION_BUS_ADDRESS`.

use super::dbus_wire::{
    align_buf, align_up, build_error, build_method_call, build_method_return, connect_and_hello,
    read_message, read_method_reply, read_u32, write_array, write_string, Cursor, DbusMessage,
    DBUS_TYPE_METHOD_CALL,
};
use crate::ui::notifications::NotificationUrgency;
use crate::ShellState;
use log::{info, warn};
use std::io::Write;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

struct NotifyWake {
    lock: Mutex<u64>,
    cvar: Condvar,
}

impl NotifyWake {
    fn new() -> Self {
        Self {
            lock: Mutex::new(0),
            cvar: Condvar::new(),
        }
    }

    fn signal(&self) {
        if let Ok(mut seq) = self.lock.lock() {
            *seq = seq.wrapping_add(1);
            self.cvar.notify_one();
        }
    }
}

pub(super) fn spawn_notification_daemon(shell_state: Arc<Mutex<ShellState>>) {
    if parse_unix_bus_path().is_none() {
        warn!("twm notification D-Bus disabled: DBUS_SESSION_BUS_ADDRESS has no unix:path=...");
        return;
    }
    let wake = Arc::new(NotifyWake::new());
    let exp_wake = Arc::clone(&wake);
    let exp_shell = Arc::clone(&shell_state);
    std::thread::Builder::new()
        .name("twm-notify-expire".to_string())
        .spawn(move || loop {
            let (next_deadline, observed_seq) = {
                let seq = exp_wake.lock.lock().map(|g| *g).unwrap_or(0);
                let deadline = if let Ok(mut shell) = exp_shell.lock() {
                    let now = Instant::now();
                    if shell.notifications.prune_expired(now) {
                        shell.wake_compositor();
                    }
                    shell
                        .notifications
                        .items
                        .iter()
                        .filter_map(|n| n.expires_at)
                        .min()
                } else {
                    None
                };
                (deadline, seq)
            };
            let Ok(guard) = exp_wake.lock.lock() else {
                return;
            };
            if *guard != observed_seq {
                continue;
            }
            match next_deadline {
                Some(deadline) => {
                    let wait = deadline.saturating_duration_since(Instant::now());
                    if !wait.is_zero() {
                        let _ = exp_wake.cvar.wait_timeout(guard, wait);
                    }
                }
                None => {
                    drop(exp_wake.cvar.wait(guard));
                }
            }
        })
        .ok();

    std::thread::Builder::new()
        .name("twm-notify-dbus".to_string())
        .spawn(move || {
            let mut backoff_secs = 3u64;
            for attempt in 1..=5 {
                if let Err(err) = run_dbus_loop(&shell_state, &wake) {
                    warn!("twm notification D-Bus loop exited (attempt {attempt}/5): {err:#}");
                    if attempt == 5 {
                        return;
                    }
                    std::thread::sleep(Duration::from_secs(backoff_secs));
                    backoff_secs = (backoff_secs * 2).min(30);
                }
            }
        })
        .ok();
}

fn parse_unix_bus_path() -> Option<String> {
    let addr = std::env::var("DBUS_SESSION_BUS_ADDRESS").ok()?;
    for part in addr.split(';') {
        if let Some(rest) = part.strip_prefix("unix:") {
            for kv in rest.split(',') {
                if let Some(path) = kv.strip_prefix("path=") {
                    return Some(percent_decode(path));
                }
            }
        }
    }
    None
}

fn percent_decode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(b) = u8::from_str_radix(hex, 16) {
                    out.push(b as char);
                    i += 3;
                    continue;
                }
            }
        }
        out.push(bytes[i] as char);
        i += 1;
    }
    out
}

fn run_dbus_loop(
    shell_state: &Arc<Mutex<ShellState>>,
    wake: &NotifyWake,
) -> anyhow::Result<()> {
    let Some(bus_path) = parse_unix_bus_path() else {
        anyhow::bail!("DBUS_SESSION_BUS_ADDRESS has no unix:path=...");
    };
    let (mut stream, mut serial) = connect_and_hello(&bus_path)?;

    // RequestName("org.freedesktop.Notifications", DBUS_NAME_FLAG_DO_NOT_QUEUE = 4)
    let mut req_body = Vec::new();
    write_string(&mut req_body, "org.freedesktop.Notifications");
    align_buf(&mut req_body, 4);
    req_body.extend_from_slice(&4u32.to_le_bytes());
    let req_serial = serial;
    let req_msg = build_method_call(
        serial,
        "org.freedesktop.DBus",
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        "RequestName",
        "su",
        &req_body,
    );
    serial += 1;
    stream.write_all(&req_msg)?;
    stream.flush()?;

    let reply = read_method_reply(&mut stream, req_serial)?;
    if reply.body.len() >= 4 {
        let code = read_u32(&reply.body, 0, reply.le);
        if code != 1 && code != 4 {
            anyhow::bail!("RequestName org.freedesktop.Notifications returned {code} (another daemon active?)");
        }
    }
    info!("twm built-in notification daemon registered org.freedesktop.Notifications");

    loop {
        let msg = read_message(&mut stream)?;
        if msg.msg_type != DBUS_TYPE_METHOD_CALL {
            continue;
        }
        let member = msg.member.as_deref().unwrap_or("");
        let iface = msg.interface.as_deref().unwrap_or("");
        let dest = msg.sender.as_deref();

        let response = match (iface, member) {
            ("org.freedesktop.Notifications", "GetCapabilities")
            | ("", "GetCapabilities") => {
                let mut body = Vec::new();
                let mut arr = Vec::new();
                write_string(&mut arr, "body");
                write_string(&mut arr, "body-markup");
                write_string(&mut arr, "persistence");
                write_array(&mut body, 4, &arr);
                Some(build_method_return(serial, msg.serial, dest, "as", &body))
            }
            ("org.freedesktop.Notifications", "GetServerInformation")
            | ("", "GetServerInformation") => {
                let mut body = Vec::new();
                write_string(&mut body, "twm-notify");
                write_string(&mut body, "twm");
                write_string(&mut body, "0.1.0");
                write_string(&mut body, "1.2");
                Some(build_method_return(serial, msg.serial, dest, "ssss", &body))
            }
            ("org.freedesktop.Notifications", "Notify") | ("", "Notify") => {
                let id = handle_notify(shell_state, &msg, wake);
                let mut body = Vec::new();
                body.extend_from_slice(&id.to_le_bytes());
                Some(build_method_return(serial, msg.serial, dest, "u", &body))
            }
            ("org.freedesktop.Notifications", "CloseNotification")
            | ("", "CloseNotification") => {
                if msg.body.len() >= 4 {
                    let id = read_u32(&msg.body, 0, msg.le);
                    if let Ok(mut shell) = shell_state.lock() {
                        if shell.notifications.close(id) {
                            shell.wake_compositor();
                        }
                    }
                }
                Some(build_method_return(serial, msg.serial, dest, "", &[]))
            }
            ("org.freedesktop.DBus.Peer", "Ping") => {
                Some(build_method_return(serial, msg.serial, dest, "", &[]))
            }
            ("org.freedesktop.DBus.Peer", "GetMachineId") => {
                let mut body = Vec::new();
                let mid = std::fs::read_to_string("/etc/machine-id")
                    .unwrap_or_else(|_| "00000000000000000000000000000000".to_string());
                write_string(&mut body, mid.trim());
                Some(build_method_return(serial, msg.serial, dest, "s", &body))
            }
            _ => Some(build_error(
                serial,
                msg.serial,
                dest,
                "org.freedesktop.DBus.Error.UnknownMethod",
                "Unknown method",
            )),
        };

        if let Some(bytes) = response {
            serial += 1;
            if (msg.flags & 1) == 0 {
                stream.write_all(&bytes)?;
                stream.flush()?;
            }
        }
    }
}

fn handle_notify(
    shell_state: &Arc<Mutex<ShellState>>,
    msg: &DbusMessage,
    wake: &NotifyWake,
) -> u32 {
    let mut cur = Cursor::new(&msg.body, msg.le);
    let app_name = cur.read_string().unwrap_or_default();
    let replaces_id = cur.read_u32().unwrap_or(0);
    let _app_icon = cur.read_string().unwrap_or_default();
    let summary = cur.read_string().unwrap_or_default();
    let body = cur.read_string().unwrap_or_default();
    let _actions = cur.read_string_array().unwrap_or_default();
    let urgency = read_hints_urgency(&mut cur).unwrap_or(NotificationUrgency::Normal);
    let expire_timeout = cur.read_i32().unwrap_or(-1);

    if let Ok(mut shell) = shell_state.lock() {
        let [ow, _] = shell.output_size;
        let id = shell.notifications.push(
            app_name,
            replaces_id,
            summary,
            body,
            urgency,
            expire_timeout,
            Instant::now(),
        );
        shell
            .notifications
            .layout(ow, crate::config::BAR_HEIGHT as i32);
        shell.wake_compositor();
        drop(shell);
        wake.signal();
        id
    } else {
        1
    }
}

fn read_hints_urgency(cur: &mut Cursor<'_>) -> Option<NotificationUrgency> {
    let byte_len = cur.read_u32()? as usize;
    cur.pos = align_up(cur.pos, 8);
    let end = (cur.pos + byte_len).min(cur.buf.len());
    let mut urgency = NotificationUrgency::Normal;
    while cur.pos < end {
        cur.pos = align_up(cur.pos, 8);
        if cur.pos >= end {
            break;
        }
        let key = match cur.read_string() {
            Some(k) => k,
            None => break,
        };
        if cur.pos >= end {
            break;
        }
        let sig_len = cur.buf[cur.pos] as usize;
        cur.pos += 1;
        if cur.pos + sig_len + 1 > end {
            break;
        }
        let sig = std::str::from_utf8(&cur.buf[cur.pos..cur.pos + sig_len])
            .unwrap_or("")
            .to_string();
        cur.pos += sig_len + 1;
        match sig.as_str() {
            "y" => {
                if cur.pos < end {
                    let v = cur.buf[cur.pos];
                    cur.pos += 1;
                    if key == "urgency" {
                        urgency = NotificationUrgency::from_u8(v);
                    }
                }
            }
            "b" | "u" | "i" => {
                if let Some(v) = cur.read_u32() {
                    if key == "urgency" {
                        urgency = NotificationUrgency::from_u8(v as u8);
                    }
                }
            }
            "s" | "o" => {
                let _ = cur.read_string();
            }
            _ => {
                cur.pos = end;
                break;
            }
        }
    }
    cur.pos = end;
    Some(urgency)
}
