//! Native `org.freedesktop.impl.portal.desktop.twm` D-Bus portal backend:
//! - `org.freedesktop.impl.portal.FileChooser` (`OpenFile`, `SaveFile`) via `ShellState::file_picker`
//! - `org.freedesktop.impl.portal.Settings` (`Read`, `ReadAll`) reporting `color-scheme = 1` (prefer-dark)

use super::dbus_wire::{
    align_buf, build_error, build_method_call, build_method_return, connect_and_hello,
    read_message, read_method_reply, session_bus_path, write_array, write_string, Cursor,
    DbusMessage, DBUS_TYPE_METHOD_CALL,
};
use crate::ShellState;
use log::{info, warn};
use std::io::Write;
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub(super) fn spawn_portal_backend(shell_state: Arc<Mutex<ShellState>>) {
    std::thread::Builder::new()
        .name("twm-portal-dbus".to_string())
        .spawn(move || loop {
            if let Err(err) = run_portal_loop(&shell_state) {
                warn!("twm portal D-Bus loop exited: {err:#}");
            }
            std::thread::sleep(Duration::from_secs(4));
        })
        .ok();
}

fn run_portal_loop(shell_state: &Arc<Mutex<ShellState>>) -> anyhow::Result<()> {
    let Some(addr) = session_bus_path() else {
        anyhow::bail!("DBUS_SESSION_BUS_ADDRESS not set");
    };
    let (mut stream, mut serial) = connect_and_hello(&addr)?;

    let req_serial = serial;
    serial += 1;
    let mut req_body = Vec::new();
    write_string(&mut req_body, "org.freedesktop.impl.portal.desktop.twm");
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
    info!("twm XDG portal backend registered (FileChooser + Settings)");

    loop {
        let msg = read_message(&mut stream)?;
        if msg.msg_type != DBUS_TYPE_METHOD_CALL {
            continue;
        }
        let reply = handle_portal_call(&msg, &mut serial, shell_state);
        stream.write_all(&reply)?;
    }
}

fn handle_portal_call(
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
        ("org.freedesktop.impl.portal.FileChooser", "OpenFile" | "SaveFile") => {
            let save_mode = member == "SaveFile";
            let mut cur = Cursor::new(&msg.body, msg.le);
            let _handle = cur.read_string();
            let _app_id = cur.read_string();
            let _parent_window = cur.read_string();
            let title = cur.read_string().unwrap_or_default();
            let directory_mode = msg
                .body
                .windows(10)
                .any(|w| w == b"directory\0");

            if let Ok(mut s) = shell_state.lock() {
                let [ow, oh] = s.output_size;
                s.file_picker
                    .open(&title, save_mode, directory_mode, None, None, ow, oh);
                s.wake_compositor();
            }

            // Wait for user selection/cancel (poll every 50ms up to 120s)
            let mut result: Result<Vec<String>, ()> = Err(());
            for _ in 0..2400 {
                std::thread::sleep(Duration::from_millis(50));
                if let Ok(mut s) = shell_state.lock() {
                    if let Some(res) = s.file_picker.pending_result.take() {
                        result = res;
                        break;
                    }
                    if !s.file_picker.visible {
                        break;
                    }
                }
            }

            let mut body = Vec::new();
            match result {
                Ok(uris) => {
                    body.extend_from_slice(&0u32.to_le_bytes()); // response = 0 (Success)
                    let mut dict_entries = Vec::new();
                    align_buf(&mut dict_entries, 8);
                    write_string(&mut dict_entries, "uris");
                    dict_entries.push(2); // sig len "as"
                    dict_entries.extend_from_slice(b"as\0");
                    let mut uri_arr = Vec::new();
                    for u in &uris {
                        write_string(&mut uri_arr, u);
                    }
                    write_array(&mut dict_entries, 4, &uri_arr);
                    write_array(&mut body, 8, &dict_entries);
                }
                Err(()) => {
                    body.extend_from_slice(&1u32.to_le_bytes()); // response = 1 (Cancelled)
                    write_array(&mut body, 8, &[]);
                }
            }
            build_method_return(reply_serial, msg.serial, Some(sender), "ua{sv}", &body)
        }
        ("org.freedesktop.impl.portal.Settings", "Read") => {
            let mut cur = Cursor::new(&msg.body, msg.le);
            let ns = cur.read_string().unwrap_or_default();
            let key = cur.read_string().unwrap_or_default();
            if ns == "org.freedesktop.appearance" && key == "color-scheme" {
                let mut body = Vec::new();
                body.push(1);
                body.push(b'u');
                body.push(0);
                align_buf(&mut body, 4);
                body.extend_from_slice(&1u32.to_le_bytes()); // 1 = prefer-dark
                build_method_return(reply_serial, msg.serial, Some(sender), "v", &body)
            } else {
                build_error(
                    reply_serial,
                    msg.serial,
                    Some(sender),
                    "org.freedesktop.portal.Error.NotFound",
                    "Requested setting not found",
                )
            }
        }
        ("org.freedesktop.DBus.Properties", "Get") => {
            let mut body = Vec::new();
            body.push(1);
            body.push(b'u');
            body.push(0);
            align_buf(&mut body, 4);
            body.extend_from_slice(&1u32.to_le_bytes());
            build_method_return(reply_serial, msg.serial, Some(sender), "v", &body)
        }
        ("org.freedesktop.DBus.Introspectable", "Introspect") => {
            let xml = r#"<!DOCTYPE node PUBLIC "-//freedesktop//DTD D-BUS Object Introspection 1.0//EN" "http://www.freedesktop.org/standards/dbus/1.0/introspect.dtd">
<node>
  <interface name="org.freedesktop.impl.portal.FileChooser">
    <method name="OpenFile">
      <arg type="o" name="handle" direction="in"/>
      <arg type="s" name="app_id" direction="in"/>
      <arg type="s" name="parent_window" direction="in"/>
      <arg type="s" name="title" direction="in"/>
      <arg type="a{sv}" name="options" direction="in"/>
      <arg type="u" name="response" direction="out"/>
      <arg type="a{sv}" name="results" direction="out"/>
    </method>
    <method name="SaveFile">
      <arg type="o" name="handle" direction="in"/>
      <arg type="s" name="app_id" direction="in"/>
      <arg type="s" name="parent_window" direction="in"/>
      <arg type="s" name="title" direction="in"/>
      <arg type="a{sv}" name="options" direction="in"/>
      <arg type="u" name="response" direction="out"/>
      <arg type="a{sv}" name="results" direction="out"/>
    </method>
  </interface>
  <interface name="org.freedesktop.impl.portal.Settings">
    <method name="Read">
      <arg type="s" name="namespace" direction="in"/>
      <arg type="s" name="key" direction="in"/>
      <arg type="v" name="value" direction="out"/>
    </method>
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
            "Unknown portal method",
        ),
    }
}
