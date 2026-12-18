//! Minimal zero-dependency D-Bus wire-protocol helpers over `UnixStream`.

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;

pub const DBUS_TYPE_METHOD_CALL: u8 = 1;
pub const DBUS_TYPE_METHOD_RETURN: u8 = 2;
pub const DBUS_TYPE_ERROR: u8 = 3;

const HDR_PATH: u8 = 1;
const HDR_INTERFACE: u8 = 2;
const HDR_MEMBER: u8 = 3;
const HDR_ERROR_NAME: u8 = 4;
const HDR_REPLY_SERIAL: u8 = 5;
const HDR_DESTINATION: u8 = 6;
const HDR_SENDER: u8 = 7;
const HDR_SIGNATURE: u8 = 8;

pub struct DbusMessage {
    pub le: bool,
    pub msg_type: u8,
    pub flags: u8,
    pub serial: u32,
    pub reply_serial: Option<u32>,
    pub path: Option<String>,
    pub interface: Option<String>,
    pub member: Option<String>,
    pub sender: Option<String>,
    pub error_name: Option<String>,
    pub body: Vec<u8>,
}

/// Connect to a D-Bus Unix socket, perform SASL EXTERNAL auth, send `Hello()`,
/// and wait for the `Hello()` `MethodReturn` (skipping any `NameAcquired` signal).
pub fn session_bus_path() -> Option<String> {
    let addr = std::env::var("DBUS_SESSION_BUS_ADDRESS").ok()?;
    for part in addr.split(';') {
        if let Some(rest) = part.strip_prefix("unix:") {
            for kv in rest.split(',') {
                if let Some(path) = kv.strip_prefix("path=") {
                    let mut out = String::with_capacity(path.len());
                    let bytes = path.as_bytes();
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
                    return Some(out);
                }
            }
        }
    }
    None
}

pub fn connect_and_hello(bus_path: &str) -> anyhow::Result<(UnixStream, u32)> {
    connect_and_hello_with_timeout(bus_path, None)
}

pub fn connect_and_hello_with_timeout(
    bus_path: &str,
    timeout: Option<std::time::Duration>,
) -> anyhow::Result<(UnixStream, u32)> {
    let mut stream = UnixStream::connect(bus_path)?;
    if let Some(t) = timeout {
        let _ = stream.set_read_timeout(Some(t));
        let _ = stream.set_write_timeout(Some(t));
    }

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
    let hello_serial = serial;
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

    let _ = read_method_reply(&mut stream, hello_serial)?;
    Ok((stream, serial))
}

/// Read messages until the `MethodReturn` or `Error` matching `expected_serial` arrives.
pub fn read_method_reply(stream: &mut UnixStream, expected_serial: u32) -> anyhow::Result<DbusMessage> {
    loop {
        let msg = read_message(stream)?;
        if msg.reply_serial == Some(expected_serial) {
            if msg.msg_type == DBUS_TYPE_ERROR {
                let mut cur = Cursor::new(&msg.body, msg.le);
                let err_detail = cur.read_string().unwrap_or_default();
                let err_name = msg.error_name.as_deref().unwrap_or("D-Bus Error");
                anyhow::bail!("{err_name}: {err_detail}");
            }
            if msg.msg_type == DBUS_TYPE_METHOD_RETURN {
                return Ok(msg);
            }
        }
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

pub fn read_message(stream: &mut UnixStream) -> anyhow::Result<DbusMessage> {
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

    let mut path = None;
    let mut interface = None;
    let mut member = None;
    let mut sender = None;
    let mut error_name = None;
    let mut reply_serial = None;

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
                    HDR_PATH => path = Some(val),
                    HDR_INTERFACE => interface = Some(val),
                    HDR_MEMBER => member = Some(val),
                    HDR_SENDER => sender = Some(val),
                    HDR_ERROR_NAME => error_name = Some(val),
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
                if pos + 4 > fields_bytes.len() {
                    break;
                }
                let v = read_u32(fields_bytes, pos, le);
                pos += 4;
                if code == HDR_REPLY_SERIAL {
                    reply_serial = Some(v);
                }
            }
            _ => break,
        }
    }

    Ok(DbusMessage {
        le,
        msg_type,
        flags,
        serial,
        reply_serial,
        path,
        interface,
        member,
        sender,
        error_name,
        body,
    })
}

pub fn build_method_call(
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

pub fn build_method_return(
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

pub fn build_error(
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

pub fn align_up(pos: usize, align: usize) -> usize {
    (pos + align - 1) & !(align - 1)
}

pub fn align_buf(buf: &mut Vec<u8>, align: usize) {
    let target = align_up(buf.len(), align);
    buf.resize(target, 0);
}

pub fn write_string(buf: &mut Vec<u8>, s: &str) {
    align_buf(buf, 4);
    buf.extend_from_slice(&(s.len() as u32).to_le_bytes());
    buf.extend_from_slice(s.as_bytes());
    buf.push(0);
}

pub fn write_array(buf: &mut Vec<u8>, elem_align: usize, elems: &[u8]) {
    align_buf(buf, 4);
    buf.extend_from_slice(&(elems.len() as u32).to_le_bytes());
    align_buf(buf, elem_align);
    buf.extend_from_slice(elems);
}

pub fn read_u32(buf: &[u8], pos: usize, le: bool) -> u32 {
    let b = [buf[pos], buf[pos + 1], buf[pos + 2], buf[pos + 3]];
    if le {
        u32::from_le_bytes(b)
    } else {
        u32::from_be_bytes(b)
    }
}

pub struct Cursor<'a> {
    pub buf: &'a [u8],
    pub pos: usize,
    pub le: bool,
}

impl<'a> Cursor<'a> {
    pub fn new(buf: &'a [u8], le: bool) -> Self {
        Self { buf, pos: 0, le }
    }

    pub fn read_u32(&mut self) -> Option<u32> {
        self.pos = align_up(self.pos, 4);
        if self.pos + 4 > self.buf.len() {
            return None;
        }
        let v = read_u32(self.buf, self.pos, self.le);
        self.pos += 4;
        Some(v)
    }

    pub fn read_i32(&mut self) -> Option<i32> {
        self.read_u32().map(|v| v as i32)
    }

    pub fn read_string(&mut self) -> Option<String> {
        let len = self.read_u32()? as usize;
        if self.pos + len + 1 > self.buf.len() {
            return None;
        }
        let s = String::from_utf8_lossy(&self.buf[self.pos..self.pos + len]).into_owned();
        self.pos += len + 1;
        Some(s)
    }

    pub fn read_string_array(&mut self) -> Option<Vec<String>> {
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

    pub fn skip_dict_ss(&mut self) -> Option<()> {
        let byte_len = self.read_u32()? as usize;
        self.pos = align_up(self.pos, 8);
        self.pos = (self.pos + byte_len).min(self.buf.len());
        Some(())
    }

    pub fn read_signature(&mut self) -> Option<String> {
        let len = *self.buf.get(self.pos)? as usize;
        self.pos += 1;
        if self.pos + len + 1 > self.buf.len() {
            return None;
        }
        let s = String::from_utf8_lossy(&self.buf[self.pos..self.pos + len]).into_owned();
        self.pos += len + 1;
        Some(s)
    }

    pub fn read_byte_array(&mut self) -> Option<Vec<u8>> {
        let len = self.read_u32()? as usize;
        if self.pos + len > self.buf.len() {
            return None;
        }
        let out = self.buf[self.pos..self.pos + len].to_vec();
        self.pos += len;
        Some(out)
    }
}
