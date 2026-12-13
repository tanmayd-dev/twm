//! Native MPRIS D-Bus media player control (`org.mpris.MediaPlayer2.Player`).

use super::dbus_wire::{
    build_method_call, connect_and_hello, read_method_reply, session_bus_path, Cursor,
};
use std::io::Write;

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
    let (mut stream, mut serial) = connect_and_hello(&addr)?;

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
