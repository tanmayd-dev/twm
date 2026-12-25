//! Minimal, zero-persistence Type Sprint widget (`twm-shell/src/ui/type_sprint.rs`)
//!
//! Lives at the bottom center of the desktop wallpaper beneath Rainbow Dash.
//! Keeps zero history or database — only the active run in memory.

use serde::{Deserialize, Serialize};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

pub const SPRINT_WIDTH: i32 = 680;
pub const SPRINT_HEIGHT: i32 = 114;
pub const SPRINT_BOTTOM_MARGIN: i32 = 34;

static PROMPTS: &[&str] = &[
    "the quick brown fox jumps over the lazy dog near the quiet river bank",
    "simplicity is about subtracting the obvious and adding the meaningful",
    "small focused tools compose far better than giant tangled monoliths",
    "write code that is easy to read on a tired friday evening",
    "fast feedback loops turn hard engineering problems into calm steps",
    "a clean desktop clears the mind before the first line of code",
    "measure twice before optimizing what the profiler never blamed",
    "good keyboard shortcuts disappear into muscle memory within a week",
    "keep state minimal so there is nowhere for subtle bugs to hide",
    "rain taps softly on the window while the compiler finishes its check",
    "every abstraction has a rent that gets paid every time you debug it",
    "build for one clear workflow first then generalize only when needed",
    "clarity beats cleverness whenever someone else reads your diff",
    "quiet defaults make the whole system feel lighter and more responsive",
    "calm steady typing outruns frantic bursts followed by long backspaces",
    "let the wallpaper breathe with space left empty on purpose",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SprintStatus {
    Idle,
    Running,
    Finished,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TypeSprintState {
    pub visible: bool,
    pub focused: bool,
    pub geometry: [i32; 4],
    pub prompt: String,
    pub typed: String,
    pub status: SprintStatus,
    pub keystrokes: u32,
    pub mistakes: u32,
    pub final_wpm: u32,
    pub final_acc: u32,
    pub final_secs: f32,
    #[serde(skip)]
    pub started_at: Option<Instant>,
    #[serde(skip)]
    rng_state: u64,
}

impl Default for TypeSprintState {
    fn default() -> Self {
        Self::new(1920, 1080)
    }
}

impl TypeSprintState {
    pub fn new(screen_w: i32, screen_h: i32) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0xd1b5_4a32_d192_ed03);
        let mut s = Self {
            visible: true,
            focused: false,
            geometry: [0, 0, SPRINT_WIDTH, SPRINT_HEIGHT],
            prompt: String::new(),
            typed: String::new(),
            status: SprintStatus::Idle,
            keystrokes: 0,
            mistakes: 0,
            final_wpm: 0,
            final_acc: 100,
            final_secs: 0.0,
            started_at: None,
            rng_state: nanos.max(1),
        };
        s.next_prompt();
        s.reposition(screen_w, screen_h);
        s
    }

    pub fn reposition(&mut self, screen_w: i32, screen_h: i32) {
        let w = SPRINT_WIDTH.min((screen_w - 40).max(200));
        let h = SPRINT_HEIGHT;
        let x = ((screen_w - w) / 2).max(0);
        let y = (screen_h - h - SPRINT_BOTTOM_MARGIN).max(crate::config::BAR_HEIGHT as i32 + 8);
        self.geometry = [x, y, w, h];
    }

    pub fn contains(&self, x: f64, y: f64) -> bool {
        if !self.visible {
            return false;
        }
        let [gx, gy, gw, gh] = self.geometry;
        x >= gx as f64 && x < (gx + gw) as f64 && y >= gy as f64 && y < (gy + gh) as f64
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.rng_state.max(1);
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.rng_state = x;
        x
    }

    /// Pick a fresh prompt and reset the in-memory run counters.
    pub fn next_prompt(&mut self) {
        let prev = self.prompt.clone();
        let mut chosen = PROMPTS[(self.next_u64() as usize) % PROMPTS.len()];
        if PROMPTS.len() > 1 && chosen == prev {
            chosen = PROMPTS[((self.next_u64() as usize) + 1) % PROMPTS.len()];
        }
        self.prompt = chosen.to_string();
        self.typed.clear();
        self.status = SprintStatus::Idle;
        self.keystrokes = 0;
        self.mistakes = 0;
        self.final_wpm = 0;
        self.final_acc = 100;
        self.final_secs = 0.0;
        self.started_at = None;
    }

    pub fn push_char(&mut self, ch: char, now: Instant) {
        if self.status == SprintStatus::Finished {
            return;
        }
        if !ch.is_ascii() || ch.is_ascii_control() {
            return;
        }
        if self.status == SprintStatus::Idle {
            self.status = SprintStatus::Running;
            self.started_at = Some(now);
        }
        let idx = self.typed.len();
        if idx >= self.prompt.len() {
            return;
        }
        self.keystrokes += 1;
        if let Some(expected) = self.prompt.as_bytes().get(idx) {
            if (ch as u8) != *expected {
                self.mistakes += 1;
            }
        }
        self.typed.push(ch);
        if self.typed.len() >= self.prompt.len() {
            self.final_secs = self.elapsed_secs(now).max(0.05);
            self.final_wpm = self.compute_wpm(self.final_secs);
            self.final_acc = self.compute_acc();
            self.status = SprintStatus::Finished;
        }
    }

    pub fn backspace(&mut self) {
        if self.status == SprintStatus::Running {
            self.typed.pop();
        }
    }

    pub fn elapsed_secs(&self, now: Instant) -> f32 {
        match self.status {
            SprintStatus::Idle => 0.0,
            SprintStatus::Finished => self.final_secs,
            SprintStatus::Running => self
                .started_at
                .map(|s| now.saturating_duration_since(s).as_secs_f32())
                .unwrap_or(0.0),
        }
    }

    pub fn live_wpm(&self, now: Instant) -> u32 {
        match self.status {
            SprintStatus::Idle => 0,
            SprintStatus::Finished => self.final_wpm,
            SprintStatus::Running => self.compute_wpm(self.elapsed_secs(now)),
        }
    }

    pub fn live_acc(&self) -> u32 {
        match self.status {
            SprintStatus::Finished => self.final_acc,
            _ => self.compute_acc(),
        }
    }

    fn compute_wpm(&self, secs: f32) -> u32 {
        if secs < 0.25 {
            return 0;
        }
        let correct = self
            .typed
            .bytes()
            .zip(self.prompt.bytes())
            .filter(|(a, b)| a == b)
            .count() as f32;
        ((correct / 5.0) / (secs / 60.0)).round() as u32
    }

    fn compute_acc(&self) -> u32 {
        if self.keystrokes == 0 {
            return 100;
        }
        let good = self.keystrokes.saturating_sub(self.mistakes);
        ((good as f32 / self.keystrokes as f32) * 100.0).round() as u32
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn typing_prompt_tracks_wpm_and_finishes_cleanly() {
        let start = Instant::now();
        let mut s = TypeSprintState::new(1920, 1080);
        s.prompt = "hello world".to_string();
        for (i, ch) in "hello world".chars().enumerate() {
            s.push_char(ch, start + Duration::from_millis(i as u64 * 120));
        }
        assert_eq!(s.status, SprintStatus::Finished);
        assert_eq!(s.final_acc, 100);
        assert!(s.final_wpm > 0);
        s.next_prompt();
        assert_eq!(s.status, SprintStatus::Idle);
        assert!(s.typed.is_empty());
    }

    #[test]
    fn mistakes_lower_accuracy_without_persisting_history() {
        let now = Instant::now();
        let mut s = TypeSprintState::new(1920, 1080);
        s.prompt = "abcd".to_string();
        s.push_char('a', now);
        s.push_char('x', now);
        s.backspace();
        s.push_char('b', now);
        assert_eq!(s.keystrokes, 3);
        assert_eq!(s.mistakes, 1);
        assert_eq!(s.live_acc(), 67);
    }
}
