//! Background status widget telemetry (sysmon, backlight, battery, audio volume, wifi, clock).

use crate::ShellState;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

#[derive(Default)]
pub(super) struct StatusCache {
    volume: Option<String>,
    brightness: Option<String>,
    battery: Option<String>,
    clock: Option<String>,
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

fn format_local_clock_with_sleep() -> (String, Duration) {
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
    let label = format!(
        "\u{25f7} {:02}:{:02} {} {:02} {}",
        tm.tm_hour, tm.tm_min, wday, tm.tm_mday, mon
    );
    let secs_to_next_min = (60 - tm.tm_sec.clamp(0, 59)) as u64;
    // Small cushion ensures we wake just after the minute rolls over.
    let wait = Duration::from_secs(secs_to_next_min) + Duration::from_millis(50);
    (label, wait)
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

pub(super) fn refresh_status_widgets(
    shell_state: &Arc<Mutex<ShellState>>,
    force_volume: bool,
    event_triggered: bool,
    cache: &mut StatusCache,
) -> Duration {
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

    // Brightness only changes via keyboard shortcuts or the bar popup, both of which signal refresh.
    let brightness = if event_triggered || cache.brightness.is_none() {
        Some(read_sysfs_backlight().unwrap_or_else(|| "\u{2600}  --%".to_string()))
    } else {
        None
    };

    let bat_reading = read_sysfs_battery();
    let battery = bat_reading
        .as_ref()
        .map(|(_, _, text)| text.clone())
        .unwrap_or_else(|| "\u{25ae}  --%".to_string());
    let (clock, clock_wait) = format_local_clock_with_sleep();

    let vol_changed = volume
        .as_ref()
        .is_some_and(|v| cache.volume.as_deref() != Some(v.as_str()));
    let brt_changed = brightness
        .as_ref()
        .is_some_and(|b| cache.brightness.as_deref() != Some(b.as_str()));
    let bat_changed = cache.battery.as_deref() != Some(battery.as_str());
    let clk_changed = cache.clock.as_deref() != Some(clock.as_str());

    if let Some(v) = &volume {
        cache.volume = Some(v.clone());
    }
    if let Some(b) = &brightness {
        cache.brightness = Some(b.clone());
    }
    cache.battery = Some(battery.clone());
    cache.clock = Some(clock.clone());

    let mut sysmon_open = false;
    if let Ok(mut shell) = shell_state.lock() {
        let mut any_changed = false;
        sysmon_open = shell.sysmon.visible;
        if sysmon_open {
            let sample = shell.sysmon.sample_now(true);
            shell.sysmon.apply_sample(sample);
            any_changed = true;
        }
        let sysmon_text = shell.sysmon.bar_text().to_string();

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
            if brt_changed {
                brightness.map(|b| ("twm-backlight", b, Some("twm:brightness")))
            } else {
                None
            },
            Some(("twm-keepawake", awake_text, Some("twm:keepawake"))),
            Some(("twm-nightlight", nl_text, Some("twm:nightlight"))),
            Some(("twm-wifi", "WIFI".to_string(), Some("twm:wifi"))),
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

    if sysmon_open {
        Duration::from_secs(2)
    } else {
        clock_wait
    }
}
