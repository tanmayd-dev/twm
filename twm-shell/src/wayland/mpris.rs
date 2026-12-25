//! Native MPRIS D-Bus media player control & metadata polling (`org.mpris.MediaPlayer2.Player`).

use super::dbus_wire::{
    align_buf, build_method_call, connect_and_hello_with_timeout, read_method_reply,
    session_bus_path, write_string, Cursor,
};
use std::io::Write;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Send an MPRIS `org.mpris.MediaPlayer2.Player` method (`"PlayPause"`, `"Next"`, `"Previous"`, `"Stop"`)
/// asynchronously to the first active media player on the session bus.
pub fn dispatch_mpris_async(method: &'static str) {
    std::thread::spawn(move || {
        let _ = send_mpris_command(method);
    });
}

pub fn send_mpris_command(method: &str) -> anyhow::Result<()> {
    let Some(addr) = session_bus_path() else {
        return Ok(());
    };
    let (mut stream, mut serial) =
        connect_and_hello_with_timeout(&addr, Some(Duration::from_millis(600)))?;

    let list_serial = serial;
    serial += 1;
    let list_msg = build_method_call(
        list_serial,
        "org.freedesktop.DBus",
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        "ListNames",
        "",
        &[],
    );
    stream.write_all(&list_msg)?;
    let reply = read_method_reply(&mut stream, list_serial)?;
    let mut cur = Cursor::new(&reply.body, reply.le);
    let names = cur.read_string_array().unwrap_or_default();

    let Some(player) = names
        .into_iter()
        .find(|n| n.starts_with("org.mpris.MediaPlayer2."))
    else {
        return Ok(());
    };

    let call_serial = serial;
    let call_msg = build_method_call(
        call_serial,
        &player,
        "/org/mpris/MediaPlayer2",
        "org.mpris.MediaPlayer2.Player",
        method,
        "",
        &[],
    );
    stream.write_all(&call_msg)?;
    let _ = read_method_reply(&mut stream, call_serial);
    Ok(())
}

#[derive(Debug, Default, Clone)]
pub struct MprisSnapshot {
    pub active: bool,
    pub playing: bool,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub player: String,
    pub position_us: i64,
    pub length_us: i64,
}

fn read_u64_cur(cur: &mut Cursor<'_>) -> Option<u64> {
    cur.pos = super::dbus_wire::align_up(cur.pos, 8);
    if cur.pos + 8 > cur.buf.len() {
        return None;
    }
    let b = &cur.buf[cur.pos..cur.pos + 8];
    cur.pos += 8;
    let val = if cur.le {
        u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]])
    } else {
        u64::from_be_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]])
    };
    Some(val)
}

fn skip_variant(cur: &mut Cursor<'_>, sig: &str) -> Option<()> {
    match sig {
        "s" | "o" => {
            cur.read_string()?;
        }
        "as" => {
            cur.read_string_array()?;
        }
        "i" | "u" | "b" => {
            cur.read_u32()?;
        }
        "x" | "t" | "d" => {
            read_u64_cur(cur)?;
        }
        "y" | "g" => {
            cur.pos += 1;
        }
        "ay" => {
            cur.read_byte_array()?;
        }
        _ => return None,
    }
    Some(())
}

fn get_property_body(iface: &str, prop: &str) -> Vec<u8> {
    let mut body = Vec::with_capacity(64);
    write_string(&mut body, iface);
    align_buf(&mut body, 4);
    write_string(&mut body, prop);
    body
}

pub fn fetch_mpris_snapshot() -> MprisSnapshot {
    let mut snap = MprisSnapshot::default();
    let Some(addr) = session_bus_path() else {
        return snap;
    };
    let Ok((mut stream, mut serial)) =
        connect_and_hello_with_timeout(&addr, Some(Duration::from_millis(450)))
    else {
        return snap;
    };

    let list_serial = serial;
    serial += 1;
    let list_msg = build_method_call(
        list_serial,
        "org.freedesktop.DBus",
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        "ListNames",
        "",
        &[],
    );
    if stream.write_all(&list_msg).is_err() {
        return snap;
    }
    let Ok(reply) = read_method_reply(&mut stream, list_serial) else {
        return snap;
    };
    let mut cur = Cursor::new(&reply.body, reply.le);
    let names = cur.read_string_array().unwrap_or_default();
    let Some(player) = names
        .into_iter()
        .find(|n| n.starts_with("org.mpris.MediaPlayer2."))
    else {
        return snap;
    };
    snap.active = true;
    snap.player = player
        .trim_start_matches("org.mpris.MediaPlayer2.")
        .split('.')
        .next()
        .unwrap_or("media")
        .to_string();

    // PlaybackStatus
    let st_serial = serial;
    serial += 1;
    let st_body = get_property_body("org.mpris.MediaPlayer2.Player", "PlaybackStatus");
    let st_msg = build_method_call(
        st_serial,
        &player,
        "/org/mpris/MediaPlayer2",
        "org.freedesktop.DBus.Properties",
        "Get",
        "ss",
        &st_body,
    );
    if stream.write_all(&st_msg).is_ok() {
        if let Ok(r) = read_method_reply(&mut stream, st_serial) {
            let mut c = Cursor::new(&r.body, r.le);
            if let Some(sig) = c.read_signature() {
                if sig == "s" {
                    if let Some(status) = c.read_string() {
                        snap.playing = status.eq_ignore_ascii_case("Playing");
                    }
                }
            }
        }
    }

    // Position
    let pos_serial = serial;
    serial += 1;
    let pos_body = get_property_body("org.mpris.MediaPlayer2.Player", "Position");
    let pos_msg = build_method_call(
        pos_serial,
        &player,
        "/org/mpris/MediaPlayer2",
        "org.freedesktop.DBus.Properties",
        "Get",
        "ss",
        &pos_body,
    );
    if stream.write_all(&pos_msg).is_ok() {
        if let Ok(r) = read_method_reply(&mut stream, pos_serial) {
            let mut c = Cursor::new(&r.body, r.le);
            if let Some(sig) = c.read_signature() {
                if sig == "x" || sig == "t" {
                    if let Some(v) = read_u64_cur(&mut c) {
                        snap.position_us = v as i64;
                    }
                }
            }
        }
    }

    // Metadata
    let md_serial = serial;
    let md_body = get_property_body("org.mpris.MediaPlayer2.Player", "Metadata");
    let md_msg = build_method_call(
        md_serial,
        &player,
        "/org/mpris/MediaPlayer2",
        "org.freedesktop.DBus.Properties",
        "Get",
        "ss",
        &md_body,
    );
    if stream.write_all(&md_msg).is_ok() {
        if let Ok(r) = read_method_reply(&mut stream, md_serial) {
            let mut c = Cursor::new(&r.body, r.le);
            if let Some(sig) = c.read_signature() {
                if sig == "a{sv}" {
                    if let Some(arr_len) = c.read_u32() {
                        c.pos = super::dbus_wire::align_up(c.pos, 8);
                        let end = (c.pos + arr_len as usize).min(c.buf.len());
                        while c.pos < end {
                            c.pos = super::dbus_wire::align_up(c.pos, 8);
                            if c.pos >= end {
                                break;
                            }
                            let Some(key) = c.read_string() else { break };
                            let Some(vsig) = c.read_signature() else { break };
                            match (key.as_str(), vsig.as_str()) {
                                ("xesam:title", "s") => {
                                    snap.title = c.read_string().unwrap_or_default();
                                }
                                ("xesam:album", "s") => {
                                    snap.album = c.read_string().unwrap_or_default();
                                }
                                ("xesam:artist", "as") => {
                                    let list = c.read_string_array().unwrap_or_default();
                                    snap.artist = list.join(", ");
                                }
                                ("mpris:length", "x") | ("mpris:length", "t") => {
                                    snap.length_us = read_u64_cur(&mut c).unwrap_or(0) as i64;
                                }
                                _ => {
                                    if skip_variant(&mut c, &vsig).is_none() {
                                        break;
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    snap
}

/// Spawn a lightweight background poller updating `ShellState.mpris_card` every ~1.5s.
pub fn spawn_mpris_poller(shell_state: Arc<Mutex<crate::ShellState>>) {
    std::thread::Builder::new()
        .name("twm-mpris-poll".into())
        .spawn(move || loop {
            let snap = fetch_mpris_snapshot();
            if let Ok(mut shell) = shell_state.lock() {
                let changed = shell.mpris_card.active != snap.active
                    || shell.mpris_card.playing != snap.playing
                    || shell.mpris_card.title != snap.title
                    || shell.mpris_card.artist != snap.artist
                    || shell.mpris_card.album != snap.album
                    || shell.mpris_card.length_us != snap.length_us
                    || (shell.mpris_card.position_us - snap.position_us).abs() >= 1_000_000;
                if changed {
                    shell.mpris_card.active = snap.active;
                    shell.mpris_card.playing = snap.playing;
                    shell.mpris_card.title = snap.title;
                    shell.mpris_card.artist = snap.artist;
                    shell.mpris_card.album = snap.album;
                    shell.mpris_card.player = snap.player;
                    shell.mpris_card.position_us = snap.position_us;
                    shell.mpris_card.length_us = snap.length_us;
                    shell.wake_compositor();
                }
            }
            std::thread::sleep(Duration::from_millis(1500));
        })
        .ok();
}
