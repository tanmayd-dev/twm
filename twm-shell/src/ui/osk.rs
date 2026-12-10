//! Virtual On-Screen Keyboard (`twm-shell/src/ui/osk.rs`)
//!
//! Gamepad-navigable virtual keyboard overlay for quick text input
//! in Spotlight or terminals without a physical keyboard.

use crate::ShellState;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OskState {
    pub visible: bool,
    pub geometry: [i32; 4], // x, y, w, h
    pub selected_key: [usize; 2], // row, col
    pub keys: Vec<Vec<String>>,
}

impl Default for OskState {
    fn default() -> Self {
        Self::new(1920, 1080)
    }
}

impl OskState {
    pub fn new(output_width: i32, output_height: i32) -> Self {
        let width = 960;
        let height = 260;
        let x = (output_width - width) / 2;
        let y = output_height - height - 40; // pinned towards bottom

        let keys = vec![
            vec![
                "1".into(), "2".into(), "3".into(), "4".into(), "5".into(),
                "6".into(), "7".into(), "8".into(), "9".into(), "0".into(),
                "Backspace".into(),
            ],
            vec![
                "q".into(), "w".into(), "e".into(), "r".into(), "t".into(),
                "y".into(), "u".into(), "i".into(), "o".into(), "p".into(),
            ],
            vec![
                "a".into(), "s".into(), "d".into(), "f".into(), "g".into(),
                "h".into(), "j".into(), "k".into(), "l".into(), "Enter".into(),
            ],
            vec![
                "z".into(), "x".into(), "c".into(), "v".into(), "b".into(),
                "n".into(), "m".into(), "Space".into(), "Close".into(),
            ],
        ];

        OskState {
            visible: false,
            geometry: [x, y, width, height],
            selected_key: [1, 0], // start on 'q'
            keys,
        }
    }

    pub fn show(&mut self) {
        self.visible = true;
    }

    pub fn hide(&mut self) {
        self.visible = false;
    }

    pub fn toggle(&mut self) {
        self.visible = !self.visible;
    }

    pub fn navigate(&mut self, d_row: i32, d_col: i32) {
        if self.keys.is_empty() {
            return;
        }

        let num_rows = self.keys.len() as i32;
        let curr_row = self.selected_key[0] as i32;
        let next_row = (curr_row + d_row).clamp(0, num_rows - 1) as usize;

        let num_cols = self.keys[next_row].len() as i32;
        let curr_col = self.selected_key[1] as i32;
        let next_col = (curr_col + d_col).clamp(0, num_cols - 1) as usize;

        self.selected_key = [next_row, next_col];
    }

    pub fn current_key(&self) -> Option<&str> {
        let [r, c] = self.selected_key;
        self.keys.get(r).and_then(|row| row.get(c)).map(|s| s.as_str())
    }
}

/// Map an OSK key label to a Linux evdev keycode for forwarding to Wayland/X11 clients.
pub fn osk_key_to_evdev(key: &str) -> Option<u32> {
    match key {
        "1" => Some(2),
        "2" => Some(3),
        "3" => Some(4),
        "4" => Some(5),
        "5" => Some(6),
        "6" => Some(7),
        "7" => Some(8),
        "8" => Some(9),
        "9" => Some(10),
        "0" => Some(11),
        "Backspace" => Some(14),
        "q" => Some(16),
        "w" => Some(17),
        "e" => Some(18),
        "r" => Some(19),
        "t" => Some(20),
        "y" => Some(21),
        "u" => Some(22),
        "i" => Some(23),
        "o" => Some(24),
        "p" => Some(25),
        "Enter" => Some(28),
        "a" => Some(30),
        "s" => Some(31),
        "d" => Some(32),
        "f" => Some(33),
        "g" => Some(34),
        "h" => Some(35),
        "j" => Some(36),
        "k" => Some(37),
        "l" => Some(38),
        "z" => Some(44),
        "x" => Some(45),
        "c" => Some(46),
        "v" => Some(47),
        "b" => Some(48),
        "n" => Some(49),
        "m" => Some(50),
        "Space" => Some(57),
        _ => None,
    }
}

/// Press the currently selected OSK key on `ShellState`.
pub fn press_osk_key(state: &mut ShellState) -> Option<String> {
    let key = state.osk.current_key()?.to_string();

    match key.as_str() {
        "Close" => {
            state.osk.hide();
        }
        "Backspace" => {
            if state.spotlight.visible {
                let windows = state.windows.clone();
                state.spotlight.backspace(&windows);
            }
        }
        "Space" => {
            if state.spotlight.visible {
                let windows = state.windows.clone();
                state.spotlight.input_char(' ', &windows);
            }
        }
        "Enter" => {
            // If spotlight is visible, submit
            if state.spotlight.visible {
                state.spotlight.execute_selected();
            }
        }
        ch if ch.len() == 1 => {
            let c = ch.chars().next().unwrap();
            if state.spotlight.visible {
                let windows = state.windows.clone();
                state.spotlight.input_char(c, &windows);
            }
        }
        _ => {}
    }

    Some(key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_osk_navigation_and_clamping() {
        let mut osk = OskState::new(1920, 1080);
        assert!(!osk.visible);
        assert_eq!(osk.current_key(), Some("q"));

        osk.navigate(0, 1);
        assert_eq!(osk.current_key(), Some("w"));

        osk.navigate(-1, 0); // clamp at top
        assert_eq!(osk.current_key(), Some("2"));

        osk.navigate(10, 10); // clamp at bottom right
        assert_eq!(osk.current_key(), Some("Close"));
    }
}
