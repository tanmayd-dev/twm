//! Linux evdev gamepad / joystick reader for `twm-shell`.
//!
//! `libinput` intentionally ignores `ID_INPUT_JOYSTICK` devices on Linux, so
//! physical controllers (Xbox, DualShock/DualSense, generic USB/BT gamepads)
//! must be read directly from `/dev/input/event*` via `evdev`.

use std::collections::{HashMap, HashSet};
use std::fs::{File, OpenOptions};
use std::io;
use std::os::fd::{AsFd, BorrowedFd};
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};

const EV_KEY: u16 = 0x01;
const EV_ABS: u16 = 0x03;

const KEY_HOMEPAGE: u16 = 0xac;
const BTN_TRIGGER: usize = 0x120;
const BTN_SOUTH: usize = 0x130;
const BTN_MODE: u16 = 0x13c;

const ABS_X: u16 = 0x00;
const ABS_Y: u16 = 0x01;
const ABS_Z: u16 = 0x02;
const ABS_RX: u16 = 0x03;
const ABS_RY: u16 = 0x04;
const ABS_RZ: u16 = 0x05;
const ABS_GAS: u16 = 0x09;
const ABS_BRAKE: u16 = 0x0a;
const ABS_HAT0X: u16 = 0x10;
const ABS_HAT0Y: u16 = 0x11;

const IOC_READ: libc::c_ulong = 2;

const fn ior(ty: u8, nr: u8, size: usize) -> libc::Ioctl {
    ((IOC_READ << 30) | ((size as libc::c_ulong) << 16) | ((ty as libc::c_ulong) << 8) | (nr as libc::c_ulong))
        as libc::Ioctl
}

const fn eviocgbit(ev: u8, len: usize) -> libc::Ioctl {
    ior(b'E', 0x20 + ev, len)
}

const fn eviocgname(len: usize) -> libc::Ioctl {
    ior(b'E', 0x06, len)
}

const fn eviocguniq(len: usize) -> libc::Ioctl {
    ior(b'E', 0x08, len)
}

const fn eviocgabs(abs: u16) -> libc::Ioctl {
    ior(b'E', 0x40 + (abs as u8), std::mem::size_of::<InputAbsInfo>())
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
struct InputAbsInfo {
    value: i32,
    minimum: i32,
    maximum: i32,
    fuzz: i32,
    flat: i32,
    resolution: i32,
}

fn has_bit(bits: &[u8], bit: usize) -> bool {
    let byte = bit / 8;
    let offset = bit % 8;
    byte < bits.len() && (bits[byte] & (1 << offset)) != 0
}

/// An opened `/dev/input/event*` gamepad device (or a companion consumer-control node).
#[derive(Debug)]
pub struct EvdevGamepad {
    pub path: PathBuf,
    pub name: String,
    pub uniq: Option<String>,
    pub is_companion: bool,
    file: File,
    abs_ranges: HashMap<u16, (i32, i32)>,
    z_rz_are_right_stick: bool,
}

impl AsFd for EvdevGamepad {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.file.as_fd()
    }
}

fn read_ioctl_string(fd: libc::c_int, ioctl_req: libc::Ioctl) -> Option<String> {
    let mut buf = [0u8; 256];
    let len = unsafe { libc::ioctl(fd, ioctl_req, buf.as_mut_ptr()) };
    if len <= 0 {
        return None;
    }
    let len = (len as usize).min(buf.len());
    let slice = &buf[..len];
    let nul = slice.iter().position(|&b| b == 0).unwrap_or(slice.len());
    if nul == 0 {
        return None;
    }
    Some(String::from_utf8_lossy(&slice[..nul]).to_string())
}

impl EvdevGamepad {
    /// Open `path` if it is a readable evdev gamepad/joystick device.
    pub fn open_if_gamepad(path: &Path) -> Option<Self> {
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC)
            .open(path)
            .ok()?;

        let fd = file.as_raw_fd();

        // Check supported event types (need EV_KEY and EV_ABS).
        let mut ev_bits = [0u8; 8];
        let rc = unsafe { libc::ioctl(fd, eviocgbit(0, ev_bits.len()), ev_bits.as_mut_ptr()) };
        if rc < 0 || !has_bit(&ev_bits, EV_KEY as usize) || !has_bit(&ev_bits, EV_ABS as usize) {
            return None;
        }

        // Check supported key/button bits for gamepad/joystick buttons.
        // 96 bytes covers key codes up to 0x2ff.
        let mut key_bits = [0u8; 96];
        let rc = unsafe {
            libc::ioctl(
                fd,
                eviocgbit(EV_KEY as u8, key_bits.len()),
                key_bits.as_mut_ptr(),
            )
        };
        if rc < 0 || (!has_bit(&key_bits, BTN_SOUTH) && !has_bit(&key_bits, BTN_TRIGGER)) {
            return None;
        }

        let name = read_ioctl_string(fd, eviocgname(256))
            .unwrap_or_else(|| path.display().to_string());
        let uniq = read_ioctl_string(fd, eviocguniq(256));

        let mut abs_ranges = HashMap::new();
        for code in [
            ABS_X, ABS_Y, ABS_Z, ABS_RX, ABS_RY, ABS_RZ, ABS_GAS, ABS_BRAKE, ABS_HAT0X, ABS_HAT0Y,
        ] {
            let mut info = InputAbsInfo::default();
            let rc = unsafe { libc::ioctl(fd, eviocgabs(code), &mut info as *mut InputAbsInfo) };
            if rc >= 0 && info.maximum > info.minimum {
                abs_ranges.insert(code, (info.minimum, info.maximum));
            }
        }

        // DirectInput/HID Bluetooth controllers (e.g. 1949:0402) omit ABS_RX/ABS_RY,
        // put the right stick on ABS_Z/ABS_RZ, and put analog triggers on ABS_BRAKE/ABS_GAS.
        // XInput/xpad controllers expose ABS_RX/ABS_RY and keep triggers on ABS_Z/ABS_RZ.
        let z_rz_are_right_stick = !abs_ranges.is_empty()
            && !abs_ranges.contains_key(&ABS_RX)
            && !abs_ranges.contains_key(&ABS_RY);

        Some(Self {
            path: path.to_path_buf(),
            name,
            uniq,
            is_companion: false,
            file,
            abs_ranges,
            z_rz_are_right_stick,
        })
    }

    /// Open `path` if it is a companion consumer-control node (advertising `KEY_HOMEPAGE`
    /// or `BTN_MODE`) sharing a `uniq` identifier with an already-opened gamepad.
    pub fn open_if_gamepad_companion(path: &Path, gamepad_uniqs: &HashSet<String>) -> Option<Self> {
        if gamepad_uniqs.is_empty() {
            return None;
        }
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC)
            .open(path)
            .ok()?;

        let fd = file.as_raw_fd();
        let uniq = read_ioctl_string(fd, eviocguniq(256))?;
        if !gamepad_uniqs.contains(&uniq) {
            return None;
        }

        let mut ev_bits = [0u8; 8];
        let rc = unsafe { libc::ioctl(fd, eviocgbit(0, ev_bits.len()), ev_bits.as_mut_ptr()) };
        if rc < 0 || !has_bit(&ev_bits, EV_KEY as usize) {
            return None;
        }

        let mut key_bits = [0u8; 96];
        let rc = unsafe {
            libc::ioctl(
                fd,
                eviocgbit(EV_KEY as u8, key_bits.len()),
                key_bits.as_mut_ptr(),
            )
        };
        if rc < 0
            || (!has_bit(&key_bits, KEY_HOMEPAGE as usize)
                && !has_bit(&key_bits, BTN_MODE as usize))
        {
            return None;
        }

        let name = read_ioctl_string(fd, eviocgname(256))
            .unwrap_or_else(|| path.display().to_string());

        Some(Self {
            path: path.to_path_buf(),
            name,
            uniq: Some(uniq),
            is_companion: true,
            file,
            abs_ranges: HashMap::new(),
            z_rz_are_right_stick: false,
        })
    }

    /// Drain all currently queued evdev events into `(button_or_axis, normalized_value)` pairs.
    pub fn read_events(&mut self) -> io::Result<Vec<(&'static str, f64)>> {
        let mut out = Vec::new();
        let ev_size = std::mem::size_of::<libc::input_event>();
        let mut buf = [std::mem::MaybeUninit::<libc::input_event>::uninit(); 32];

        loop {
            let bytes = unsafe {
                libc::read(
                    self.file.as_raw_fd(),
                    buf.as_mut_ptr() as *mut libc::c_void,
                    buf.len() * ev_size,
                )
            };
            if bytes < 0 {
                let err = io::Error::last_os_error();
                if err.kind() == io::ErrorKind::WouldBlock {
                    break;
                }
                return Err(err);
            }
            if bytes == 0 {
                break;
            }

            let count = (bytes as usize) / ev_size;
            for slot in buf.iter().take(count) {
                let ev = unsafe { slot.assume_init() };
                if let Some(mapped) = self.map_event(ev.type_, ev.code, ev.value) {
                    out.push(mapped);
                }
            }
        }

        Ok(out)
    }

    fn map_event(&self, ev_type: u16, code: u16, value: i32) -> Option<(&'static str, f64)> {
        map_raw_event(
            self.is_companion,
            self.z_rz_are_right_stick,
            &self.abs_ranges,
            ev_type,
            code,
            value,
        )
    }
}

fn map_raw_event(
    is_companion: bool,
    z_rz_are_right_stick: bool,
    abs_ranges: &HashMap<u16, (i32, i32)>,
    ev_type: u16,
    code: u16,
    value: i32,
) -> Option<(&'static str, f64)> {
    let normalize_abs = |code: u16, value: i32| -> f64 {
        let Some(&(min, max)) = abs_ranges.get(&code) else {
            return (value as f64 / 32767.0).clamp(-1.0, 1.0);
        };
        normalize_range(value, min, max)
    };
    let normalize_trigger = |code: u16, value: i32| -> f64 {
        let Some(&(min, max)) = abs_ranges.get(&code) else {
            return (value as f64 / 255.0).clamp(0.0, 1.0);
        };
        if max <= min {
            return 0.0;
        }
        ((value as f64 - min as f64) / (max as f64 - min as f64)).clamp(0.0, 1.0)
    };

    if is_companion {
        if ev_type != EV_KEY || (value != 0 && value != 1) {
            return None;
        }
        return match code {
            KEY_HOMEPAGE | BTN_MODE => Some(("BTN_MODE", value as f64)),
            _ => None,
        };
    }

    match ev_type {
        EV_KEY => {
            // Ignore key auto-repeat (value == 2).
            if value != 0 && value != 1 {
                return None;
            }
            let name = match code {
                0x130 => "BTN_SOUTH",
                0x131 => "BTN_EAST",
                0x133 => "BTN_NORTH",
                0x134 => "BTN_WEST",
                0x136 => "BTN_TL",
                0x137 => "BTN_TR",
                0x138 => "BTN_TL2",
                0x139 => "BTN_TR2",
                0x13a => "BTN_SELECT",
                0x13b => "BTN_START",
                BTN_MODE => "BTN_MODE",
                0x220 => "BTN_DPAD_UP",
                0x221 => "BTN_DPAD_DOWN",
                0x222 => "BTN_DPAD_LEFT",
                0x223 => "BTN_DPAD_RIGHT",
                _ => return None,
            };
            Some((name, value as f64))
        }
        EV_ABS => match code {
            ABS_X => Some(("ABS_X", normalize_abs(code, value))),
            ABS_Y => Some(("ABS_Y", normalize_abs(code, value))),
            ABS_RX => Some(("ABS_RX", normalize_abs(code, value))),
            ABS_RY => Some(("ABS_RY", normalize_abs(code, value))),
            ABS_Z if z_rz_are_right_stick => Some(("ABS_RX", normalize_abs(code, value))),
            ABS_RZ if z_rz_are_right_stick => Some(("ABS_RY", normalize_abs(code, value))),
            ABS_Z => Some(("ABS_Z", normalize_trigger(code, value))),
            ABS_RZ => Some(("ABS_RZ", normalize_trigger(code, value))),
            ABS_BRAKE => Some(("ABS_Z", normalize_trigger(code, value))),
            ABS_GAS => Some(("ABS_RZ", normalize_trigger(code, value))),
            ABS_HAT0X => Some(("ABS_HAT0X", normalize_abs(code, value))),
            ABS_HAT0Y => Some(("ABS_HAT0Y", normalize_abs(code, value))),
            _ => None,
        },
        _ => None,
    }
}

fn normalize_range(value: i32, min: i32, max: i32) -> f64 {
    if max <= min {
        return 0.0;
    }
    if min < 0 && max > 0 && (min + max).abs() <= 1 {
        if value < 0 {
            (value as f64 / -(min as f64)).clamp(-1.0, 0.0)
        } else {
            (value as f64 / (max as f64)).clamp(0.0, 1.0)
        }
    } else {
        let center = (min as f64 + max as f64) * 0.5;
        let half = (max as f64 - min as f64) * 0.5;
        ((value as f64 - center) / half).clamp(-1.0, 1.0)
    }
}

/// Discover all `/dev/input/event*` paths currently present.
pub fn list_event_device_paths() -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir("/dev/input") else {
        return Vec::new();
    };
    let mut paths: Vec<PathBuf> = entries
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("event"))
        })
        .collect();
    paths.sort();
    paths
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_normalize_signed_xbox_range() {
        assert_eq!(normalize_range(0, -32768, 32767), 0.0);
        assert_eq!(normalize_range(-32768, -32768, 32767), -1.0);
        assert_eq!(normalize_range(32767, -32768, 32767), 1.0);
    }

    #[test]
    fn test_normalize_hat_range() {
        assert_eq!(normalize_range(-1, -1, 1), -1.0);
        assert_eq!(normalize_range(0, -1, 1), 0.0);
        assert_eq!(normalize_range(1, -1, 1), 1.0);
    }

    #[test]
    fn test_normalize_unsigned_ps_range() {
        assert!((normalize_range(0, 0, 255) + 1.0).abs() < 1e-6);
        assert!((normalize_range(255, 0, 255) - 1.0).abs() < 1e-6);
    }

    #[test]
    fn test_map_bluetooth_hid_axes_and_triggers() {
        let mut ranges = HashMap::new();
        for code in [ABS_X, ABS_Y, ABS_Z, ABS_RZ, ABS_GAS, ABS_BRAKE] {
            ranges.insert(code, (0, 255));
        }
        // Right stick on ABS_Z / ABS_RZ when ABS_RX / ABS_RY are absent
        let (name, val) = map_raw_event(false, true, &ranges, EV_ABS, ABS_Z, 0).unwrap();
        assert_eq!(name, "ABS_RX");
        assert!((val + 1.0).abs() < 1e-6);
        let (name, val) = map_raw_event(false, true, &ranges, EV_ABS, ABS_RZ, 128).unwrap();
        assert_eq!(name, "ABS_RY");
        assert!(val.abs() < 0.01);
        let (name, val) = map_raw_event(false, true, &ranges, EV_ABS, ABS_RZ, 255).unwrap();
        assert_eq!(name, "ABS_RY");
        assert!((val - 1.0).abs() < 1e-6);

        // Triggers on ABS_BRAKE (L2 -> ABS_Z) and ABS_GAS (R2 -> ABS_RZ)
        let (name, val) = map_raw_event(false, true, &ranges, EV_ABS, ABS_BRAKE, 0).unwrap();
        assert_eq!(name, "ABS_Z");
        assert_eq!(val, 0.0);
        let (name, val) = map_raw_event(false, true, &ranges, EV_ABS, ABS_BRAKE, 255).unwrap();
        assert_eq!(name, "ABS_Z");
        assert!((val - 1.0).abs() < 1e-6);
        let (name, val) = map_raw_event(false, true, &ranges, EV_ABS, ABS_GAS, 255).unwrap();
        assert_eq!(name, "ABS_RZ");
        assert!((val - 1.0).abs() < 1e-6);
    }

    #[test]
    fn test_map_xinput_axes_and_triggers_unchanged() {
        let mut ranges = HashMap::new();
        for code in [ABS_X, ABS_Y, ABS_RX, ABS_RY] {
            ranges.insert(code, (-32768, 32767));
        }
        for code in [ABS_Z, ABS_RZ] {
            ranges.insert(code, (0, 255));
        }
        let (name, val) = map_raw_event(false, false, &ranges, EV_ABS, ABS_RX, 32767).unwrap();
        assert_eq!(name, "ABS_RX");
        assert_eq!(val, 1.0);
        let (name, val) = map_raw_event(false, false, &ranges, EV_ABS, ABS_RY, -32768).unwrap();
        assert_eq!(name, "ABS_RY");
        assert_eq!(val, -1.0);
        let (name, val) = map_raw_event(false, false, &ranges, EV_ABS, ABS_Z, 0).unwrap();
        assert_eq!(name, "ABS_Z");
        assert_eq!(val, 0.0);
        let (name, val) = map_raw_event(false, false, &ranges, EV_ABS, ABS_RZ, 255).unwrap();
        assert_eq!(name, "ABS_RZ");
        assert!((val - 1.0).abs() < 1e-6);
        let (name, val) = map_raw_event(false, false, &ranges, EV_KEY, BTN_MODE, 1).unwrap();
        assert_eq!(name, "BTN_MODE");
        assert_eq!(val, 1.0);
    }

    #[test]
    fn test_map_companion_homepage_button() {
        let ranges = HashMap::new();
        let (name, val) = map_raw_event(true, false, &ranges, EV_KEY, KEY_HOMEPAGE, 1).unwrap();
        assert_eq!(name, "BTN_MODE");
        assert_eq!(val, 1.0);
        let (name, val) = map_raw_event(true, false, &ranges, EV_KEY, KEY_HOMEPAGE, 0).unwrap();
        assert_eq!(name, "BTN_MODE");
        assert_eq!(val, 0.0);
        // Auto-repeat and unrelated keys ignored
        assert_eq!(map_raw_event(true, false, &ranges, EV_KEY, KEY_HOMEPAGE, 2), None);
        assert_eq!(map_raw_event(true, false, &ranges, EV_KEY, 0x72, 1), None);
        assert_eq!(map_raw_event(true, false, &ranges, EV_ABS, ABS_X, 128), None);
    }

    #[test]
    fn test_open_connected_gamepad_if_present() {
        let mut uniqs = HashSet::new();
        for path in super::list_event_device_paths() {
            if let Some(gp) = super::EvdevGamepad::open_if_gamepad(&path) {
                assert!(!gp.name.is_empty());
                assert!(!gp.is_companion);
                if let Some(u) = gp.uniq {
                    uniqs.insert(u);
                }
            }
        }
        for path in super::list_event_device_paths() {
            if let Some(comp) = super::EvdevGamepad::open_if_gamepad_companion(&path, &uniqs) {
                assert!(comp.is_companion);
                assert!(comp.uniq.is_some());
            }
        }
    }
}
