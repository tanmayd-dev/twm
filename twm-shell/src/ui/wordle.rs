//! Endless Wallpaper Wordle (`twm-shell/src/ui/wordle.rs`)
//!
//! Lives on the left side of the desktop wallpaper (behind client windows).
//! Rules:
//! 1. 6 guess slots x 5 letters.
//! 2. When a word is guessed correctly, the last 3 guesses slide up and become
//!    the first 3 guesses (locked / unchangeable), a new target word is assigned,
//!    those carried-over guesses are re-evaluated against the new target, and play
//!    continues as if 3 guesses have already been used.
//! 3. Standard NYT Wordle evaluation (exact two-pass duplicate handling) and
//!    dictionary allowlist (2,315 answers + 10,657 additional allowed guesses).

use serde::{Deserialize, Serialize};
use std::sync::OnceLock;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

pub const WORD_LEN: usize = 5;
pub const MAX_ROWS: usize = 6;
pub const CARRY_OVER_ROWS: usize = 2;
/// Minimum clue score required from carried-over rows against the next target word
/// (each unique green position = 2, each unique yellow letter = 1).
pub const MIN_CARRY_CLUE_SCORE: u32 = 3;

pub const CARD_WIDTH: i32 = 324;
pub const CARD_HEIGHT: i32 = 524;
pub const CARD_MARGIN_LEFT: i32 = 56;
pub const TILE_SIZE: i32 = 52;
pub const TILE_GAP: i32 = 6;
pub const PAD_X: i32 = 20;
pub const PAD_TOP: i32 = 18;
pub const HEADER_HEIGHT: i32 = 42;
pub const STATUS_HEIGHT: i32 = 30;
pub const KEYBOARD_TOP_GAP: i32 = 10;

pub const SLIDE_ANIM_MS: f32 = 380.0;
pub const SHAKE_ANIM_MS: f32 = 280.0;
pub const REVEAL_ANIM_MS: f32 = 260.0;

fn ordinal(pos_zero_based: usize) -> &'static str {
    match pos_zero_based {
        0 => "1ST",
        1 => "2ND",
        2 => "3RD",
        3 => "4TH",
        4 => "5TH",
        _ => "NEXT",
    }
}

/// Validates NYT Wordle **Hard Mode** rules against all prior rows (including locked rows):
/// 1. Any green (`Correct`) letter must remain in the exact same position.
/// 2. Any yellow (`Present`) or green (`Correct`) letter count from a prior row must be
///    present in the new guess.
pub fn check_hard_mode(prior_rows: &[WordleRow], guess: &str) -> Result<(), String> {
    let gb = guess.as_bytes();
    let mut guess_counts = [0u8; 26];
    for &b in gb {
        if b.is_ascii_lowercase() {
            guess_counts[(b - b'a') as usize] += 1;
        }
    }

    // 1. Exact green position constraints first (matches NYT priority).
    for row in prior_rows {
        let rb = row.word.as_bytes();
        for i in 0..WORD_LEN {
            if row.states[i] == TileState::Correct && gb[i] != rb[i] {
                return Err(format!(
                    "{} MUST BE {}",
                    ordinal(i),
                    rb[i].to_ascii_uppercase() as char
                ));
            }
        }
    }

    // 2. Minimum required letter counts (green + yellow) from each prior row.
    for row in prior_rows {
        let rb = row.word.as_bytes();
        let mut required = [0u8; 26];
        for i in 0..WORD_LEN {
            if matches!(row.states[i], TileState::Correct | TileState::Present) {
                let idx = (rb[i] - b'a') as usize;
                if idx < 26 {
                    required[idx] += 1;
                }
            }
        }
        for (idx, &need) in required.iter().enumerate() {
            if need > 0 && guess_counts[idx] < need {
                let ch = (b'A' + idx as u8) as char;
                return if need == 1 {
                    Err(format!("MUST INCLUDE {}", ch))
                } else {
                    Err(format!("MUST INCLUDE {}X {}", need, ch))
                };
            }
        }
    }

    Ok(())
}

static ANSWERS_RAW: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../assets/wordle-answers.txt"
));
static ALLOWED_RAW: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../assets/wordle-allowed.txt"
));

struct WordleDict {
    answers: Vec<&'static str>,
    allowed: Vec<&'static str>,
}

fn dict() -> &'static WordleDict {
    static DICT: OnceLock<WordleDict> = OnceLock::new();
    DICT.get_or_init(|| {
        let answers: Vec<&'static str> = ANSWERS_RAW
            .lines()
            .filter(|l| l.len() == WORD_LEN)
            .collect();
        let allowed: Vec<&'static str> = ALLOWED_RAW
            .lines()
            .filter(|l| l.len() == WORD_LEN)
            .collect();
        WordleDict { answers, allowed }
    })
}

/// Returns `true` if `word` (lowercase ASCII) is in the NYT Wordle allowlist.
pub fn is_valid_guess(word: &str) -> bool {
    if word.len() != WORD_LEN || !word.bytes().all(|b| b.is_ascii_lowercase()) {
        return false;
    }
    let d = dict();
    d.answers.binary_search(&word).is_ok() || d.allowed.binary_search(&word).is_ok()
}

/// Standard NYT Wordle two-pass tile evaluation (exact duplicate letter handling).
pub fn evaluate_guess(target: &str, guess: &str) -> [TileState; WORD_LEN] {
    let tb = target.as_bytes();
    let gb = guess.as_bytes();
    let mut result = [TileState::Absent; WORD_LEN];
    let mut remaining = [0u8; 26];

    // Pass 1: exact positional matches -> Correct; count unmatched target letters.
    for i in 0..WORD_LEN {
        if gb[i] == tb[i] {
            result[i] = TileState::Correct;
        } else {
            let idx = (tb[i] - b'a') as usize;
            if idx < 26 {
                remaining[idx] += 1;
            }
        }
    }

    // Pass 2: remaining letters present elsewhere -> Present.
    for i in 0..WORD_LEN {
        if result[i] == TileState::Correct {
            continue;
        }
        let idx = (gb[i] - b'a') as usize;
        if idx < 26 && remaining[idx] > 0 {
            result[i] = TileState::Present;
            remaining[idx] -= 1;
        }
    }

    result
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Hash)]
pub enum TileState {
    Empty,
    Pending,
    Absent,
    Present,
    Correct,
}

impl TileState {
    /// Precedence for mini keyboard display: Correct > Present > Absent > Empty.
    pub fn rank(self) -> u8 {
        match self {
            TileState::Empty | TileState::Pending => 0,
            TileState::Absent => 1,
            TileState::Present => 2,
            TileState::Correct => 3,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WordleRow {
    pub word: String,
    pub states: [TileState; WORD_LEN],
    /// True for carried-over guesses from the previous solved word (unchangeable).
    pub locked: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum WordleStatus {
    Playing,
    Lost,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WordleState {
    pub visible: bool,
    pub focused: bool,
    pub geometry: [i32; 4],
    pub target: String,
    pub rows: Vec<WordleRow>,
    pub current_input: String,
    pub streak: u32,
    pub best_streak: u32,
    pub solved_total: u32,
    pub status: WordleStatus,
    pub message: Option<String>,
    pub last_answer: Option<String>,
    #[serde(skip)]
    rng_state: u64,
    /// When the last 3 guesses slid up into rows 0..3.
    #[serde(skip)]
    pub slide_started_at: Option<Instant>,
    /// Row index delta the carried-over rows slid up from (e.g. 3 when rows 3..6 slid to 0..3).
    #[serde(skip)]
    pub slide_from_offset: f32,
    /// When an invalid submission triggered a horizontal shake.
    #[serde(skip)]
    pub shake_started_at: Option<Instant>,
    /// When the card started sliding in (show) or out (hide).
    #[serde(skip)]
    pub reveal_started_at: Option<Instant>,
    /// True if currently sliding/settled visible, false if hiding to the left.
    #[serde(skip)]
    pub reveal_target_open: bool,
    /// Last message timestamp (so transient error/win hints stay visible).
    #[serde(skip)]
    pub message_at: Option<Instant>,
}

impl Default for WordleState {
    fn default() -> Self {
        Self::new(1920, 1080)
    }
}

impl WordleState {
    pub fn new(screen_w: i32, screen_h: i32) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0x9e37_79b9_7f4a_7c15);
        let seed = nanos ^ ((&nanos as *const u64 as usize) as u64).rotate_left(17) ^ 0x517cc1b727220a95;
        let mut s = Self {
            visible: false,
            focused: false,
            geometry: [CARD_MARGIN_LEFT, 120, CARD_WIDTH, CARD_HEIGHT],
            target: String::new(),
            rows: Vec::new(),
            current_input: String::new(),
            streak: 0,
            best_streak: 0,
            solved_total: 0,
            status: WordleStatus::Playing,
            message: None,
            last_answer: None,
            rng_state: seed.max(1),
            slide_started_at: None,
            slide_from_offset: 0.0,
            shake_started_at: None,
            reveal_started_at: None,
            reveal_target_open: false,
            message_at: None,
        };
        s.target = s.pick_next_target(&[]);
        s.reposition(screen_w, screen_h);
        s
    }

    pub fn reposition(&mut self, screen_w: i32, screen_h: i32) {
        let bar_h = crate::config::BAR_HEIGHT as i32;
        let usable_h = (screen_h - bar_h).max(1);
        let x = CARD_MARGIN_LEFT.min((screen_w - CARD_WIDTH).max(0));
        let y = (bar_h + (usable_h - CARD_HEIGHT) / 2).max(bar_h + 8);
        self.geometry = [x, y, CARD_WIDTH, CARD_HEIGHT];
    }

    pub fn show(&mut self) {
        if !self.visible {
            self.visible = true;
            self.reveal_target_open = true;
            self.reveal_started_at = Some(Instant::now());
        }
    }

    pub fn hide(&mut self) {
        if self.visible {
            self.visible = false;
            self.focused = false;
            self.reveal_target_open = false;
            self.reveal_started_at = Some(Instant::now());
        }
    }

    pub fn reveal_and_focus(&mut self) {
        self.show();
        self.focused = true;
    }

    /// 0.0 = tucked off-screen to the left, 1.0 = fully revealed at `geometry[0]`.
    pub fn reveal_progress(&self, now: Instant) -> f32 {
        let Some(start) = self.reveal_started_at else {
            return if self.visible { 1.0 } else { 0.0 };
        };
        let elapsed_ms = now.saturating_duration_since(start).as_secs_f32() * 1000.0;
        let t = (elapsed_ms / REVEAL_ANIM_MS).clamp(0.0, 1.0);
        let eased = 1.0 - (1.0 - t).powi(3);
        if self.visible {
            eased
        } else {
            1.0 - eased
        }
    }

    /// True if the card should still be drawn (visible OR animating out).
    pub fn should_draw(&self, now: Instant) -> bool {
        self.visible || self.reveal_progress(now) > 0.001
    }

    pub fn toggle(&mut self) {
        if self.visible {
            self.hide();
        } else {
            self.show();
        }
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

    fn pick_next_target(&mut self, exclude: &[String]) -> String {
        self.pick_next_target_with_clues(exclude, &[])
    }

    fn clue_score(target: &str, carried: &[String]) -> u32 {
        let mut green_pos = [false; WORD_LEN];
        let mut yellow_letters = [false; 26];
        for w in carried {
            let states = evaluate_guess(target, w);
            let wb = w.as_bytes();
            for i in 0..WORD_LEN {
                match states[i] {
                    TileState::Correct => green_pos[i] = true,
                    TileState::Present => {
                        let idx = (wb[i] - b'a') as usize;
                        if idx < 26 {
                            yellow_letters[idx] = true;
                        }
                    }
                    _ => {}
                }
            }
        }
        let greens = green_pos.iter().filter(|&&g| g).count() as u32;
        let yellows = yellow_letters.iter().filter(|&&y| y).count() as u32;
        greens * 2 + yellows
    }

    fn pick_next_target_with_clues(&mut self, exclude: &[String], carried: &[String]) -> String {
        let answers = &dict().answers;
        if answers.is_empty() {
            return "crane".to_string();
        }
        let mut fallback = None;
        for _ in 0..512 {
            let idx = (self.next_u64() as usize) % answers.len();
            let candidate = answers[idx];
            if exclude.iter().any(|w| w == candidate) {
                continue;
            }
            if fallback.is_none() {
                fallback = Some(candidate);
            }
            if carried.is_empty() || Self::clue_score(candidate, carried) >= MIN_CARRY_CLUE_SCORE {
                return candidate.to_string();
            }
        }
        fallback.unwrap_or(answers[0]).to_string()
    }

    /// Push a single ASCII letter (`a`..=`z`).
    pub fn push_char(&mut self, ch: char) {
        if self.status != WordleStatus::Playing {
            return;
        }
        let lower = ch.to_ascii_lowercase();
        if !lower.is_ascii_lowercase() {
            return;
        }
        if self.current_input.len() < WORD_LEN && self.rows.len() < MAX_ROWS {
            self.current_input.push(lower);
            self.message = None;
        }
    }

    /// Remove the last typed letter.
    pub fn backspace(&mut self) {
        if self.status != WordleStatus::Playing {
            return;
        }
        self.current_input.pop();
        self.message = None;
    }

    /// Start a fresh 6-slot game (resets streak, clears locked rows).
    pub fn reset_game(&mut self) {
        let prev = self.target.clone();
        self.rows.clear();
        self.current_input.clear();
        self.streak = 0;
        self.status = WordleStatus::Playing;
        self.last_answer = None;
        self.message = None;
        self.slide_started_at = None;
        self.slide_from_offset = 0.0;
        self.shake_started_at = None;
        self.target = self.pick_next_target(&[prev]);
    }

    /// Submit the current guess (or restart after a loss).
    /// Returns `true` if state changed.
    pub fn submit(&mut self, now: Instant) -> bool {
        if self.status == WordleStatus::Lost {
            self.reset_game();
            return true;
        }
        if self.current_input.len() != WORD_LEN {
            self.set_message("NOT ENOUGH LETTERS", now);
            self.shake_started_at = Some(now);
            return true;
        }
        let guess = self.current_input.clone();
        if !is_valid_guess(&guess) {
            self.set_message("NOT IN WORD LIST", now);
            self.shake_started_at = Some(now);
            return true;
        }
        if let Err(err) = check_hard_mode(&self.rows, &guess) {
            self.set_message(&err, now);
            self.shake_started_at = Some(now);
            return true;
        }
        self.submit_valid_guess(guess, now);
        true
    }

    fn submit_valid_guess(&mut self, guess: String, now: Instant) {
        let states = evaluate_guess(&self.target, &guess);
        let won = states.iter().all(|&s| s == TileState::Correct);
        self.current_input.clear();
        self.rows.push(WordleRow {
            word: guess,
            states,
            locked: false,
        });

        if won {
            self.solved_total += 1;
            self.streak += 1;
            if self.streak > self.best_streak {
                self.best_streak = self.streak;
            }
            let prev_target = self.target.clone();
            let total = self.rows.len();
            let start = total.saturating_sub(CARRY_OVER_ROWS);
            let carried_words: Vec<String> = self.rows[start..]
                .iter()
                .map(|r| r.word.clone())
                .collect();

            let mut exclude = carried_words.clone();
            exclude.push(prev_target);
            let next_target = self.pick_next_target_with_clues(&exclude, &carried_words);

            let new_rows: Vec<WordleRow> = carried_words
                .into_iter()
                .map(|w| {
                    let s = evaluate_guess(&next_target, &w);
                    WordleRow {
                        word: w,
                        states: s,
                        locked: true,
                    }
                })
                .collect();

            self.rows = new_rows;
            self.target = next_target;
            self.slide_from_offset = start as f32;
            self.slide_started_at = if start > 0 { Some(now) } else { None };
            self.set_message(&format!("NICE! +1  (STREAK {})", self.streak), now);
        } else if self.rows.len() >= MAX_ROWS {
            let ans = self.target.to_ascii_uppercase();
            self.last_answer = Some(ans.clone());
            self.status = WordleStatus::Lost;
            self.set_message(&format!("{} - ENTER TO RETRY", ans), now);
        } else {
            self.message = None;
        }
    }

    fn set_message(&mut self, msg: &str, now: Instant) {
        self.message = Some(msg.to_string());
        self.message_at = Some(now);
    }

    /// Best known tile state for each ASCII letter `a`..=`z` (for mini keyboard).
    pub fn letter_states(&self) -> [TileState; 26] {
        let mut states = [TileState::Empty; 26];
        for row in &self.rows {
            for (i, b) in row.word.bytes().enumerate() {
                if b.is_ascii_lowercase() {
                    let idx = (b - b'a') as usize;
                    if row.states[i].rank() > states[idx].rank() {
                        states[idx] = row.states[i];
                    }
                }
            }
        }
        states
    }

    /// Current vertical slide offset (in rows, decaying to 0.0) for carried-over rows.
    pub fn slide_row_offset(&self, now: Instant) -> f32 {
        let Some(start) = self.slide_started_at else {
            return 0.0;
        };
        let elapsed_ms = now.saturating_duration_since(start).as_secs_f32() * 1000.0;
        if elapsed_ms >= SLIDE_ANIM_MS {
            return 0.0;
        }
        let t = (elapsed_ms / SLIDE_ANIM_MS).clamp(0.0, 1.0);
        // Ease-out cubic.
        let eased = 1.0 - (1.0 - t).powi(3);
        self.slide_from_offset * (1.0 - eased)
    }

    /// Current horizontal shake offset (in px) for the active row on invalid guess.
    pub fn shake_offset_x(&self, now: Instant) -> i32 {
        let Some(start) = self.shake_started_at else {
            return 0;
        };
        let elapsed_ms = now.saturating_duration_since(start).as_secs_f32() * 1000.0;
        if elapsed_ms >= SHAKE_ANIM_MS {
            return 0;
        }
        let t = (elapsed_ms / SHAKE_ANIM_MS).clamp(0.0, 1.0);
        let decay = 1.0 - t;
        ((t * std::f32::consts::PI * 6.0).sin() * 6.0 * decay).round() as i32
    }

    /// True if a slide, shake, or reveal animation is currently running.
    pub fn is_animating(&self, now: Instant) -> bool {
        if let Some(start) = self.slide_started_at {
            if now.saturating_duration_since(start).as_secs_f32() * 1000.0 < SLIDE_ANIM_MS {
                return true;
            }
        }
        if let Some(start) = self.shake_started_at {
            if now.saturating_duration_since(start).as_secs_f32() * 1000.0 < SHAKE_ANIM_MS {
                return true;
            }
        }
        if let Some(start) = self.reveal_started_at {
            if now.saturating_duration_since(start).as_secs_f32() * 1000.0 < REVEAL_ANIM_MS {
                return true;
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dict_contains_common_words_and_rejects_junk() {
        assert!(is_valid_guess("crane"));
        assert!(is_valid_guess("aback"));
        assert!(is_valid_guess("aahed")); // allowed guess, not answer
        assert!(!is_valid_guess("zzzzz"));
        assert!(!is_valid_guess("hi"));
        assert!(!is_valid_guess("12345"));
    }

    #[test]
    fn evaluate_handles_duplicates_like_nyt() {
        // target ABBEY, guess KEBAB -> K:Absent, E:Present, B:Correct, A:Present, B:Present
        assert_eq!(
            evaluate_guess("abbey", "kebab"),
            [
                TileState::Absent,
                TileState::Present,
                TileState::Correct,
                TileState::Present,
                TileState::Present,
            ]
        );
        // target SPEED, guess EERIE -> E:Present, E:Present, R:Absent, I:Absent, E:Absent
        assert_eq!(
            evaluate_guess("speed", "eerie"),
            [
                TileState::Present,
                TileState::Present,
                TileState::Absent,
                TileState::Absent,
                TileState::Absent,
            ]
        );
        // target CRANE, guess CRANE -> all Correct
        assert_eq!(evaluate_guess("crane", "crane"), [TileState::Correct; 5]);
    }

    #[test]
    fn win_slides_last_three_guesses_up_as_locked_and_assigns_new_word() {
        let now = Instant::now();
        let mut w = WordleState::new(1920, 1080);
        w.target = "crane".to_string();

        for g in ["audio", "stare", "crape", "crane"] {
            w.current_input = g.to_string();
            assert!(w.submit(now));
        }

        assert_eq!(w.solved_total, 1);
        assert_eq!(w.streak, 1);
        assert_eq!(w.rows.len(), 2);
        assert_eq!(w.rows[0].word, "crape");
        assert_eq!(w.rows[1].word, "crane");
        assert!(w.rows.iter().all(|r| r.locked));
        assert_ne!(w.target, "crane");
        assert_ne!(w.target, "crape");
        assert!(
            WordleState::clue_score(&w.target, &["crape".to_string(), "crane".to_string()])
                >= MIN_CARRY_CLUE_SCORE
        );
        // Carried-over rows must be re-evaluated against the new target.
        for r in &w.rows {
            assert_eq!(r.states, evaluate_guess(&w.target, &r.word));
        }
        assert!(w.slide_started_at.is_some());
        assert_eq!(w.slide_from_offset, 2.0);
    }

    #[test]
    fn hard_mode_enforces_green_positions_and_yellow_inclusions() {
        let now = Instant::now();
        let mut w = WordleState::new(1920, 1080);
        w.target = "crane".to_string();
        // Guess "trace": T:Absent, R:Correct(pos 1), A:Correct(pos 2), C:Present, E:Correct(pos 4)
        w.current_input = "trace".to_string();
        w.submit(now);
        assert_eq!(w.rows.len(), 1);

        // Moving R out of 2nd position must fail.
        w.current_input = "audio".to_string();
        w.submit(now);
        assert_eq!(w.rows.len(), 1);
        assert_eq!(w.message.as_deref(), Some("2ND MUST BE R"));

        // Keeping R, A, E in position but dropping yellow C must fail.
        w.current_input = "frame".to_string();
        w.submit(now);
        assert_eq!(w.rows.len(), 1);
        assert_eq!(w.message.as_deref(), Some("MUST INCLUDE C"));

        // Satisfying all greens + yellow succeeds.
        w.current_input = "crane".to_string();
        w.submit(now);
        assert_eq!(w.solved_total, 1);
    }

    #[test]
    fn hard_mode_enforces_locked_carried_over_rows() {
        let prior = vec![WordleRow {
            word: "abbey".to_string(),
            states: evaluate_guess("babes", "abbey"),
            // a:Present, b:Present, b:Correct(2), e:Correct(3), y:Absent
            locked: true,
        }];
        assert!(check_hard_mode(&prior, "babes").is_ok());
        // Missing one of the two B's (one green + one yellow) must fail.
        let err = check_hard_mode(&prior, "caber").unwrap_err();
        assert_eq!(err, "MUST INCLUDE 2X B");
    }

    #[test]
    fn starts_hidden_and_reveals_with_focus() {
        let mut w = WordleState::new(1920, 1080);
        assert!(!w.visible);
        assert!(!w.focused);
        w.reveal_and_focus();
        assert!(w.visible);
        assert!(w.focused);
        w.hide();
        assert!(!w.visible);
        assert!(!w.focused);
    }

    #[test]
    fn win_in_fewer_than_three_carries_all_guesses() {
        let now = Instant::now();
        let mut w = WordleState::new(1920, 1080);
        w.target = "crane".to_string();
        w.current_input = "stare".to_string();
        w.submit(now);
        w.current_input = "crane".to_string();
        w.submit(now);

        assert_eq!(w.rows.len(), 2);
        assert!(w.rows.iter().all(|r| r.locked));
        assert_eq!(w.rows[0].word, "stare");
        assert_eq!(w.rows[1].word, "crane");
    }

    #[test]
    fn invalid_word_does_not_consume_slot() {
        let now = Instant::now();
        let mut w = WordleState::new(1920, 1080);
        w.current_input = "zzzzz".to_string();
        w.submit(now);
        assert_eq!(w.rows.len(), 0);
        assert_eq!(w.message.as_deref(), Some("NOT IN WORD LIST"));
        assert!(w.shake_started_at.is_some());
    }

    #[test]
    fn six_wrong_guesses_loses_and_enter_restarts() {
        let now = Instant::now();
        let mut w = WordleState::new(1920, 1080);
        w.target = "crane".to_string();
        for _ in 0..6 {
            w.current_input = "audio".to_string();
            w.submit(now);
        }
        assert_eq!(w.status, WordleStatus::Lost);
        assert_eq!(w.last_answer.as_deref(), Some("CRANE"));
        // Next submit restarts fresh.
        w.submit(now);
        assert_eq!(w.status, WordleStatus::Playing);
        assert_eq!(w.rows.len(), 0);
        assert_eq!(w.streak, 0);
    }
}
