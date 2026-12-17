//! Spotlight HUD (`twm-shell/src/ui/spotlight.rs`)
//!
//! Modal floating overlay centered on screen (`[x, y, 600, 320]`).
//! Triggered via `twmctl spotlight show|hide|toggle|query "<text>"` or `Super+Shift+P`.
//! Filters installed XDG `.desktop` applications, active windows, and evaluates math expressions.

use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::Path;
use std::sync::OnceLock;

/// Matching candidate returned by Spotlight query.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SpotlightCandidate {
    pub name: String,
    pub kind: String, // "application", "window", "calculator"
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exec: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// Static catalog item for installed applications.
#[derive(Debug, Clone)]
pub struct AppEntry {
    pub name: String,
    pub exec: String,
    pub description: String,
    pub search_blob: String,
}

pub const BUILTIN_CATALOG: &[(&str, &str, &str)] = &[
    ("Foot Terminal", "foot", "Fast, lightweight Wayland terminal emulator"),
    ("Zen Browser", "zen-browser", "Focused and extensible modern web browser"),
    ("Files", "nautilus", "File manager and directory browser"),
    ("Krita", "krita", "Digital painting and creative sketching studio"),
    ("Steam", "steam", "Gaming platform and Proton runner"),
    ("PineconeMC", "pineconemc", "Voxel game sandbox client"),
    ("Htop", "foot -e htop", "Interactive system process viewer"),
];

static DESKTOP_CATALOG: OnceLock<Vec<AppEntry>> = OnceLock::new();

fn clean_exec_field(raw: &str) -> String {
    let mut out = Vec::new();
    for tok in raw.split_whitespace() {
        if tok.starts_with('%') && tok.len() == 2 {
            continue;
        }
        out.push(tok);
    }
    out.join(" ")
}

fn scan_desktop_dir(dir: &Path, seen: &mut HashSet<String>, out: &mut Vec<AppEntry>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("desktop") {
            continue;
        }
        let Ok(content) = std::fs::read_to_string(&path) else {
            continue;
        };
        let mut in_entry = false;
        let mut name = None;
        let mut exec = None;
        let mut comment = None;
        let mut keywords = None;
        let mut no_display = false;
        let mut hidden = false;
        let mut entry_type = String::new();

        for line in content.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with('[') {
                in_entry = trimmed == "[Desktop Entry]";
                continue;
            }
            if !in_entry || trimmed.starts_with('#') {
                continue;
            }
            if let Some((k, v)) = trimmed.split_once('=') {
                match k.trim() {
                    "Type" => entry_type = v.trim().to_string(),
                    "Name" if name.is_none() => name = Some(v.trim().to_string()),
                    "Exec" if exec.is_none() => exec = Some(clean_exec_field(v.trim())),
                    "Comment" if comment.is_none() => comment = Some(v.trim().to_string()),
                    "Keywords" if keywords.is_none() => keywords = Some(v.trim().to_string()),
                    "NoDisplay" => no_display = v.trim().eq_ignore_ascii_case("true"),
                    "Hidden" => hidden = v.trim().eq_ignore_ascii_case("true"),
                    _ => {}
                }
            }
        }
        if no_display || hidden || (!entry_type.is_empty() && entry_type != "Application") {
            continue;
        }
        if let (Some(name), Some(exec)) = (name, exec) {
            if exec.is_empty() || !seen.insert(name.to_ascii_lowercase()) {
                continue;
            }
            let desc = comment.unwrap_or_else(|| exec.clone());
            let kw = keywords.unwrap_or_default();
            let search_blob = format!(
                "{} {} {} {}",
                name.to_ascii_lowercase(),
                exec.to_ascii_lowercase(),
                desc.to_ascii_lowercase(),
                kw.to_ascii_lowercase()
            );
            out.push(AppEntry {
                name,
                exec,
                description: desc,
                search_blob,
            });
        }
    }
}

pub fn app_catalog() -> &'static [AppEntry] {
    DESKTOP_CATALOG.get_or_init(|| {
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        for &(name, exec, desc) in BUILTIN_CATALOG {
            seen.insert(name.to_ascii_lowercase());
            out.push(AppEntry {
                name: name.to_string(),
                exec: exec.to_string(),
                description: desc.to_string(),
                search_blob: format!(
                    "{} {} {}",
                    name.to_ascii_lowercase(),
                    exec.to_ascii_lowercase(),
                    desc.to_ascii_lowercase()
                ),
            });
        }
        if let Ok(home) = std::env::var("HOME") {
            scan_desktop_dir(
                &Path::new(&home).join(".local/share/applications"),
                &mut seen,
                &mut out,
            );
        }
        scan_desktop_dir(Path::new("/usr/local/share/applications"), &mut seen, &mut out);
        scan_desktop_dir(Path::new("/usr/share/applications"), &mut seen, &mut out);
        out
    })
}

/// State of the Spotlight HUD.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpotlightState {
    pub visible: bool,
    pub geometry: [i32; 4], // [x, y, 600, 320]
    pub query: String,
    pub candidates: Vec<SpotlightCandidate>,
    #[serde(default)]
    pub selected_index: usize,
}

#[inline]
fn contains_ignore_ascii_case(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() {
        return true;
    }
    if needle.len() > haystack.len() {
        return false;
    }
    haystack
        .windows(needle.len())
        .any(|w| w.eq_ignore_ascii_case(needle))
}

impl Default for SpotlightState {
    fn default() -> Self {
        Self::new(1920, 1080)
    }
}

impl SpotlightState {
    pub fn new(screen_w: i32, screen_h: i32) -> Self {
        let width = 600;
        let height = 320;
        let x = (screen_w - width) / 2;
        let y = (screen_h - height) / 2;

        SpotlightState {
            visible: false,
            geometry: [x, y, width, height],
            query: String::new(),
            candidates: Vec::new(),
            selected_index: 0,
        }
    }

    pub fn show(&mut self) {
        self.visible = true;
        self.selected_index = 0;
        if self.query.is_empty() && self.candidates.is_empty() {
            let _ = self.query("", &[]);
        }
    }

    pub fn hide(&mut self) {
        self.visible = false;
        self.query.clear();
        self.selected_index = 0;
    }

    pub fn toggle(&mut self) {
        if self.visible {
            self.hide();
        } else {
            self.show();
        }
    }

    pub fn select_next(&mut self) {
        if !self.candidates.is_empty() {
            self.selected_index = (self.selected_index + 1) % self.candidates.len();
        }
    }

    pub fn select_prev(&mut self) {
        if !self.candidates.is_empty() {
            self.selected_index =
                (self.selected_index + self.candidates.len() - 1) % self.candidates.len();
        }
    }

    pub fn selected_candidate(&self) -> Option<&SpotlightCandidate> {
        self.candidates
            .get(self.selected_index)
            .or_else(|| self.candidates.first())
    }

    /// Return the visible candidate index under pointer coordinates, if any.
    pub fn item_at(&self, px: f64, py: f64) -> Option<usize> {
        if !self.visible || self.candidates.is_empty() {
            return None;
        }
        let [sx, sy, sw, _] = self.geometry;
        if px < (sx + 14) as f64 || px >= (sx + sw - 14) as f64 || py < (sy + 64) as f64 {
            return None;
        }
        let max_rows = 6usize;
        let start_idx = self.selected_index.saturating_sub(max_rows - 1);
        let rel_y = py - (sy + 64) as f64;
        let row = (rel_y / 40.0).floor() as usize;
        if row >= max_rows || (rel_y % 40.0) >= 34.0 {
            return None;
        }
        let idx = start_idx + row;
        (idx < self.candidates.len()).then_some(idx)
    }

    pub fn input_char(&mut self, c: char, windows: &[crate::WindowEntry]) {
        self.query.push(c);
        self.refresh_candidates(windows);
    }

    pub fn backspace(&mut self, windows: &[crate::WindowEntry]) {
        self.query.pop();
        self.refresh_candidates(windows);
    }

    pub fn execute_selected(&mut self) {
        self.hide();
    }

    /// Process search query and return matching candidates.
    pub fn query(&mut self, text: &str, windows: &[crate::WindowEntry]) -> Vec<SpotlightCandidate> {
        self.query.clear();
        self.query.push_str(text);
        self.refresh_candidates(windows);
        self.candidates.clone()
    }

    fn refresh_candidates(&mut self, windows: &[crate::WindowEntry]) {
        self.selected_index = 0;
        let trimmed = self.query.trim();
        self.candidates.clear();

        // 1. Calculator evaluation
        if let Some(calc_val) = evaluate_calculator(trimmed) {
            let val_str = if calc_val.fract() == 0.0 && calc_val.abs() < 1e15 {
                format!("{}", calc_val as i64)
            } else {
                format!("{calc_val}")
            };
            self.candidates.push(SpotlightCandidate {
                description: Some(format!("{trimmed} = {val_str}")),
                name: val_str,
                kind: "calculator".to_string(),
                exec: None,
                id: None,
            });
        }

        // 2. Active Windows (prioritized when matching)
        let q_bytes = trimmed.as_bytes();
        let is_ascii = trimmed.is_ascii();
        let query_lower = if !is_ascii && !trimmed.is_empty() {
            trimmed.to_lowercase()
        } else {
            String::new()
        };

        for w in windows {
            let matches = if trimmed.is_empty() {
                true
            } else if is_ascii {
                // ASCII bytes (0x00..=0x7F) never collide with multi-byte UTF-8 sequences (0x80..=0xFF),
                // so byte-level ASCII case-insensitive search is exact and zero-allocation.
                contains_ignore_ascii_case(w.title.as_bytes(), q_bytes)
                    || contains_ignore_ascii_case(w.app_id.as_bytes(), q_bytes)
            } else {
                w.title.to_lowercase().contains(&query_lower)
                    || w.app_id.to_lowercase().contains(&query_lower)
            };
            if matches {
                self.candidates.push(SpotlightCandidate {
                    name: if w.title.is_empty() {
                        format!("Window #{}", w.id)
                    } else {
                        format!("{} (Window #{})", w.title, w.id)
                    },
                    kind: "window".to_string(),
                    exec: None,
                    id: Some(w.id),
                    description: Some(format!("app_id: {}, tag: {}", w.app_id, w.tag)),
                });
            }
        }

        // 3. Applications (exact prefix matches first, then substring)
        let catalog = app_catalog();
        let mut sub_indices = Vec::with_capacity(24);
        for (idx, app) in catalog.iter().enumerate() {
            if self.candidates.len() >= 24 {
                break;
            }
            if trimmed.is_empty()
                || (app.name.len() >= q_bytes.len()
                    && app.name.as_bytes()[..q_bytes.len()].eq_ignore_ascii_case(q_bytes))
            {
                self.candidates.push(SpotlightCandidate {
                    name: app.name.clone(),
                    kind: "application".to_string(),
                    exec: Some(app.exec.clone()),
                    id: None,
                    description: Some(app.description.clone()),
                });
            } else if contains_ignore_ascii_case(app.search_blob.as_bytes(), q_bytes) {
                sub_indices.push(idx);
            }
        }
        for idx in sub_indices {
            if self.candidates.len() >= 24 {
                break;
            }
            let app = &catalog[idx];
            self.candidates.push(SpotlightCandidate {
                name: app.name.clone(),
                kind: "application".to_string(),
                exec: Some(app.exec.clone()),
                id: None,
                description: Some(app.description.clone()),
            });
        }
    }
}

// ---------------------------------------------------------------------------
// Basic Calculator Expression Parser
// ---------------------------------------------------------------------------

#[derive(Debug, PartialEq, Clone)]
enum Token {
    Num(f64),
    Op(char),
}

fn tokenize(expr: &str) -> Option<Vec<Token>> {
    let clean = expr.trim().trim_start_matches('=').trim();
    if clean.is_empty() {
        return None;
    }
    if !clean.chars().any(|c| c.is_ascii_digit()) {
        return None;
    }
    if !clean
        .chars()
        .all(|c| c.is_ascii_digit() || c.is_whitespace() || "+-*/%().".contains(c))
    {
        return None;
    }

    let mut tokens = Vec::new();
    let mut chars = clean.chars().peekable();

    while let Some(&c) = chars.peek() {
        if c.is_whitespace() {
            chars.next();
        } else if c.is_ascii_digit() || c == '.' {
            let mut num_str = String::new();
            while let Some(&d) = chars.peek() {
                if d.is_ascii_digit() || d == '.' {
                    num_str.push(d);
                    chars.next();
                } else {
                    break;
                }
            }
            let n = num_str.parse::<f64>().ok()?;
            tokens.push(Token::Num(n));
        } else if "+-*/%()".contains(c) {
            tokens.push(Token::Op(c));
            chars.next();
        } else {
            return None;
        }
    }
    Some(tokens)
}

struct Parser<'a> {
    tokens: &'a [Token],
    pos: usize,
}

impl<'a> Parser<'a> {
    fn new(tokens: &'a [Token]) -> Self {
        Parser { tokens, pos: 0 }
    }

    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.pos)
    }

    fn next(&mut self) -> Option<&Token> {
        let tok = self.tokens.get(self.pos);
        if tok.is_some() {
            self.pos += 1;
        }
        tok
    }

    fn parse_expr(&mut self) -> Option<f64> {
        let mut val = self.parse_term()?;
        while let Some(Token::Op(op)) = self.peek() {
            if *op == '+' || *op == '-' {
                let op = *op;
                self.next();
                let rhs = self.parse_term()?;
                if op == '+' {
                    val += rhs;
                } else {
                    val -= rhs;
                }
            } else {
                break;
            }
        }
        Some(val)
    }

    fn parse_term(&mut self) -> Option<f64> {
        let mut val = self.parse_factor()?;
        while let Some(Token::Op(op)) = self.peek() {
            if *op == '*' || *op == '/' || *op == '%' {
                let op = *op;
                self.next();
                let rhs = self.parse_factor()?;
                if op == '*' {
                    val *= rhs;
                } else if op == '/' {
                    if rhs == 0.0 {
                        return None;
                    }
                    val /= rhs;
                } else if op == '%' {
                    if rhs == 0.0 {
                        return None;
                    }
                    val %= rhs;
                }
            } else {
                break;
            }
        }
        Some(val)
    }

    fn parse_factor(&mut self) -> Option<f64> {
        if let Some(Token::Op('+')) = self.peek() {
            self.next();
            self.parse_factor()
        } else if let Some(Token::Op('-')) = self.peek() {
            self.next();
            Some(-self.parse_factor()?)
        } else {
            self.parse_primary()
        }
    }

    fn parse_primary(&mut self) -> Option<f64> {
        match self.next()? {
            Token::Num(n) => Some(*n),
            Token::Op('(') => {
                let val = self.parse_expr()?;
                match self.next()? {
                    Token::Op(')') => Some(val),
                    _ => None,
                }
            }
            _ => None,
        }
    }
}

pub fn evaluate_calculator(expr: &str) -> Option<f64> {
    let tokens = tokenize(expr)?;
    let mut parser = Parser::new(&tokens);
    let result = parser.parse_expr()?;
    if parser.pos == tokens.len() {
        Some(result)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_calc_basic_arithmetic() {
        assert_eq!(evaluate_calculator("2 + 2"), Some(4.0));
        assert_eq!(evaluate_calculator("10 * 5"), Some(50.0));
        assert_eq!(evaluate_calculator("100 / 4"), Some(25.0));
        assert_eq!(evaluate_calculator("(4 + 6) * 3"), Some(30.0));
        assert_eq!(evaluate_calculator("2 + 3 * 4"), Some(14.0));
    }

    #[test]
    fn test_spotlight_query_calc_and_apps() {
        let mut spot = SpotlightState::new(1920, 1080);
        let res = spot.query("2 + 2", &[]);
        assert!(!res.is_empty());
        assert_eq!(res[0].kind, "calculator");
        assert_eq!(res[0].name, "4");

        let app_res = spot.query("foot", &[]);
        assert!(app_res.iter().any(|c| c.name == "Foot Terminal"));
    }
}
