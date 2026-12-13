//! Zero-dependency D-Bus `org.freedesktop.Notifications` server over `$DBUS_SESSION_BUS_ADDRESS`.

use crate::ui::notifications::NotificationUrgency;
use crate::ShellState;
use log::{info, warn};
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const DBUS_TYPE_METHOD_CALL: u8 = 1;
const DBUS_TYPE_METHOD_RETURN: u8 = 2;
const DBUS_TYPE_ERROR: u8 = 3;

const HDR_PATH: u8 = 1;
const HDR_INTERFACE: u8 = 2;
const HDR_MEMBER: u8 = 3;
const HDR_ERROR_NAME: u8 = 4;
const HDR_REPLY_SERIAL: u8 = 5;
const HDR_DESTINATION: u8 = 6;
const HDR_SENDER: u8 = 7;
const HDR_SIGNATURE: u8 = 8;

pub(super) fn spawn_notification_daemon(shell_state: Arc<Mutex<ShellState>>) {
    std::thread::Builder::new()
        .name("twm-notify-dbus".to_string())
        .spawn(move || {
            // Expiration timer thread
            let exp_shell = Arc::clone(&shell_state);
            std::thread::spawn(move || loop {
                std::thread::sleep(Duration::from_millis(250));
                let now = Instant::now();
                if let Ok(mut shell) = exp_shell.lock() {
                    if shell.notifications.prune_expired(now) {
                        shell.wake_compositor();
                    }
                }
            });

            loop {
                if let Err(err) = run_dbus_loop(&shell_state) {
                    warn!("twm notification D-Bus loop exited: {err:#}");
                }
                std::thread::sleep(Duration::from_secs(3));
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

fn run_dbus_loop(shell_state: &Arc<Mutex<ShellState>>) -> anyhow::Result<()> {
    let Some(bus_path) = parse_unix_bus_path() else {
        anyhow::bail!("DBUS_SESSION_BUS_ADDRESS has no unix:path=...");
    };
    let mut stream = UnixStream::connect(&bus_path)?;

    // SASL EXTERNAL authentication
    let uid_str = unsafe { libc::geteuid() }.to_string();
    let uid_hex: String = uid_str
        .as_bytes()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    stream.write_all(format!("\0AUTH EXTERNAL {uid_hex}\r\n").as_bytes())?;
    let auth_resp = read_crlf_line(&mut stream)?;
    if !auth_resp.starts_with("OK ") {
        anyhow::bail!("D-Bus auth failed: {auth_resp}");
    }
    stream.write_all(b"BEGIN\r\n")?;
    stream.flush()?;

    let mut serial: u32 = 1;

    // 1. Hello()
    let hello_msg = build_method_call(
        serial,
        "org.freedesktop.DBus",
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        "Hello",
        "",
        &[],
    );
    serial += 1;
    stream.write_all(&hello_msg)?;
    stream.flush()?;

    // Read Hello reply
    let _ = read_message(&mut stream)?;

    // 2. RequestName("org.freedesktop.Notifications", DBUS_NAME_FLAG_DO_NOT_QUEUE = 4)
    let mut req_body = Vec::new();
    write_string(&mut req_body, "org.freedesktop.Notifications");
    align_buf(&mut req_body, 4);
    req_body.extend_from_slice(&4u32.to_le_bytes());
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

    let reply = read_message(&mut stream)?;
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
                let id = handle_notify(shell_state, &msg);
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

fn handle_notify(shell_state: &Arc<Mutex<ShellState>>, msg: &DbusMessage) -> u32 {
    let mut cur = Cursor::new(&msg.body, msg.le);
    let app_name = cur.read_string().unwrap_or_default();
    let replaces_id = cur.read_u32().unwrap_or(0);
    let _app_icon = cur.read_string().unwrap_or_default();
    let summary = cur.read_string().unwrap_or_default();
    let body = cur.read_string().unwrap_or_default();
    let _actions = cur.read_string_array().unwrap_or_default();
    let urgency = cur.read_hints_urgency().unwrap_or(NotificationUrgency::Normal);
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
        id
    } else {
        1
    }
}

fn read_crlf_line(stream: &mut UnixStream) -> anyhow::Result<String> {
    let mut buf = Vec::new();
    let mut b = [0u8; 1];
    loop {
        stream.read_exact(&mut b)?;
        buf.push(b[0]);
        if buf.ends_with(b"\r\n") {
            buf.truncate(buf.len() - 2);
            return Ok(String::from_utf8_lossy(&buf).into_owned());
        }
        if buf.len() > 4096 {
            anyhow::bail!("SASL line too long");
        }
    }
}

struct DbusMessage {
    le: bool,
    msg_type: u8,
    flags: u8,
    serial: u32,
    interface: Option<String>,
    member: Option<String>,
    sender: Option<String>,
    body: Vec<u8>,
}

fn read_message(stream: &mut UnixStream) -> anyhow::Result<DbusMessage> {
    let mut fixed = [0u8; 16];
    stream.read_exact(&mut fixed)?;
    let le = fixed[0] == b'l';
    let msg_type = fixed[1];
    let flags = fixed[2];
    let body_len = read_u32(&fixed, 4, le) as usize;
    let serial = read_u32(&fixed, 8, le);
    let fields_len = read_u32(&fixed, 12, le) as usize;

    let total_hdr_pad = (8 - ((16 + fields_len) % 8)) % 8;
    let mut rest = vec![0u8; fields_len + total_hdr_pad + body_len];
    stream.read_exact(&mut rest)?;

    let fields_bytes = &rest[..fields_len];
    let body = rest[fields_len + total_hdr_pad..].to_vec();

    let mut interface = None;
    let mut member = None;
    let mut sender = None;

    let mut pos = 0usize;
    while pos < fields_bytes.len() {
        pos = align_up(pos, 8);
        if pos >= fields_bytes.len() {
            break;
        }
        let code = fields_bytes[pos];
        pos += 1;
        if pos >= fields_bytes.len() {
            break;
        }
        let sig_len = fields_bytes[pos] as usize;
        pos += 1;
        if pos + sig_len + 1 > fields_bytes.len() {
            break;
        }
        let sig = std::str::from_utf8(&fields_bytes[pos..pos + sig_len]).unwrap_or("");
        pos += sig_len + 1;
        match sig {
            "s" | "o" => {
                pos = align_up(pos, 4);
                if pos + 4 > fields_bytes.len() {
                    break;
                }
                let slen = read_u32(fields_bytes, pos, le) as usize;
                pos += 4;
                if pos + slen + 1 > fields_bytes.len() {
                    break;
                }
                let val = String::from_utf8_lossy(&fields_bytes[pos..pos + slen]).into_owned();
                pos += slen + 1;
                match code {
                    HDR_INTERFACE => interface = Some(val),
                    HDR_MEMBER => member = Some(val),
                    HDR_SENDER => sender = Some(val),
                    _ => {}
                }
            }
            "g" => {
                if pos >= fields_bytes.len() {
                    break;
                }
                let glen = fields_bytes[pos] as usize;
                pos += 1 + glen + 1;
            }
            "u" => {
                pos = align_up(pos, 4);
                pos += 4;
            }
            _ => break,
        }
    }

    Ok(DbusMessage {
        le,
        msg_type,
        flags,
        serial,
        interface,
        member,
        sender,
        body,
    })
}

fn build_method_call(
    serial: u32,
    dest: &str,
    path: &str,
    iface: &str,
    member: &str,
    sig: &str,
    body: &[u8],
) -> Vec<u8> {
    let mut fields = Vec::new();
    push_hdr_field_str(&mut fields, HDR_PATH, "o", path);
    push_hdr_field_str(&mut fields, HDR_INTERFACE, "s", iface);
    push_hdr_field_str(&mut fields, HDR_MEMBER, "s", member);
    push_hdr_field_str(&mut fields, HDR_DESTINATION, "s", dest);
    if !sig.is_empty() {
        push_hdr_field_sig(&mut fields, HDR_SIGNATURE, sig);
    }
    assemble_msg(DBUS_TYPE_METHOD_CALL, serial, &fields, body)
}

fn build_method_return(
    serial: u32,
    reply_serial: u32,
    dest: Option<&str>,
    sig: &str,
    body: &[u8],
) -> Vec<u8> {
    let mut fields = Vec::new();
    push_hdr_field_u32(&mut fields, HDR_REPLY_SERIAL, reply_serial);
    if let Some(d) = dest {
        push_hdr_field_str(&mut fields, HDR_DESTINATION, "s", d);
    }
    if !sig.is_empty() {
        push_hdr_field_sig(&mut fields, HDR_SIGNATURE, sig);
    }
    assemble_msg(DBUS_TYPE_METHOD_RETURN, serial, &fields, body)
}

fn build_error(
    serial: u32,
    reply_serial: u32,
    dest: Option<&str>,
    err_name: &str,
    err_msg: &str,
) -> Vec<u8> {
    let mut fields = Vec::new();
    push_hdr_field_str(&mut fields, HDR_ERROR_NAME, "s", err_name);
    push_hdr_field_u32(&mut fields, HDR_REPLY_SERIAL, reply_serial);
    if let Some(d) = dest {
        push_hdr_field_str(&mut fields, HDR_DESTINATION, "s", d);
    }
    push_hdr_field_sig(&mut fields, HDR_SIGNATURE, "s");
    let mut body = Vec::new();
    write_string(&mut body, err_msg);
    assemble_msg(DBUS_TYPE_ERROR, serial, &fields, &body)
}

fn assemble_msg(msg_type: u8, serial: u32, fields: &[u8], body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(16 + fields.len() + 8 + body.len());
    out.push(b'l');
    out.push(msg_type);
    out.push(0);
    out.push(1);
    out.extend_from_slice(&(body.len() as u32).to_le_bytes());
    out.extend_from_slice(&serial.to_le_bytes());
    out.extend_from_slice(&(fields.len() as u32).to_le_bytes());
    out.extend_from_slice(fields);
    align_buf(&mut out, 8);
    out.extend_from_slice(body);
    out
}

fn push_hdr_field_str(fields: &mut Vec<u8>, code: u8, sig: &str, val: &str) {
    align_buf(fields, 8);
    fields.push(code);
    fields.push(sig.len() as u8);
    fields.extend_from_slice(sig.as_bytes());
    fields.push(0);
    write_string(fields, val);
}

fn push_hdr_field_sig(fields: &mut Vec<u8>, code: u8, sig: &str) {
    align_buf(fields, 8);
    fields.push(code);
    fields.push(1);
    fields.push(b'g');
    fields.push(0);
    fields.push(sig.len() as u8);
    fields.extend_from_slice(sig.as_bytes());
    fields.push(0);
}

fn push_hdr_field_u32(fields: &mut Vec<u8>, code: u8, val: u32) {
    align_buf(fields, 8);
    fields.push(code);
    fields.push(1);
    fields.push(b'u');
    fields.push(0);
    align_buf(fields, 4);
    fields.extend_from_slice(&val.to_le_bytes());
}

fn write_string(buf: &mut Vec<u8>, s: &str) {
    align_buf(buf, 4);
    buf.extend_from_slice(&(s.len() as u32).to_le_bytes());
    buf.extend_from_slice(s.as_bytes());
    buf.push(0);
}

fn write_array(buf: &mut Vec<u8>, elem_align: usize, elems: &[u8]) {
    align_buf(buf, 4);
    buf.extend_from_slice(&(elems.len() as u32).to_le_bytes());
    align_buf(buf, elem_align);
    buf.extend_from_slice(elems);
}

fn align_buf(buf: &mut Vec<u8>, align: usize) {
    let rem = buf.len() % align;
    if rem != 0 {
        buf.resize(buf.len() + (align - rem), 0);
    }
}

fn align_up(pos: usize, align: usize) -> usize {
    let rem = pos % align;
    if rem == 0 {
        pos
    } else {
        pos + (align - rem)
    }
}

fn read_u32(buf: &[u8], off: usize, le: bool) -> u32 {
    let arr: [u8; 4] = buf[off..off + 4].try_into().unwrap_or([0; 4]);
    if le {
        u32::from_le_bytes(arr)
    } else {
        u32::from_be_bytes(arr)
    }
}

struct Cursor<'a> {
    buf: &'a [u8],
    pos: usize,
    le: bool,
}

impl<'a> Cursor<'a> {
    fn new(buf: &'a [u8], le: bool) -> Self {
        Self { buf, pos: 0, le }
    }

    fn read_u32(&mut self) -> Option<u32> {
        self.pos = align_up(self.pos, 4);
        if self.pos + 4 > self.buf.len() {
            return None;
        }
        let v = read_u32(self.buf, self.pos, self.le);
        self.pos += 4;
        Some(v)
    }

    fn read_i32(&mut self) -> Option<i32> {
        self.read_u32().map(|v| v as i32)
    }

    fn read_string(&mut self) -> Option<String> {
        let len = self.read_u32()? as usize;
        if self.pos + len + 1 > self.buf.len() {
            return None;
        }
        let s = String::from_utf8_lossy(&self.buf[self.pos..self.pos + len]).into_owned();
        self.pos += len + 1;
        Some(s)
    }

    fn read_string_array(&mut self) -> Option<Vec<String>> {
        let byte_len = self.read_u32()? as usize;
        self.pos = align_up(self.pos, 4);
        let end = (self.pos + byte_len).min(self.buf.len());
        let mut out = Vec::new();
        while self.pos < end {
            if let Some(s) = self.read_string() {
                out.push(s);
            } else {
                break;
            }
        }
        self.pos = end;
        Some(out)
    }

    fn read_hints_urgency(&mut self) -> Option<NotificationUrgency> {
        let byte_len = self.read_u32()? as usize;
        self.pos = align_up(self.pos, 8);
        let end = (self.pos + byte_len).min(self.buf.len());
        let mut urgency = NotificationUrgency::Normal;
        while self.pos < end {
            self.pos = align_up(self.pos, 8);
            if self.pos >= end {
                break;
            }
            let key = match self.read_string() {
                Some(k) => k,
                None => break,
            };
            if self.pos >= end {
                break;
            }
            let sig_len = self.buf[self.pos] as usize;
            self.pos += 1;
            if self.pos + sig_len + 1 > end {
                break;
            }
            let sig = std::str::from_utf8(&self.buf[self.pos..self.pos + sig_len])
                .unwrap_or("")
                .to_string();
            self.pos += sig_len + 1;
            match sig.as_str() {
                "y" => {
                    if self.pos < end {
                        let v = self.buf[self.pos];
                        self.pos += 1;
                        if key == "urgency" {
                            urgency = NotificationUrgency::from_u8(v);
                        }
                    }
                }
                "b" | "u" | "i" => {
                    if let Some(v) = self.read_u32() {
                        if key == "urgency" {
                            urgency = NotificationUrgency::from_u8(v as u8);
                        }
                    }
                }
                "s" | "o" => {
                    let _ = self.read_string();
                }
                _ => {
                    self.pos = end;
                    break;
                }
            }
        }
        self.pos = end;
        Some(urgency)
    }
}
