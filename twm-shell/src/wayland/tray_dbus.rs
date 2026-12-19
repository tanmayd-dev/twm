//! Native D-Bus `org.kde.StatusNotifierWatcher` system tray host over `$DBUS_SESSION_BUS_ADDRESS`.

use super::dbus_wire::{
    align_buf, build_error, build_method_call, build_method_return, connect_and_hello,
    read_message, read_method_reply, session_bus_path, write_array, write_string, Cursor,
    DbusMessage, DBUS_TYPE_METHOD_CALL, DBUS_TYPE_METHOD_RETURN,
};
use crate::ShellState;
use log::{info, warn};
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TrayItem {
    pub service: String,
    pub path: String,
    pub label: String,
}

pub(super) fn spawn_tray_watcher(shell_state: Arc<Mutex<ShellState>>) {
    if session_bus_path().is_none() {
        warn!("twm StatusNotifierWatcher D-Bus disabled: DBUS_SESSION_BUS_ADDRESS not set");
        return;
    }
    std::thread::Builder::new()
        .name("twm-tray-dbus".to_string())
        .spawn(move || {
            let mut backoff_secs = 4u64;
            for attempt in 1..=5 {
                if let Err(err) = run_tray_loop(&shell_state) {
                    warn!("twm StatusNotifierWatcher D-Bus loop exited (attempt {attempt}/5): {err:#}");
                    if attempt == 5 {
                        return;
                    }
                    std::thread::sleep(Duration::from_secs(backoff_secs));
                    backoff_secs = (backoff_secs * 2).min(32);
                }
            }
        })
        .ok();
}

/// Activate a tray item on click:
/// - Left click (`0x110`): `Activate(x, y)` (or `ContextMenu` if `ItemIsMenu`), with fallback.
/// - Right click (`0x111`): `ContextMenu(x, y)`, falling back to `Activate` / `SecondaryActivate`.
/// - Middle click (`0x112`): `SecondaryActivate(x, y)`, falling back to `Activate` / `ContextMenu`.
pub fn activate_tray_item_async(
    service: String,
    path: String,
    x: i32,
    y: i32,
    button_code: u32,
) {
    std::thread::spawn(move || {
        let Some(addr) = session_bus_path() else {
            return;
        };
        let Ok((mut stream, mut serial)) = connect_and_hello(&addr) else {
            return;
        };

        let methods: [&str; 3] = match button_code {
            0x111 => ["ContextMenu", "Activate", "SecondaryActivate"],
            0x112 => ["SecondaryActivate", "Activate", "ContextMenu"],
            _ => {
                let is_menu =
                    query_sni_bool_prop(&mut stream, &mut serial, &service, &path, "ItemIsMenu")
                        .unwrap_or(false);
                if is_menu {
                    ["ContextMenu", "Activate", "SecondaryActivate"]
                } else {
                    ["Activate", "ContextMenu", "SecondaryActivate"]
                }
            }
        };

        for method in methods {
            if call_sni_xy(&mut stream, &mut serial, &service, &path, method, x, y).is_ok() {
                break;
            }
        }
    });
}

fn call_sni_xy(
    stream: &mut std::os::unix::net::UnixStream,
    serial: &mut u32,
    service: &str,
    path: &str,
    method: &str,
    x: i32,
    y: i32,
) -> anyhow::Result<()> {
    let call_serial = *serial;
    *serial += 1;
    let mut body = Vec::new();
    body.extend_from_slice(&x.to_le_bytes());
    body.extend_from_slice(&y.to_le_bytes());
    let msg = build_method_call(
        call_serial,
        service,
        path,
        "org.kde.StatusNotifierItem",
        method,
        "ii",
        &body,
    );
    stream.write_all(&msg)?;
    let reply = read_method_reply(stream, call_serial)?;
    if reply.msg_type == DBUS_TYPE_METHOD_RETURN {
        Ok(())
    } else {
        anyhow::bail!("SNI {method} returned error")
    }
}

fn query_sni_string_prop(
    stream: &mut std::os::unix::net::UnixStream,
    serial: &mut u32,
    service: &str,
    path: &str,
    prop: &str,
) -> Option<String> {
    let call_serial = *serial;
    *serial += 1;
    let mut body = Vec::new();
    write_string(&mut body, "org.kde.StatusNotifierItem");
    write_string(&mut body, prop);
    let msg = build_method_call(
        call_serial,
        service,
        path,
        "org.freedesktop.DBus.Properties",
        "Get",
        "ss",
        &body,
    );
    stream.write_all(&msg).ok()?;
    let reply = read_method_reply(stream, call_serial).ok()?;
    if reply.msg_type != DBUS_TYPE_METHOD_RETURN || reply.body.len() < 4 {
        return None;
    }
    let sig_len = reply.body[0] as usize;
    let val_start = align_up_local(1 + sig_len + 1, 4);
    if val_start >= reply.body.len() {
        return None;
    }
    let mut cur = Cursor::new(&reply.body[val_start..], reply.le);
    cur.read_string().filter(|s| !s.trim().is_empty())
}

fn query_sni_bool_prop(
    stream: &mut std::os::unix::net::UnixStream,
    serial: &mut u32,
    service: &str,
    path: &str,
    prop: &str,
) -> Option<bool> {
    let call_serial = *serial;
    *serial += 1;
    let mut body = Vec::new();
    write_string(&mut body, "org.kde.StatusNotifierItem");
    write_string(&mut body, prop);
    let msg = build_method_call(
        call_serial,
        service,
        path,
        "org.freedesktop.DBus.Properties",
        "Get",
        "ss",
        &body,
    );
    stream.write_all(&msg).ok()?;
    let reply = read_method_reply(stream, call_serial).ok()?;
    if reply.msg_type != DBUS_TYPE_METHOD_RETURN || reply.body.len() < 8 {
        return None;
    }
    let sig_len = reply.body[0] as usize;
    let val_start = align_up_local(1 + sig_len + 1, 4);
    if val_start + 4 > reply.body.len() {
        return None;
    }
    let mut cur = Cursor::new(&reply.body[val_start..], reply.le);
    cur.read_u32().map(|v| v != 0)
}

fn align_up_local(pos: usize, align: usize) -> usize {
    (pos + align - 1) & !(align - 1)
}

fn query_connection_pid(
    stream: &mut std::os::unix::net::UnixStream,
    serial: &mut u32,
    service: &str,
) -> Option<u32> {
    let call_serial = *serial;
    *serial += 1;
    let mut body = Vec::new();
    write_string(&mut body, service);
    let msg = build_method_call(
        call_serial,
        "org.freedesktop.DBus",
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        "GetConnectionUnixProcessID",
        "s",
        &body,
    );
    stream.write_all(&msg).ok()?;
    let reply = read_method_reply(stream, call_serial).ok()?;
    if reply.msg_type != DBUS_TYPE_METHOD_RETURN || reply.body.len() < 4 {
        return None;
    }
    let mut cur = Cursor::new(&reply.body, reply.le);
    cur.read_u32()
}

fn proc_name_for_pid(pid: u32) -> Option<String> {
    if let Ok(comm) = std::fs::read_to_string(format!("/proc/{pid}/comm")) {
        let trimmed = comm.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    if let Ok(cmdline) = std::fs::read(format!("/proc/{pid}/cmdline")) {
        let first = cmdline.split(|&b| b == 0).next().unwrap_or(&[]);
        let s = String::from_utf8_lossy(first);
        let base = s.rsplit('/').next().unwrap_or("").trim();
        if !base.is_empty() {
            return Some(base.to_string());
        }
    }
    None
}

fn is_generic_sni_name(raw: &str) -> bool {
    let t = raw.trim();
    if t.is_empty() || t.starts_with(':') || t.chars().all(|c| c.is_ascii_digit()) {
        return true;
    }
    let lower = t.to_ascii_lowercase();
    lower == "statusnotifieritem"
        || lower.starts_with("org.kde.statusnotifieritem")
        || lower == "statusnotifier"
        || lower == "tray"
        || lower == "menu"
}

fn format_tray_label(raw: &str) -> String {
    let mut s = raw.trim();
    for prefix in [
        "org.kde.",
        "org.gnome.",
        "org.freedesktop.",
        "com.",
        "io.",
        "net.",
    ] {
        if let Some(rest) = s.strip_prefix(prefix) {
            s = rest;
        }
    }
    if let Some(last) = s.rsplit('.').next() {
        if !last.is_empty() && !last.chars().all(|c| c.is_ascii_digit()) {
            s = last;
        }
    }
    for suffix in ["-applet", "_applet", "-tray", "_tray", ".exe"] {
        if let Some(rest) = s.strip_suffix(suffix) {
            if !rest.is_empty() {
                s = rest;
            }
        }
    }
    let cleaned: String = s
        .chars()
        .map(|c| if c == '-' || c == '_' { ' ' } else { c })
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return "Tray".to_string();
    }
    let mut chars = trimmed.chars();
    match chars.next() {
        Some(first) if first.is_ascii_lowercase() => {
            let mut out = String::new();
            out.push(first.to_ascii_uppercase());
            out.extend(chars.take(15));
            out
        }
        _ => trimmed.chars().take(16).collect(),
    }
}

fn initial_tray_label(service: &str, path: &str) -> String {
    if !is_generic_sni_name(service) {
        return format_tray_label(service);
    }
    for seg in path.split('/').rev() {
        if !is_generic_sni_name(seg) {
            return format_tray_label(seg);
        }
    }
    "Tray".to_string()
}

fn resolve_tray_label_async(
    service: String,
    path: String,
    shell_state: Arc<Mutex<ShellState>>,
) {
    std::thread::spawn(move || {
        let Some(addr) = session_bus_path() else {
            return;
        };
        let Ok((mut stream, mut serial)) = connect_and_hello(&addr) else {
            return;
        };
        let mut candidates = Vec::new();
        if let Some(v) = query_sni_string_prop(&mut stream, &mut serial, &service, &path, "Title") {
            candidates.push(v);
        }
        if let Some(v) = query_sni_string_prop(&mut stream, &mut serial, &service, &path, "Id") {
            candidates.push(v);
        }
        if let Some(v) = query_sni_string_prop(&mut stream, &mut serial, &service, &path, "IconName") {
            candidates.push(v);
        }
        let resolved = candidates
            .into_iter()
            .find(|c| !is_generic_sni_name(c))
            .or_else(|| {
                query_connection_pid(&mut stream, &mut serial, &service)
                    .and_then(proc_name_for_pid)
                    .filter(|c| !is_generic_sni_name(c))
            });
        if let Some(raw_label) = resolved {
            let clean = format_tray_label(&raw_label);
            if !clean.is_empty() {
                if let Ok(mut s) = shell_state.lock() {
                    if let Some(item) = s
                        .bar
                        .tray_items
                        .iter_mut()
                        .find(|t| t.service == service && t.path == path)
                    {
                        item.label = clean;
                        s.wake_compositor();
                    }
                }
            }
        }
    });
}

fn run_tray_loop(shell_state: &Arc<Mutex<ShellState>>) -> anyhow::Result<()> {
    let Some(addr) = session_bus_path() else {
        anyhow::bail!("DBUS_SESSION_BUS_ADDRESS not set");
    };
    let (mut stream, mut serial) = connect_and_hello(&addr)?;

    let req_serial = serial;
    serial += 1;
    let mut req_body = Vec::new();
    write_string(&mut req_body, "org.kde.StatusNotifierWatcher");
    align_buf(&mut req_body, 4);
    req_body.extend_from_slice(&4u32.to_le_bytes());
    let req_msg = build_method_call(
        req_serial,
        "org.freedesktop.DBus",
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        "RequestName",
        "su",
        &req_body,
    );
    stream.write_all(&req_msg)?;
    let _ = read_method_reply(&mut stream, req_serial)?;
    info!("twm StatusNotifierWatcher D-Bus service registered");

    loop {
        let msg = read_message(&mut stream)?;
        if msg.msg_type != DBUS_TYPE_METHOD_CALL {
            continue;
        }
        let reply = handle_call(&msg, &mut serial, shell_state);
        stream.write_all(&reply)?;
    }
}

fn handle_call(
    msg: &DbusMessage,
    serial: &mut u32,
    shell_state: &Arc<Mutex<ShellState>>,
) -> Vec<u8> {
    let reply_serial = *serial;
    *serial += 1;
    let iface = msg.interface.as_deref().unwrap_or("");
    let member = msg.member.as_deref().unwrap_or("");
    let sender = msg.sender.as_deref().unwrap_or("");

    match (iface, member) {
        ("org.kde.StatusNotifierWatcher", "RegisterStatusNotifierItem") => {
            let mut cur = Cursor::new(&msg.body, msg.le);
            let arg = cur.read_string().unwrap_or_default();
            let (service, path) = if arg.starts_with('/') {
                (sender.to_string(), arg)
            } else {
                (arg, "/StatusNotifierItem".to_string())
            };
            if !service.is_empty() {
                let fallback_label = initial_tray_label(&service, &path);
                let mut added = false;
                if let Ok(mut s) = shell_state.lock() {
                    if !s
                        .bar
                        .tray_items
                        .iter()
                        .any(|t| t.service == service && t.path == path)
                    {
                        s.bar.tray_items.push(TrayItem {
                            service: service.clone(),
                            path: path.clone(),
                            label: fallback_label,
                        });
                        let cnt = s.bar.tray_items.len();
                        let [ow, oh] = s.output_size;
                        s.dock.reposition_for_tray(cnt, ow, oh);
                        s.wake_compositor();
                        added = true;
                    }
                }
                if added {
                    resolve_tray_label_async(service, path, Arc::clone(shell_state));
                }
            }
            build_method_return(reply_serial, msg.serial, Some(sender), "", &[])
        }
        ("org.kde.StatusNotifierWatcher", "RegisterStatusNotifierHost") => {
            build_method_return(reply_serial, msg.serial, Some(sender), "", &[])
        }
        ("org.freedesktop.DBus.Properties", "Get") => {
            let mut cur = Cursor::new(&msg.body, msg.le);
            let _prop_iface = cur.read_string().unwrap_or_default();
            let prop_name = cur.read_string().unwrap_or_default();
            let mut body = Vec::new();
            match prop_name.as_str() {
                "IsStatusNotifierHostRegistered" => {
                    body.push(1);
                    body.push(b'b');
                    body.push(0);
                    align_buf(&mut body, 4);
                    body.extend_from_slice(&1u32.to_le_bytes());
                }
                "ProtocolVersion" => {
                    body.push(1);
                    body.push(b'i');
                    body.push(0);
                    align_buf(&mut body, 4);
                    body.extend_from_slice(&0i32.to_le_bytes());
                }
                "RegisteredStatusNotifierItems" => {
                    body.push(2);
                    body.extend_from_slice(b"as\0");
                    let items: Vec<String> = shell_state
                        .lock()
                        .map(|s| {
                            s.bar
                                .tray_items
                                .iter()
                                .map(|t| format!("{}{}", t.service, t.path))
                                .collect()
                        })
                        .unwrap_or_default();
                    let mut arr = Vec::new();
                    for it in items {
                        write_string(&mut arr, &it);
                    }
                    write_array(&mut body, 4, &arr);
                }
                _ => {
                    return build_error(
                        reply_serial,
                        msg.serial,
                        Some(sender),
                        "org.freedesktop.DBus.Error.UnknownProperty",
                        "Unknown property",
                    );
                }
            }
            build_method_return(reply_serial, msg.serial, Some(sender), "v", &body)
        }
        ("org.freedesktop.DBus.Introspectable", "Introspect") => {
            let xml = r#"<!DOCTYPE node PUBLIC "-//freedesktop//DTD D-BUS Object Introspection 1.0//EN" "http://www.freedesktop.org/standards/dbus/1.0/introspect.dtd">
<node>
  <interface name="org.kde.StatusNotifierWatcher">
    <method name="RegisterStatusNotifierItem"><arg type="s" name="service" direction="in"/></method>
    <method name="RegisterStatusNotifierHost"><arg type="s" name="service" direction="in"/></method>
    <property name="RegisteredStatusNotifierItems" type="as" access="read"/>
    <property name="IsStatusNotifierHostRegistered" type="b" access="read"/>
    <property name="ProtocolVersion" type="i" access="read"/>
  </interface>
</node>"#;
            let mut body = Vec::new();
            write_string(&mut body, xml);
            build_method_return(reply_serial, msg.serial, Some(sender), "s", &body)
        }
        _ => build_error(
            reply_serial,
            msg.serial,
            Some(sender),
            "org.freedesktop.DBus.Error.UnknownMethod",
            "Unknown method",
        ),
    }
}
