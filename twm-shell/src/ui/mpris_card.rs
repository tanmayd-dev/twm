//! Tasteful top-center MPRIS Now Playing widget (`twm-shell/src/ui/mpris_card.rs`)

use serde::{Deserialize, Serialize};

pub const MPRIS_WIDTH: i32 = 540;
pub const MPRIS_HEIGHT: i32 = 96;
pub const MPRIS_TOP_MARGIN: i32 = 34;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MprisHit {
    Prev,
    PlayPause,
    Next,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MprisTrackState {
    pub visible: bool,
    pub geometry: [i32; 4],
    pub active: bool,
    pub playing: bool,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub player: String,
    /// Playback position in microseconds.
    pub position_us: i64,
    /// Track length in microseconds (0 if unknown/stream).
    pub length_us: i64,
}

impl Default for MprisTrackState {
    fn default() -> Self {
        Self::new(1920, 1080)
    }
}

impl MprisTrackState {
    pub fn new(screen_w: i32, _screen_h: i32) -> Self {
        let mut s = Self {
            visible: true,
            geometry: [0, 0, MPRIS_WIDTH, MPRIS_HEIGHT],
            active: false,
            playing: false,
            title: String::new(),
            artist: String::new(),
            album: String::new(),
            player: String::new(),
            position_us: 0,
            length_us: 0,
        };
        s.reposition(screen_w);
        s
    }

    pub fn reposition(&mut self, screen_w: i32) {
        let bar_h = crate::config::BAR_HEIGHT as i32;
        let w = MPRIS_WIDTH.min((screen_w - 40).max(240));
        let x = ((screen_w - w) / 2).max(0);
        let y = bar_h + MPRIS_TOP_MARGIN;
        self.geometry = [x, y, w, MPRIS_HEIGHT];
    }

    pub fn progress(&self) -> f32 {
        if self.length_us <= 0 {
            return 0.0;
        }
        (self.position_us as f32 / self.length_us as f32).clamp(0.0, 1.0)
    }

    /// Rects `[x, y, w, h]` in screen coords for Prev, PlayPause, Next buttons.
    pub fn button_rects(&self) -> [[i32; 4]; 3] {
        let [gx, gy, gw, gh] = self.geometry;
        let cy = gy + (gh - 34) / 2;
        let right_pad = 18;
        let next = [gx + gw - right_pad - 32, cy, 32, 34];
        let play = [next[0] - 42, cy - 2, 36, 38];
        let prev = [play[0] - 38, cy, 32, 34];
        [prev, play, next]
    }

    pub fn hit_test(&self, x: f64, y: f64) -> Option<MprisHit> {
        if !self.visible {
            return None;
        }
        let [prev, play, next] = self.button_rects();
        let inside = |r: [i32; 4]| {
            x >= r[0] as f64
                && x < (r[0] + r[2]) as f64
                && y >= r[1] as f64
                && y < (r[1] + r[3]) as f64
        };
        if inside(prev) {
            Some(MprisHit::Prev)
        } else if inside(play) {
            Some(MprisHit::PlayPause)
        } else if inside(next) {
            Some(MprisHit::Next)
        } else {
            None
        }
    }

    pub fn format_time(us: i64) -> String {
        let total = (us.max(0) / 1_000_000) as u64;
        let mins = total / 60;
        let secs = total % 60;
        format!("{}:{:02}", mins, secs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn button_hit_testing_and_time_formatting() {
        let m = MprisTrackState::new(1920, 1080);
        let [prev, play, next] = m.button_rects();
        assert_eq!(m.hit_test((prev[0] + 4) as f64, (prev[1] + 4) as f64), Some(MprisHit::Prev));
        assert_eq!(m.hit_test((play[0] + 4) as f64, (play[1] + 4) as f64), Some(MprisHit::PlayPause));
        assert_eq!(m.hit_test((next[0] + 4) as f64, (next[1] + 4) as f64), Some(MprisHit::Next));
        assert_eq!(m.hit_test(0.0, 0.0), None);
        assert_eq!(MprisTrackState::format_time(125_000_000), "2:05");
        assert_eq!(MprisTrackState::format_time(0), "0:00");
    }
}
