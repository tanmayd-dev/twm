//! Background status widget telemetry (sysmon, backlight, battery, audio volume, wifi, clock).

use crate::wayland::dbus_wire::{
    build_method_call, connect_and_hello_with_timeout, read_method_reply, write_string, Cursor,
};
use crate::ShellState;
use std::io::Write;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

#[derive(Default)]
pub(super) struct StatusCache {
    volume: Option<String>,
    brightness: Option<String>,
    battery: Option<String>,
    clock: Option<String>,
    wifi: Option<String>,
    last_wlan_up: Option<bool>,
    wifi_tick: u64,
}

fn cached_backlight_paths() -> Option<&'static (PathBuf, PathBuf)> {
    static PATHS: OnceLock<Option<(PathBuf, PathBuf)>> = OnceLock::new();
    PATHS
        .get_or_init(|| {
            let entries = std::fs::read_dir("/sys/class/backlight").ok()?;
            for entry in entries.flatten() {
                let p = entry.path();
                let cur = p.join("brightness");
                let max = p.join("max_brightness");
                if cur.exists() && max.exists() {
                    return Some((cur, max));
                }
            }
            None
        })
        .as_ref()
}

fn cached_battery_paths() -> Option<&'static (PathBuf, PathBuf)> {
    static PATHS: OnceLock<Option<(PathBuf, PathBuf)>> = OnceLock::new();
    PATHS
        .get_or_init(|| {
            let entries = std::fs::read_dir("/sys/class/power_supply").ok()?;
            for entry in entries.flatten() {
                let p = entry.path();
                if std::fs::read_to_string(p.join("type"))
                    .ok()
                    .is_some_and(|t| t.trim() == "Battery")
                {
                    let cap = p.join("capacity");
                    let st = p.join("status");
                    if cap.exists() && st.exists() {
                        return Some((cap, st));
                    }
                }
            }
            None
        })
        .as_ref()
}

fn read_sysfs_backlight() -> Option<String> {
    let (cur_path, max_path) = cached_backlight_paths()?;
    let cur: u64 = std::fs::read_to_string(cur_path).ok()?.trim().parse().ok()?;
    let max: u64 = std::fs::read_to_string(max_path).ok()?.trim().parse().ok()?;
    let pct = cur
        .saturating_mul(100)
        .saturating_add(max / 2)
        .checked_div(max)?;
    Some(format!("\u{2600} {:>3}%", pct))
}

fn format_local_clock() -> String {
    let mut now: libc::time_t = 0;
    unsafe { libc::time(&mut now) };
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe { libc::localtime_r(&now, &mut tm) };
    const DAYS: [&str; 7] = ["SUN", "MON", "TUE", "WED", "THU", "FRI", "SAT"];
    const MONTHS: [&str; 12] = [
        "JAN", "FEB", "MAR", "APR", "MAY", "JUN", "JUL", "AUG", "SEP", "OCT", "NOV", "DEC",
    ];
    let wday = DAYS.get(tm.tm_wday as usize).copied().unwrap_or("---");
    let mon = MONTHS.get(tm.tm_mon as usize).copied().unwrap_or("---");
    format!(
        "\u{25f7} {:02}:{:02} {} {:02} {}",
        tm.tm_hour, tm.tm_min, wday, tm.tm_mday, mon
    )
}

pub(super) fn audio_runtime_dir() -> Option<String> {
    if let Ok(xdg) = std::env::var("XDG_RUNTIME_DIR") {
        let p = std::path::Path::new(&xdg);
        if p.join("pipewire-0").exists() || p.join("pulse/native").exists() {
            return None;
        }
    }
    let uid = unsafe { libc::geteuid() };
    let candidate = format!("/run/user/{uid}");
    let p = std::path::Path::new(&candidate);
    (p.join("pipewire-0").exists() || p.join("pulse/native").exists()).then_some(candidate)
}

fn read_sysfs_battery() -> Option<(u32, crate::ui::battery::BatteryChargeState, String)> {
    let (cap_path, st_path) = cached_battery_paths()?;
    let capacity = std::fs::read_to_string(cap_path).ok()?;
    let status = std::fs::read_to_string(st_path).ok()?;
    let percent: u32 = capacity.trim().parse().ok()?;
    let status_trimmed = status.trim();
    let charge_state = if status_trimmed.eq_ignore_ascii_case("Discharging") {
        crate::ui::battery::BatteryChargeState::Discharging
    } else {
        crate::ui::battery::BatteryChargeState::Charging
    };
    let icon = if status_trimmed.eq_ignore_ascii_case("Charging") {
        '\u{26a1}'
    } else {
        '\u{25ae}'
    };
    Some((percent, charge_state, format!("{icon} {:>3}%", percent)))
}

fn format_fixed_ssid(raw: &str, max_chars: usize) -> String {
    let count = raw.chars().count();
    if count <= max_chars {
        format!("{:<width$}", raw, width = max_chars)
    } else {
        let mut s: String = raw.chars().take(max_chars.saturating_sub(1)).collect();
        s.push('.');
        s
    }
}

fn read_wlan_operstate() -> bool {
    let Ok(entries) = std::fs::read_dir("/sys/class/net") else {
        return false;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        if p.join("wireless").exists() {
            if let Ok(state) = std::fs::read_to_string(p.join("operstate")) {
                if state.trim().eq_ignore_ascii_case("up") {
                    return true;
                }
            }
        }
    }
    false
}

fn is_wlan_rfkill_blocked() -> bool {
    let Ok(entries) = std::fs::read_dir("/sys/class/rfkill") else {
        return false;
    };
    let mut found_wlan = false;
    let mut all_blocked = true;
    for entry in entries.flatten() {
        let p = entry.path();
        if std::fs::read_to_string(p.join("type"))
            .ok()
            .is_some_and(|t| t.trim() == "wlan")
        {
            found_wlan = true;
            let soft = std::fs::read_to_string(p.join("soft"))
                .ok()
                .is_some_and(|v| v.trim() == "1");
            let hard = std::fs::read_to_string(p.join("hard"))
                .ok()
                .is_some_and(|v| v.trim() == "1");
            if !soft && !hard {
                all_blocked = false;
            }
        }
    }
    found_wlan && all_blocked
}

fn nm_dbus_get_prop(
    stream: &mut UnixStream,
    serial: &mut u32,
    path: &str,
    iface: &str,
    prop: &str,
) -> Option<(Vec<u8>, bool)> {
    let mut body = Vec::new();
    write_string(&mut body, iface);
    write_string(&mut body, prop);
    let call_serial = *serial;
    *serial += 1;
    let msg = build_method_call(
        call_serial,
        "org.freedesktop.NetworkManager",
        path,
        "org.freedesktop.DBus.Properties",
        "Get",
        "ss",
        &body,
    );
    stream.write_all(&msg).ok()?;
    stream.flush().ok()?;
    let reply = read_method_reply(stream, call_serial).ok()?;
    Some((reply.body, reply.le))
}

fn nm_dbus_get_string_prop(
    stream: &mut UnixStream,
    serial: &mut u32,
    path: &str,
    iface: &str,
    prop: &str,
) -> Option<String> {
    let (body, le) = nm_dbus_get_prop(stream, serial, path, iface, prop)?;
    let mut cur = Cursor::new(&body, le);
    let sig = cur.read_signature()?;
    if sig != "s" && sig != "o" {
        return None;
    }
    cur.read_string()
}

fn read_active_wifi_ssid_dbus() -> Option<String> {
    let (mut stream, mut serial) = connect_and_hello_with_timeout(
        "/run/dbus/system_bus_socket",
        Some(Duration::from_millis(250)),
    )
    .ok()?;

    let (body, le) = nm_dbus_get_prop(
        &mut stream,
        &mut serial,
        "/org/freedesktop/NetworkManager",
        "org.freedesktop.NetworkManager",
        "ActiveConnections",
    )?;
    let mut cur = Cursor::new(&body, le);
    if cur.read_signature()?.as_str() != "ao" {
        return None;
    }
    let paths = cur.read_string_array()?;
    for ac_path in paths {
        let Some(conn_type) = nm_dbus_get_string_prop(
            &mut stream,
            &mut serial,
            &ac_path,
            "org.freedesktop.NetworkManager.Connection.Active",
            "Type",
        ) else {
            continue;
        };
        if conn_type != "802-11-wireless" {
            continue;
        }
        if let Some(ap_path) = nm_dbus_get_string_prop(
            &mut stream,
            &mut serial,
            &ac_path,
            "org.freedesktop.NetworkManager.Connection.Active",
            "SpecificObject",
        ) {
            if ap_path != "/" {
                if let Some((ssid_body, ssid_le)) = nm_dbus_get_prop(
                    &mut stream,
                    &mut serial,
                    &ap_path,
                    "org.freedesktop.NetworkManager.AccessPoint",
                    "Ssid",
                ) {
                    let mut sc = Cursor::new(&ssid_body, ssid_le);
                    if sc.read_signature().as_deref() == Some("ay") {
                        if let Some(bytes) = sc.read_byte_array() {
                            let s = String::from_utf8_lossy(&bytes).trim().to_string();
                            if !s.is_empty() {
                                return Some(s);
                            }
                        }
                    }
                }
            }
        }
        if let Some(id) = nm_dbus_get_string_prop(
            &mut stream,
            &mut serial,
            &ac_path,
            "org.freedesktop.NetworkManager.Connection.Active",
            "Id",
        ) {
            if !id.is_empty() {
                return Some(id);
            }
        }
    }
    None
}

fn read_wifi_bar_label(wlan_up: bool) -> String {
    if wlan_up {
        if let Some(ssid) = read_active_wifi_ssid_dbus() {
            return format!("WIFI {}", format_fixed_ssid(&ssid, 8));
        }
    }
    if is_wlan_rfkill_blocked() {
        format!("WIFI {}", format_fixed_ssid("OFF", 8))
    } else {
        format!("WIFI {}", format_fixed_ssid("---", 8))
    }
}

pub(super) fn refresh_status_widgets(
    shell_state: &Arc<Mutex<ShellState>>,
    force_volume: bool,
    cache: &mut StatusCache,
) {
    let volume = if force_volume {
        let mut cmd = std::process::Command::new("wpctl");
        cmd.args(["get-volume", "@DEFAULT_AUDIO_SINK@"]);
        if let Some(rt) = audio_runtime_dir() {
            cmd.env("PIPEWIRE_RUNTIME_DIR", &rt);
        }
        Some(
            cmd.output()
                .ok()
                .filter(|output| output.status.success())
                .and_then(|output| String::from_utf8(output.stdout).ok())
                .map(|output| {
                    let muted = output.contains("[MUTED]");
                    let pct = output
                        .split_whitespace()
                        .find_map(|part| part.parse::<f32>().ok())
                        .map(|value| (value * 100.0).round() as u32);
                    match (muted, pct) {
                        (true, Some(p)) => format!("\u{00d7} {:>3}%", p),
                        (true, None) => "\u{00d7} MUTE".to_string(),
                        (false, Some(p)) => format!("\u{266a} {:>3}%", p),
                        (false, None) => "\u{266a}  --%".to_string(),
                    }
                })
                .unwrap_or_else(|| "\u{266a}  --%".to_string()),
        )
    } else {
        None
    };
    let brightness = read_sysfs_backlight().unwrap_or_else(|| "\u{2600}  --%".to_string());
    let bat_reading = read_sysfs_battery();
    let battery = bat_reading
        .as_ref()
        .map(|(_, _, text)| text.clone())
        .unwrap_or_else(|| "\u{25ae}  --%".to_string());
    let clock = format_local_clock();

    let wlan_up = read_wlan_operstate();
    let wlan_state_changed = cache.last_wlan_up != Some(wlan_up);
    cache.last_wlan_up = Some(wlan_up);
    let refresh_wifi =
        force_volume || wlan_state_changed || cache.wifi.is_none() || cache.wifi_tick.is_multiple_of(10);
    cache.wifi_tick = cache.wifi_tick.wrapping_add(1);
    let wifi = if refresh_wifi {
        Some(read_wifi_bar_label(wlan_up))
    } else {
        None
    };

    let vol_changed = volume
        .as_ref()
        .is_some_and(|v| cache.volume.as_deref() != Some(v.as_str()));
    let brt_changed = cache.brightness.as_deref() != Some(brightness.as_str());
    let bat_changed = cache.battery.as_deref() != Some(battery.as_str());
    let clk_changed = cache.clock.as_deref() != Some(clock.as_str());
    let wifi_changed = wifi
        .as_ref()
        .is_some_and(|w| cache.wifi.as_deref() != Some(w.as_str()));

    if let Some(v) = &volume {
        cache.volume = Some(v.clone());
    }
    cache.brightness = Some(brightness.clone());
    cache.battery = Some(battery.clone());
    cache.clock = Some(clock.clone());
    if let Some(w) = &wifi {
        cache.wifi = Some(w.clone());
    }

    if let Ok(mut shell) = shell_state.lock() {
        let mut any_changed = false;
        let include_procs = shell.sysmon.visible;
        let sample = shell.sysmon.sample_now(include_procs);
        shell.sysmon.apply_sample(sample);
        let sysmon_text = shell.sysmon.bar_text();
        if include_procs {
            any_changed = true;
        }

        if let Some((percent, charge_state, _)) = bat_reading {
            if shell.battery.update(percent, charge_state) {
                any_changed = true;
            }
        }
        let nl_text = if shell.night_light.enabled {
            format!("NL {}K", shell.night_light.kelvin)
        } else {
            "NL   OFF".to_string()
        };
        let awake_text = if shell.idle.keep_awake {
            "AWAKE ON".to_string()
        } else {
            "AWAKE --".to_string()
        };
        let items = [
            Some(("twm-sysmon", sysmon_text, Some("twm:sysmon"))),
            if vol_changed {
                volume.map(|v| ("twm-volume", v, Some("twm:volume")))
            } else {
                None
            },
            brt_changed.then_some(("twm-backlight", brightness, Some("twm:brightness"))),
            Some(("twm-keepawake", awake_text, Some("twm:keepawake"))),
            Some(("twm-nightlight", nl_text, Some("twm:nightlight"))),
            if wifi_changed {
                wifi.map(|w| ("twm-wifi", w, Some("twm:wifi")))
            } else {
                None
            },
            Some(("twm-bt", "BT".to_string(), Some("twm:bt"))),
            bat_changed.then_some(("twm-battery", battery, Some("twm:battery"))),
            clk_changed.then_some(("twm-clock", clock, Some("twm:clock"))),
        ];
        for (id, text, click) in items.into_iter().flatten() {
            let changed = shell
                .bar
                .widgets
                .iter()
                .find(|w| w.id == id)
                .is_none_or(|w| w.text != text);
            if changed {
                any_changed = true;
                shell.bar.push_widget(crate::ui::bar::BarWidget {
                    id: id.to_string(),
                    icon: None,
                    text,
                    click: click.map(str::to_string),
                });
            }
        }
        if any_changed {
            shell.wake_compositor();
        }
    }
}
