//! Native Unokai Emoji & Unicode Symbol Picker (`Super+.`).
//! Selecting an item copies it directly to the Wayland clipboard.

use serde::{Deserialize, Serialize};

const PANEL_WIDTH: i32 = 460;
const HEADER_HEIGHT: i32 = 68;
const ROW_HEIGHT: i32 = 30;
const MAX_VISIBLE_ROWS: usize = 9;

#[derive(Debug, Clone, Copy)]
pub struct EmojiEntry {
    pub glyph: &'static str,
    pub code: &'static str,
    pub keywords: &'static str,
}

pub const EMOJI_CATALOG: &[EmojiEntry] = &[
    EmojiEntry { glyph: "—", code: "em-dash", keywords: "em dash emdash punctuation —" },
    EmojiEntry { glyph: "–", code: "en-dash", keywords: "en dash endash range –" },
    EmojiEntry { glyph: "…", code: "ellipsis", keywords: "dots ellipsis punctuation" },
    EmojiEntry { glyph: "→", code: "arrow-right", keywords: "arrow right next" },
    EmojiEntry { glyph: "←", code: "arrow-left", keywords: "arrow left back" },
    EmojiEntry { glyph: "↑", code: "arrow-up", keywords: "arrow up" },
    EmojiEntry { glyph: "↓", code: "arrow-down", keywords: "arrow down" },
    EmojiEntry { glyph: "•", code: "bullet", keywords: "bullet dot list" },
    EmojiEntry { glyph: "✓", code: "check", keywords: "check yes done tick" },
    EmojiEntry { glyph: "✗", code: "cross", keywords: "cross no fail x" },
    EmojiEntry { glyph: "★", code: "star", keywords: "star favorite" },
    EmojiEntry { glyph: "🔥", code: ":fire:", keywords: "fire hot lit flame" },
    EmojiEntry { glyph: "🚀", code: ":rocket:", keywords: "rocket launch ship deploy" },
    EmojiEntry { glyph: "✨", code: ":sparkles:", keywords: "sparkles magic clean" },
    EmojiEntry { glyph: "👍", code: ":+1:", keywords: "thumbs up yes ok like" },
    EmojiEntry { glyph: "👎", code: ":-1:", keywords: "thumbs down no dislike" },
    EmojiEntry { glyph: "😂", code: ":joy:", keywords: "laugh joy haha lol funny" },
    EmojiEntry { glyph: "😊", code: ":smile:", keywords: "smile happy blush" },
    EmojiEntry { glyph: "🙃", code: ":upside_down_face:", keywords: "upside down smile smiley flip sarcastic" },
    EmojiEntry { glyph: "😎", code: ":sunglasses:", keywords: "cool sunglasses" },
    EmojiEntry { glyph: "🤔", code: ":thinking:", keywords: "think hmm wonder" },
    EmojiEntry { glyph: "😅", code: ":sweat_smile:", keywords: "sweat nervous whew" },
    EmojiEntry { glyph: "😭", code: ":sob:", keywords: "cry sad sob" },
    EmojiEntry { glyph: "❤️", code: ":heart:", keywords: "heart love red" },
    EmojiEntry { glyph: "🎉", code: ":tada:", keywords: "party tada celebrate" },
    EmojiEntry { glyph: "⚡", code: ":zap:", keywords: "zap lightning fast power" },
    EmojiEntry { glyph: "🐛", code: ":bug:", keywords: "bug issue debug" },
    EmojiEntry { glyph: "🔒", code: ":lock:", keywords: "lock security private" },
    EmojiEntry { glyph: "🔑", code: ":key:", keywords: "key auth secret" },
    EmojiEntry { glyph: "💡", code: ":bulb:", keywords: "idea bulb light" },
    EmojiEntry { glyph: "📌", code: ":pin:", keywords: "pin pushpin note" },
    EmojiEntry { glyph: "🎮", code: ":game:", keywords: "game controller play" },
    EmojiEntry { glyph: "🎵", code: ":music:", keywords: "music note audio" },
    EmojiEntry { glyph: "🌐", code: ":globe:", keywords: "web globe browser internet" },
    EmojiEntry { glyph: "💬", code: ":chat:", keywords: "chat message speech" },
    EmojiEntry { glyph: "⚠️", code: ":warn:", keywords: "warning alert caution" },
    EmojiEntry { glyph: "✅", code: ":white_check:", keywords: "check green pass ok" },
];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EmojiPickerState {
    pub visible: bool,
    pub query: String,
    pub selected_index: usize,
    pub geometry: [i32; 4],
}

impl Default for EmojiPickerState {
    fn default() -> Self {
        Self::new(1920, 1080)
    }
}

impl EmojiPickerState {
    pub fn new(output_w: i32, output_h: i32) -> Self {
        let mut s = Self {
            visible: false,
            query: String::new(),
            selected_index: 0,
            geometry: [0, 0, PANEL_WIDTH, HEADER_HEIGHT + ROW_HEIGHT * 6],
        };
        s.reposition(output_w, output_h);
        s
    }

    pub fn open(&mut self, output_w: i32, output_h: i32) {
        self.visible = true;
        self.query.clear();
        self.selected_index = 0;
        self.reposition(output_w, output_h);
    }

    pub fn hide(&mut self) {
        self.visible = false;
        self.query.clear();
        self.selected_index = 0;
    }

    pub fn toggle(&mut self, output_w: i32, output_h: i32) {
        if self.visible {
            self.hide();
        } else {
            self.open(output_w, output_h);
        }
    }

    pub fn filtered(&self) -> Vec<&'static EmojiEntry> {
        let q = self.query.trim().to_ascii_lowercase();
        if q.is_empty() {
            return EMOJI_CATALOG.iter().collect();
        }
        EMOJI_CATALOG
            .iter()
            .filter(|e| e.code.contains(&q) || e.keywords.contains(&q))
            .collect()
    }

    pub fn reposition(&mut self, output_w: i32, output_h: i32) {
        let count = self.filtered().len().clamp(1, MAX_VISIBLE_ROWS);
        let w = PANEL_WIDTH.min((output_w - 40).max(280));
        let h = (HEADER_HEIGHT + count as i32 * ROW_HEIGHT + 12).min((output_h - 40).max(180));
        let x = ((output_w - w) / 2).max(0);
        let y = ((output_h - h) / 2).max(0);
        self.geometry = [x, y, w, h];
        let total = self.filtered().len();
        if total == 0 {
            self.selected_index = 0;
        } else if self.selected_index >= total {
            self.selected_index = total - 1;
        }
    }

    pub fn input_char(&mut self, c: char, output_w: i32, output_h: i32) {
        self.query.push(c);
        self.selected_index = 0;
        self.reposition(output_w, output_h);
    }

    pub fn backspace(&mut self, output_w: i32, output_h: i32) -> bool {
        if self.query.pop().is_some() {
            self.selected_index = 0;
            self.reposition(output_w, output_h);
            true
        } else {
            false
        }
    }

    pub fn move_selection(&mut self, delta: isize) {
        let len = self.filtered().len();
        if len == 0 {
            self.selected_index = 0;
            return;
        }
        let cur = self.selected_index as isize;
        self.selected_index = (cur + delta).rem_euclid(len as isize) as usize;
    }

    pub fn confirm(&mut self) -> Option<&'static str> {
        let glyph = self.filtered().get(self.selected_index).map(|e| e.glyph)?;
        self.hide();
        Some(glyph)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn emoji_picker_filters_and_selects_em_dash() {
        let mut ep = EmojiPickerState::new(1920, 1080);
        ep.open(1920, 1080);
        for c in "emdash".chars() {
            ep.input_char(c, 1920, 1080);
        }
        assert_eq!(ep.confirm(), Some("—"));
        assert!(!ep.visible);
    }
}
