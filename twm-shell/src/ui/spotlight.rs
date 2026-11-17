//! Spotlight HUD (`twm-shell/src/ui/spotlight.rs`)
//!
//! Modal floating overlay centered on screen (`[x, y, 600, 320]`).
//! Triggered via `twmctl spotlight show|hide|toggle|query "<text>"`.
//! Filters applications, active windows, and evaluates calculator expressions.

use serde::{Deserialize, Serialize};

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
    pub name: &'static str,
    pub exec: &'static str,
    pub description: &'static str,
}

pub const APP_CATALOG: &[AppEntry] = &[
    AppEntry {
        name: "Foot Terminal",
        exec: "foot",
        description: "Fast, lightweight Wayland terminal emulator",
    },
    AppEntry {
        name: "Zen Browser",
        exec: "zen",
        description: "Focused and extensible modern web browser",
    },
    AppEntry {
        name: "Files",
        exec: "files",
        description: "File manager and directory browser",
    },
    AppEntry {
        name: "Krita",
        exec: "krita",
        description: "Digital painting and creative sketching studio",
    },
    AppEntry {
        name: "Steam",
        exec: "steam",
        description: "Gaming platform and Proton runner",
    },
    AppEntry {
        name: "PineconeMC",
        exec: "pineconemc",
        description: "Voxel game sandbox client",
    },
    AppEntry {
        name: "Htop",
        exec: "htop",
        description: "Interactive system process viewer",
    },
];

/// State of the Spotlight HUD.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpotlightState {
    pub visible: bool,
    pub geometry: [i32; 4], // [x, y, 600, 320]
    pub query: String,
    pub candidates: Vec<SpotlightCandidate>,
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

    pub fn input_char(&mut self, c: char, windows: &[crate::WindowEntry]) {
        self.query.push(c);
        let q = self.query.clone();
        self.query(&q, windows);
    }

    pub fn backspace(&mut self, windows: &[crate::WindowEntry]) {
        self.query.pop();
        let q = self.query.clone();
        self.query(&q, windows);
    }

    pub fn execute_selected(&mut self) {
        self.hide();
    }

    /// Process search query and return matching candidates.
    pub fn query(&mut self, text: &str, windows: &[crate::WindowEntry]) -> Vec<SpotlightCandidate> {
        self.query = text.to_string();
        let trimmed = text.trim();
        let mut results = Vec::new();

        // 1. Calculator evaluation
        if let Some(calc_val) = evaluate_calculator(trimmed) {
            let val_str = if calc_val.fract() == 0.0 && calc_val.abs() < 1e15 {
                format!("{}", calc_val as i64)
            } else {
                format!("{calc_val}")
            };
            results.push(SpotlightCandidate {
                name: val_str.clone(),
                kind: "calculator".to_string(),
                exec: None,
                id: None,
                description: Some(format!("{trimmed} = {val_str}")),
            });
        }

        let query_lower = trimmed.to_lowercase();

        // 2. Applications
        for app in APP_CATALOG {
            if query_lower.is_empty()
                || app.name.to_lowercase().contains(&query_lower)
                || app.exec.to_lowercase().contains(&query_lower)
            {
                results.push(SpotlightCandidate {
                    name: app.name.to_string(),
                    kind: "application".to_string(),
                    exec: Some(app.exec.to_string()),
                    id: None,
                    description: Some(app.description.to_string()),
                });
            }
        }

        // 3. Active Windows
        for w in windows {
            if query_lower.is_empty()
                || w.title.to_lowercase().contains(&query_lower)
                || w.app_id.to_lowercase().contains(&query_lower)
            {
                results.push(SpotlightCandidate {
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

        self.candidates = results.clone();
        results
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
    // Must contain at least one digit and only valid characters
    if !clean.chars().any(|c| c.is_ascii_digit()) {
        return None;
    }
    if !clean.chars().all(|c| c.is_ascii_digit() || c.is_whitespace() || "+-*/%().".contains(c)) {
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

    // expr = term (( '+' | '-' ) term)*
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

    // term = factor (( '*' | '/' | '%' ) factor)*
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

    // factor = unary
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

    // primary = Num | '(' expr ')'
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
