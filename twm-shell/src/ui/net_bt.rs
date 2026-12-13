//! Native Wi-Fi (`NetworkManager` / `nmcli`) & Bluetooth (`bluez` / `bluetoothctl`) bar popups.

use serde::{Deserialize, Serialize};
use std::process::Command;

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
}

impl Default for NetworkPopupState {
    fn default() -> Self {
        Self {
            visible: false,
            wifi_enabled: true,
            networks: Vec::new(),
            selected_index: 0,
            geometry: [1280, 28, POPUP_WIDTH, 180],
        }
    }
}

impl NetworkPopupState {
    pub fn toggle(&mut self, output_w: i32, bar_h: i32) {
        self.visible = !self.visible;
        if self.visible {
            self.refresh();
            self.reposition(output_w, bar_h);
        }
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
        if let Ok(out) = Command::new("nmcli").args(["radio", "wifi"]).output() {
            let s = String::from_utf8_lossy(&out.stdout);
            self.wifi_enabled = s.trim() == "enabled";
        }
        if !self.wifi_enabled {
            self.networks.clear();
            return;
        }
        if let Ok(out) = Command::new("nmcli")
            .args(["-t", "-f", "IN-USE,SSID,SIGNAL,SECURITY", "dev", "wifi", "list"])
            .output()
        {
            let text = String::from_utf8_lossy(&out.stdout);
            let mut list = Vec::new();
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
            self.networks = list;
        }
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
}

impl Default for BluetoothPopupState {
    fn default() -> Self {
        Self {
            visible: false,
            powered: false,
            devices: Vec::new(),
            geometry: [1340, 28, POPUP_WIDTH, 160],
        }
    }
}

impl BluetoothPopupState {
    pub fn toggle(&mut self, output_w: i32, bar_h: i32) {
        self.visible = !self.visible;
        if self.visible {
            self.refresh();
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
        if let Ok(out) = Command::new("bluetoothctl").arg("show").output() {
            let s = String::from_utf8_lossy(&out.stdout);
            self.powered = s.lines().any(|l| l.trim() == "Powered: yes");
        }
        let mut devs = Vec::new();
        if let Ok(out) = Command::new("bluetoothctl").args(["devices", "Paired"]).output() {
            let s = String::from_utf8_lossy(&out.stdout);
            for line in s.lines() {
                let mut parts = line.splitn(3, ' ');
                if parts.next() == Some("Device") {
                    if let (Some(mac), Some(name)) = (parts.next(), parts.next()) {
                        let connected = Command::new("bluetoothctl")
                            .args(["info", mac])
                            .output()
                            .map(|o| {
                                String::from_utf8_lossy(&o.stdout)
                                    .lines()
                                    .any(|l| l.trim() == "Connected: yes")
                            })
                            .unwrap_or(false);
                        devs.push(BtDevice {
                            mac: mac.to_string(),
                            name: name.to_string(),
                            connected,
                        });
                    }
                }
            }
        }
        self.devices = devs;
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
        let [gx, gy, _, _] = net.geometry;
        assert_eq!(net.hit_test((gx + 20) as f64, (gy + 20) as f64), Some(NetworkHit::ToggleRadio));
        assert_eq!(net.hit_test((gx + 20) as f64, (gy + 50) as f64), Some(NetworkHit::Connect(0)));
    }
}
