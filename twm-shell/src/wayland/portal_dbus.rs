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
    if session_bus_path().is_none() {
        warn!("twm portal D-Bus disabled: DBUS_SESSION_BUS_ADDRESS not set");
        return;
    }
    std::thread::Builder::new()
        .name("twm-portal-dbus".to_string())
        .spawn(move || {
            let mut backoff_secs = 4u64;
            for attempt in 1..=5 {
                if let Err(err) = run_portal_loop(&shell_state) {
                    warn!("twm portal D-Bus loop exited (attempt {attempt}/5): {err:#}");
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
            let opts = parse_file_chooser_options(&mut cur);
            let directory_mode = !save_mode && opts.directory;

            if let Ok(mut s) = shell_state.lock() {
                let [ow, oh] = s.output_size;
                s.file_picker.open(
                    &title,
                    save_mode,
                    directory_mode,
                    opts.initial_dir.as_deref(),
                    opts.initial_name.as_deref(),
                    ow,
                    oh,
                );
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

#[derive(Debug, Default, PartialEq, Eq)]
struct FileChooserOptions {
    directory: bool,
    initial_dir: Option<String>,
    initial_name: Option<String>,
}

fn align_up_pos(pos: usize, align: usize) -> usize {
    (pos + align - 1) & !(align - 1)
}

fn read_ay_string(cur: &mut Cursor<'_>, end: usize) -> Option<String> {
    let byte_len = cur.read_u32()? as usize;
    if cur.pos + byte_len > end {
        return None;
    }
    let bytes = &cur.buf[cur.pos..cur.pos + byte_len];
    cur.pos += byte_len;
    let trimmed = bytes.split(|&b| b == 0).next().unwrap_or(bytes);
    let s = String::from_utf8_lossy(trimmed).trim().to_string();
    if s.is_empty() {
        None
    } else {
        Some(s)
    }
}

fn dbus_type_align(sig: &str) -> usize {
    match sig.as_bytes().first().copied() {
        Some(b'(' | b'{' | b'x' | b't' | b'd') => 8,
        Some(b'b' | b'i' | b'u' | b's' | b'o' | b'a') => 4,
        Some(b'n' | b'q') => 2,
        _ => 1,
    }
}

fn split_complete_type(sig: &str) -> (&str, &str) {
    let bytes = sig.as_bytes();
    if bytes.is_empty() {
        return ("", "");
    }
    match bytes[0] {
        b'a' => {
            let (elem, rest) = split_complete_type(&sig[1..]);
            let len = 1 + elem.len();
            (&sig[..len], rest)
        }
        b'(' | b'{' => {
            let open = bytes[0];
            let close = if open == b'(' { b')' } else { b'}' };
            let mut depth = 0usize;
            for (i, &b) in bytes.iter().enumerate() {
                if b == open {
                    depth += 1;
                } else if b == close {
                    depth -= 1;
                    if depth == 0 {
                        return (&sig[..=i], &sig[i + 1..]);
                    }
                }
            }
            (sig, "")
        }
        _ => (&sig[..1], &sig[1..]),
    }
}

fn skip_dbus_value(cur: &mut Cursor<'_>, sig: &str, end: usize) -> bool {
    match sig {
        "b" | "i" | "u" => cur.read_u32().is_some(),
        "y" => {
            if cur.pos < end {
                cur.pos += 1;
                true
            } else {
                false
            }
        }
        "n" | "q" => {
            cur.pos = align_up_pos(cur.pos, 2);
            if cur.pos + 2 <= end {
                cur.pos += 2;
                true
            } else {
                false
            }
        }
        "x" | "t" | "d" => {
            cur.pos = align_up_pos(cur.pos, 8);
            if cur.pos + 8 <= end {
                cur.pos += 8;
                true
            } else {
                false
            }
        }
        "s" | "o" => cur.read_string().is_some(),
        "g" => {
            if cur.pos < end {
                let len = cur.buf[cur.pos] as usize;
                if cur.pos + 1 + len < end {
                    cur.pos += 1 + len + 1;
                    true
                } else {
                    false
                }
            } else {
                false
            }
        }
        _ if sig.starts_with('a') => {
            let Some(byte_len) = cur.read_u32() else {
                return false;
            };
            let elem_align = dbus_type_align(&sig[1..]);
            cur.pos = align_up_pos(cur.pos, elem_align);
            if cur.pos + byte_len as usize <= end {
                cur.pos += byte_len as usize;
                true
            } else {
                false
            }
        }
        _ if sig.starts_with('(') && sig.ends_with(')') => {
            cur.pos = align_up_pos(cur.pos, 8);
            let mut rest = &sig[1..sig.len() - 1];
            while !rest.is_empty() {
                let (field, next) = split_complete_type(rest);
                if field.is_empty() || !skip_dbus_value(cur, field, end) {
                    return false;
                }
                rest = next;
            }
            true
        }
        _ => false,
    }
}

fn apply_current_path(opts: &mut FileChooserOptions, raw: &str) {
    let path_str = raw.strip_prefix("file://").unwrap_or(raw).trim();
    if path_str.is_empty() {
        return;
    }
    let p = std::path::Path::new(path_str);
    if p.is_dir() {
        opts.initial_dir = Some(path_str.to_string());
        return;
    }
    if let Some(parent) = p.parent() {
        let parent_str = parent.to_string_lossy();
        if !parent_str.is_empty() {
            opts.initial_dir = Some(parent_str.into_owned());
        }
    }
    if let Some(name) = p.file_name().and_then(|n| n.to_str()) {
        if !name.is_empty() {
            opts.initial_name = Some(name.to_string());
        }
    }
}

fn parse_file_chooser_options(cur: &mut Cursor<'_>) -> FileChooserOptions {
    let mut opts = FileChooserOptions::default();
    let Some(byte_len) = cur.read_u32() else {
        return opts;
    };
    cur.pos = align_up_pos(cur.pos, 8);
    let end = (cur.pos + byte_len as usize).min(cur.buf.len());
    while cur.pos < end {
        cur.pos = align_up_pos(cur.pos, 8);
        if cur.pos >= end {
            break;
        }
        let Some(key) = cur.read_string() else {
            break;
        };
        if cur.pos >= end {
            break;
        }
        let sig_len = cur.buf[cur.pos] as usize;
        cur.pos += 1;
        if cur.pos + sig_len + 1 > end {
            break;
        }
        let sig = std::str::from_utf8(&cur.buf[cur.pos..cur.pos + sig_len]).unwrap_or("");
        cur.pos += sig_len + 1;

        match (key.as_str(), sig) {
            ("directory", "b") => {
                if let Some(v) = cur.read_u32() {
                    opts.directory = v != 0;
                } else {
                    break;
                }
            }
            ("current_name", "s") => {
                if let Some(s) = cur.read_string() {
                    if !s.trim().is_empty() {
                        opts.initial_name = Some(s);
                    }
                } else {
                    break;
                }
            }
            ("current_folder", "ay") => {
                if let Some(s) = read_ay_string(cur, end) {
                    opts.initial_dir = Some(s);
                } else {
                    break;
                }
            }
            ("current_file" | "current", "ay") => {
                if let Some(s) = read_ay_string(cur, end) {
                    apply_current_path(&mut opts, &s);
                } else {
                    break;
                }
            }
            ("current_file" | "current", "s") => {
                if let Some(s) = cur.read_string() {
                    apply_current_path(&mut opts, &s);
                } else {
                    break;
                }
            }
            _ => {
                if !skip_dbus_value(cur, sig, end) {
                    break;
                }
            }
        }
    }
    opts
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_variant_s(buf: &mut Vec<u8>, s: &str) {
        buf.push(1);
        buf.push(b's');
        buf.push(0);
        write_string(buf, s);
    }

    fn write_variant_b(buf: &mut Vec<u8>, v: bool) {
        buf.push(1);
        buf.push(b'b');
        buf.push(0);
        align_buf(buf, 4);
        buf.extend_from_slice(&(u32::from(v)).to_le_bytes());
    }

    fn write_variant_ay(buf: &mut Vec<u8>, bytes: &[u8]) {
        buf.push(2);
        buf.extend_from_slice(b"ay\0");
        write_array(buf, 1, bytes);
    }

    #[test]
    fn parse_save_file_options_extracts_folder_name_and_current_uri() {
        let mut dict = Vec::new();
        // Entry 1: current_folder = b"/tmp\0"
        align_buf(&mut dict, 8);
        write_string(&mut dict, "current_folder");
        write_variant_ay(&mut dict, b"/tmp\0");
        // Entry 2: current_name = "sonic.bin"
        align_buf(&mut dict, 8);
        write_string(&mut dict, "current_name");
        write_variant_s(&mut dict, "sonic.bin");
        // Entry 3: directory = true (ignored for SaveFile)
        align_buf(&mut dict, 8);
        write_string(&mut dict, "directory");
        write_variant_b(&mut dict, true);

        let mut body = Vec::new();
        write_array(&mut body, 8, &dict);

        let mut cur = Cursor::new(&body, true);
        let opts = parse_file_chooser_options(&mut cur);
        assert_eq!(opts.initial_dir.as_deref(), Some("/tmp"));
        assert_eq!(opts.initial_name.as_deref(), Some("sonic.bin"));
        assert!(opts.directory);

        // Also verify `current=file:///tmp/name.zip` splits into dir + filename.
        let mut dict2 = Vec::new();
        align_buf(&mut dict2, 8);
        write_string(&mut dict2, "current");
        write_variant_s(&mut dict2, "file:///tmp/name.zip");
        let mut body2 = Vec::new();
        write_array(&mut body2, 8, &dict2);
        let mut cur2 = Cursor::new(&body2, true);
        let opts2 = parse_file_chooser_options(&mut cur2);
        assert_eq!(opts2.initial_dir.as_deref(), Some("/tmp"));
        assert_eq!(opts2.initial_name.as_deref(), Some("name.zip"));
    }
}
