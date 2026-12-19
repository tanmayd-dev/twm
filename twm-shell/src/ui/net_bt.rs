//! Native Wi-Fi (`NetworkManager` / `nmcli`) & Bluetooth (`bluez` / `bluetoothctl`) bar popups.

use serde::{Deserialize, Serialize};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

struct ResetFlag(&'static AtomicBool);

impl Drop for ResetFlag {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

static WIFI_REFRESHING: AtomicBool = AtomicBool::new(false);
static BT_REFRESHING: AtomicBool = AtomicBool::new(false);

const POPUP_WIDTH: i32 = 300;
const ROW_HEIGHT: i32 = 28;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WifiNetwork {
    pub ssid: String,
    pub signal: u32,
    pub active: bool,
    pub secured: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NetworkPopupState {
    pub visible: bool,
    pub wifi_enabled: bool,
    pub networks: Vec<WifiNetwork>,
    pub selected_index: usize,
    pub geometry: [i32; 4],
    #[serde(default)]
    pub refreshing: bool,
    #[serde(skip)]
    pub rescan_requested: bool,
}

impl Default for NetworkPopupState {
    fn default() -> Self {
        Self {
            visible: false,
            wifi_enabled: true,
            networks: Vec::new(),
            selected_index: 0,
            geometry: [1280, 28, POPUP_WIDTH, 180],
            refreshing: false,
            rescan_requested: false,
        }
    }
}

impl NetworkPopupState {
    pub fn toggle(&mut self, output_w: i32, bar_h: i32) {
        self.visible = !self.visible;
        if self.visible {
            self.refreshing = true;
            self.rescan_requested = false;
            self.selected_index = 0;
            self.reposition(output_w, bar_h);
        }
    }

    pub fn request_rescan(&mut self) {
        self.refreshing = true;
        self.rescan_requested = true;
    }

    pub fn move_selection(&mut self, delta: isize) {
        let len = self.networks.len().min(7);
        if len == 0 {
            self.selected_index = 0;
            return;
        }
        let cur = self.selected_index.min(len - 1) as isize;
        self.selected_index = (cur + delta).rem_euclid(len as isize) as usize;
    }

    pub fn hide(&mut self) {
        self.visible = false;
    }

    pub fn reposition(&mut self, output_w: i32, bar_h: i32) {
        let rows = self.networks.len().clamp(1, 7) as i32;
        let h = 44 + rows * ROW_HEIGHT + 10;
        let x = (output_w - POPUP_WIDTH - 140).max(8);
        let y = bar_h + 6;
        self.geometry = [x, y, POPUP_WIDTH, h];
    }

    pub fn refresh(&mut self) {
        let rescan = std::mem::take(&mut self.rescan_requested);
        let (enabled, list) = query_wifi_state(rescan);
        self.wifi_enabled = enabled;
        self.networks = list;
        if !self.networks.is_empty() {
            self.selected_index = self.selected_index.min(self.networks.len().min(7) - 1);
        } else {
            self.selected_index = 0;
        }
        self.refreshing = false;
    }

    pub fn toggle_wifi(&mut self) {
        let next = !self.wifi_enabled;
        let arg = if next { "on" } else { "off" };
        let mut cmd = Command::new("nmcli");
        cmd.args(["radio", "wifi", arg]);
        crate::ui::spawn_command_bg(cmd);
        self.wifi_enabled = next;
    }

    pub fn connect_selected(&mut self, idx: usize) {
        if let Some(net) = self.networks.get(idx) {
            let mut cmd = Command::new("nmcli");
            cmd.args(["dev", "wifi", "connect", &net.ssid]);
            crate::ui::spawn_command_bg(cmd);
            self.hide();
        }
    }

    pub fn hit_test(&self, x: f64, y: f64) -> Option<NetworkHit> {
        if !self.visible {
            return None;
        }
        let [gx, gy, gw, gh] = self.geometry;
        if x < gx as f64 || x >= (gx + gw) as f64 || y < gy as f64 || y >= (gy + gh) as f64 {
            return None;
        }
        if (y as i32) < gy + 42 {
            if (x as i32) >= gx + gw - 78 {
                return Some(NetworkHit::Rescan);
            }
            return Some(NetworkHit::ToggleRadio);
        }
        let idx = ((y as i32 - (gy + 42)) / ROW_HEIGHT) as usize;
        if idx < self.networks.len().min(7) {
            Some(NetworkHit::Connect(idx))
        } else {
            Some(NetworkHit::Panel)
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetworkHit {
    ToggleRadio,
    Rescan,
    Connect(usize),
    Panel,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BtDevice {
    pub mac: String,
    pub name: String,
    pub connected: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BluetoothPopupState {
    pub visible: bool,
    pub powered: bool,
    pub devices: Vec<BtDevice>,
    pub geometry: [i32; 4],
    #[serde(default)]
    pub refreshing: bool,
}

impl Default for BluetoothPopupState {
    fn default() -> Self {
        Self {
            visible: false,
            powered: false,
            devices: Vec::new(),
            geometry: [1340, 28, POPUP_WIDTH, 160],
            refreshing: false,
        }
    }
}

impl BluetoothPopupState {
    pub fn toggle(&mut self, output_w: i32, bar_h: i32) {
        self.visible = !self.visible;
        if self.visible {
            self.refreshing = true;
            self.reposition(output_w, bar_h);
        }
    }

    pub fn hide(&mut self) {
        self.visible = false;
    }

    pub fn reposition(&mut self, output_w: i32, bar_h: i32) {
        let rows = self.devices.len().clamp(1, 7) as i32;
        let h = 44 + rows * ROW_HEIGHT + 10;
        let x = (output_w - POPUP_WIDTH - 90).max(8);
        let y = bar_h + 6;
        self.geometry = [x, y, POPUP_WIDTH, h];
    }

    pub fn refresh(&mut self) {
        let (powered, devs) = query_bt_state();
        self.powered = powered;
        self.devices = devs;
        self.refreshing = false;
    }

    pub fn toggle_power(&mut self) {
        let next = !self.powered;
        let mut cmd = Command::new("bluetoothctl");
        cmd.args(["power", if next { "on" } else { "off" }]);
        crate::ui::spawn_command_bg(cmd);
        self.powered = next;
    }

    pub fn toggle_device(&mut self, idx: usize) {
        if let Some(dev) = self.devices.get(idx) {
            let sub = if dev.connected { "disconnect" } else { "connect" };
            let mut cmd = Command::new("bluetoothctl");
            cmd.args([sub, &dev.mac]);
            crate::ui::spawn_command_bg(cmd);
            self.hide();
        }
    }

    pub fn hit_test(&self, x: f64, y: f64) -> Option<BtHit> {
        if !self.visible {
            return None;
        }
        let [gx, gy, gw, gh] = self.geometry;
        if x < gx as f64 || x >= (gx + gw) as f64 || y < gy as f64 || y >= (gy + gh) as f64 {
            return None;
        }
        if (y as i32) < gy + 42 {
            return Some(BtHit::TogglePower);
        }
        let idx = ((y as i32 - (gy + 42)) / ROW_HEIGHT) as usize;
        if idx < self.devices.len().min(7) {
            Some(BtHit::ToggleDevice(idx))
        } else {
            Some(BtHit::Panel)
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BtHit {
    TogglePower,
    ToggleDevice(usize),
    Panel,
}

fn query_wifi_state(rescan: bool) -> (bool, Vec<WifiNetwork>) {
    let mut enabled = true;
    if let Ok(out) = Command::new("nmcli").args(["radio", "wifi"]).output() {
        let s = String::from_utf8_lossy(&out.stdout);
        enabled = s.trim() == "enabled";
    }
    if !enabled {
        return (false, Vec::new());
    }
    let mut list = Vec::new();
    let mut args = vec!["-t", "-f", "IN-USE,SSID,SIGNAL,SECURITY", "dev", "wifi", "list"];
    if rescan {
        args.extend(["--rescan", "yes"]);
    }
    if let Ok(out) = Command::new("nmcli").args(&args).output() {
        let text = String::from_utf8_lossy(&out.stdout);
        for line in text.lines() {
            let parts: Vec<&str> = line.split(':').collect();
            if parts.len() >= 4 {
                let ssid = parts[1].trim();
                if ssid.is_empty() || list.iter().any(|n: &WifiNetwork| n.ssid == ssid) {
                    continue;
                }
                list.push(WifiNetwork {
                    active: parts[0].trim() == "*",
                    ssid: ssid.to_string(),
                    signal: parts[2].trim().parse().unwrap_or(0),
                    secured: !parts[3].trim().is_empty(),
                });
            }
        }
    }
    (true, list)
}

fn query_bt_state() -> (bool, Vec<BtDevice>) {
    let (powered, paired_out) = std::thread::scope(|scope| {
        let h_show = scope.spawn(|| {
            Command::new("bluetoothctl")
                .arg("show")
                .output()
                .ok()
                .is_some_and(|out| {
                    String::from_utf8_lossy(&out.stdout)
                        .lines()
                        .any(|l| l.trim() == "Powered: yes")
                })
        });
        let h_paired = scope.spawn(|| Command::new("bluetoothctl").args(["devices", "Paired"]).output().ok());
        (
            h_show.join().unwrap_or(false),
            h_paired.join().ok().flatten(),
        )
    });
    let mut paired: Vec<(String, String)> = Vec::new();
    if let Some(out) = paired_out {
        let s = String::from_utf8_lossy(&out.stdout);
        for line in s.lines() {
            let mut parts = line.splitn(3, ' ');
            if parts.next() == Some("Device") {
                if let (Some(mac), Some(name)) = (parts.next(), parts.next()) {
                    paired.push((mac.to_string(), name.to_string()));
                }
            }
        }
    }
    let devs = std::thread::scope(|scope| {
        let handles: Vec<_> = paired
            .into_iter()
            .map(|(mac, name)| {
                scope.spawn(move || {
                    let connected = Command::new("bluetoothctl")
                        .args(["info", &mac])
                        .output()
                        .map(|o| {
                            String::from_utf8_lossy(&o.stdout)
                                .lines()
                                .any(|l| l.trim() == "Connected: yes")
                        })
                        .unwrap_or(false);
                    BtDevice {
                        mac,
                        name,
                        connected,
                    }
                })
            })
            .collect();
        handles.into_iter().filter_map(|h| h.join().ok()).collect()
    });
    (powered, devs)
}

/// Spawn a non-blocking background Wi-Fi scan and wake the compositor on completion.
pub fn spawn_wifi_refresh(
    shell_state: Arc<Mutex<crate::ShellState>>,
    output_w: i32,
    bar_h: i32,
) {
    if WIFI_REFRESHING
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }
    let rescan = shell_state
        .lock()
        .ok()
        .map(|mut shell| std::mem::take(&mut shell.network_popup.rescan_requested))
        .unwrap_or(false);
    std::thread::spawn(move || {
        let _guard = ResetFlag(&WIFI_REFRESHING);
        let (enabled, list) = query_wifi_state(rescan);
        if let Ok(mut shell) = shell_state.lock() {
            shell.network_popup.wifi_enabled = enabled;
            shell.network_popup.networks = list;
            if !shell.network_popup.networks.is_empty() {
                shell.network_popup.selected_index = shell
                    .network_popup
                    .selected_index
                    .min(shell.network_popup.networks.len().min(7) - 1);
            } else {
                shell.network_popup.selected_index = 0;
            }
            shell.network_popup.refreshing = false;
            shell.network_popup.reposition(output_w, bar_h);
            shell.wake_compositor();
        }
    });
}

/// Spawn a non-blocking background Bluetooth query and wake the compositor on completion.
pub fn spawn_bt_refresh(
    shell_state: Arc<Mutex<crate::ShellState>>,
    output_w: i32,
    bar_h: i32,
) {
    if BT_REFRESHING
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }
    std::thread::spawn(move || {
        let _guard = ResetFlag(&BT_REFRESHING);
        let (powered, devs) = query_bt_state();
        if let Ok(mut shell) = shell_state.lock() {
            shell.bt_popup.powered = powered;
            shell.bt_popup.devices = devs;
            shell.bt_popup.refreshing = false;
            shell.bt_popup.reposition(output_w, bar_h);
            shell.wake_compositor();
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn network_and_bt_hit_testing() {
        let mut net = NetworkPopupState {
            visible: true,
            ..Default::default()
        };
        net.networks.push(WifiNetwork {
            ssid: "HomeWifi".into(),
            signal: 80,
            active: true,
            secured: true,
        });
        net.reposition(1920, 24);
        let [gx, gy, gw, _] = net.geometry;
        assert_eq!(net.hit_test((gx + 20) as f64, (gy + 20) as f64), Some(NetworkHit::ToggleRadio));
        assert_eq!(net.hit_test((gx + gw - 30) as f64, (gy + 20) as f64), Some(NetworkHit::Rescan));
        assert_eq!(net.hit_test((gx + 20) as f64, (gy + 50) as f64), Some(NetworkHit::Connect(0)));
    }
}
