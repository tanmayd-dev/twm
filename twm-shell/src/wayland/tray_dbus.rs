//! Native D-Bus `org.kde.StatusNotifierWatcher` system tray host over `$DBUS_SESSION_BUS_ADDRESS`.

use super::dbus_wire::{
    align_buf, build_error, build_method_call, build_method_return, connect_and_hello,
    read_message, read_method_reply, session_bus_path, write_array, write_string, Cursor,
    DbusMessage, DBUS_TYPE_METHOD_CALL,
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
    std::thread::Builder::new()
        .name("twm-tray-dbus".to_string())
        .spawn(move || loop {
            if let Err(err) = run_tray_loop(&shell_state) {
                warn!("twm StatusNotifierWatcher D-Bus loop exited: {err:#}");
            }
            std::thread::sleep(Duration::from_secs(4));
        })
        .ok();
}

pub fn activate_tray_item_async(service: String, path: String, x: i32, y: i32) {
    std::thread::spawn(move || {
        let Some(addr) = session_bus_path() else {
            return;
        };
        let Ok((mut stream, serial)) = connect_and_hello(&addr) else {
            return;
        };
        let mut body = Vec::new();
        body.extend_from_slice(&x.to_le_bytes());
        body.extend_from_slice(&y.to_le_bytes());
        let msg = build_method_call(
            serial,
            &service,
            &path,
            "org.kde.StatusNotifierItem",
            "Activate",
            "ii",
            &body,
        );
        let _ = stream.write_all(&msg);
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
                let label = service
                    .rsplit('.')
                    .next()
                    .unwrap_or(&service)
                    .chars()
                    .take(6)
                    .collect::<String>();
                if let Ok(mut s) = shell_state.lock() {
                    if !s.bar.tray_items.iter().any(|t| t.service == service && t.path == path) {
                        let idx = s.bar.tray_items.len();
                        s.bar.tray_items.push(TrayItem {
                            service: service.clone(),
                            path: path.clone(),
                            label: label.clone(),
                        });
                        s.bar.push_widget(crate::ui::bar::BarWidget {
                            id: format!("twm-tray-{idx}"),
                            icon: None,
                            text: format!("[{label}]"),
                            click: Some(format!("twm:tray:{service}|{path}")),
                        });
                        s.wake_compositor();
                    }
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
