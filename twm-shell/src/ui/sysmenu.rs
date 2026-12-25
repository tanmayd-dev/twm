//! Native twm Menu & System Menu overlay (`twm-shell/src/ui/sysmenu.rs`)
//!
//! Centered Unokai-themed compositor overlay supporting:
//! - Built-in system actions (`Super+BackSpace` / `twmctl sysmenu`)
//! - Arbitrary nested submenus (`MenuAction::Submenu`)
//! - Dynamic command-driven submenus (`MenuAction::DynamicList`, e.g. `mod n -> project -> ls ~/.local/src -> tim`)

use serde::{Deserialize, Serialize};
use std::process::Command;

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum MenuAction {
    /// Built-in compositor action dispatched by `SysMenuItem.id`.
    #[default]
    Builtin,
    /// Execute a shell command via `sh -c`.
    Exec { command: String },
    /// Launch inside the compositor terminal (`footclient` / `foot`).
    Terminal { args: String },
    /// Push a static nested submenu onto the menu stack.
    Submenu {
        title: String,
        items: Vec<SysMenuItem>,
    },
    /// Run `list_command` (one item per stdout line), display results as a
    /// submenu, and run `on_select` with `{}` replaced by the chosen entry.
    DynamicList {
        title: String,
        list_command: String,
        on_select: String,
        #[serde(default)]
        in_terminal: bool,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SysMenuItem {
    pub id: String,
    pub label: String,
    pub hint: String,
    #[serde(default)]
    pub action: MenuAction,
}

impl SysMenuItem {
    pub fn builtin(id: impl Into<String>, label: impl Into<String>, hint: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            hint: hint.into(),
            action: MenuAction::Builtin,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MenuPage {
    pub title: String,
    pub items: Vec<SysMenuItem>,
    #[serde(default)]
    pub query: String,
    pub selected_index: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SysMenuState {
    pub visible: bool,
    pub geometry: [i32; 4],
    pub selected_index: usize,
    pub items: Vec<SysMenuItem>,
    #[serde(default = "default_title")]
    pub title: String,
    #[serde(default)]
    pub query: String,
    #[serde(default)]
    pub unfiltered_items: Vec<SysMenuItem>,
    #[serde(default)]
    pub stack: Vec<MenuPage>,
    #[serde(default)]
    pub root_items: Vec<SysMenuItem>,
}

fn default_title() -> String {
    "twm SYSTEM".to_string()
}

const DEFAULT_WIDTH: i32 = 440;
const HEADER_HEIGHT: i32 = 76;
const ROW_HEIGHT: i32 = 34;
const FOOTER_HEIGHT: i32 = 28;
const PADDING_X: i32 = 14;

impl Default for SysMenuState {
    fn default() -> Self {
        Self::new(1920, 1080)
    }
}

/// Shell-escape a single-quoted argument safely.
pub fn shell_escape_single(arg: &str) -> String {
    format!("'{}'", arg.replace('\'', "'\\''"))
}

/// Run a list command and convert stdout lines into selectable menu items.
pub fn run_dynamic_list_command(
    list_command: &str,
    on_select: &str,
    in_terminal: bool,
) -> Vec<SysMenuItem> {
    let Ok(output) = Command::new("sh").arg("-c").arg(list_command).output() else {
        return Vec::new();
    };
    let stdout = String::from_utf8_lossy(&output.stdout);
    stdout
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(|entry| {
            let escaped = shell_escape_single(entry);
            let cmd = on_select.replace("{}", &escaped);
            let action = if in_terminal {
                MenuAction::Terminal { args: cmd }
            } else {
                MenuAction::Exec { command: cmd }
            };
            SysMenuItem {
                id: entry.to_string(),
                label: entry.to_string(),
                hint: if in_terminal { "terminal".into() } else { "run".into() },
                action,
            }
        })
        .collect()
}

impl SysMenuState {
    pub fn new(output_w: i32, output_h: i32) -> Self {
        let items = vec![
            SysMenuItem::builtin("lock", "Lock Session", "Native PAM lockscreen"),
            SysMenuItem::builtin("screen-off", "Screen Off", "Turn display off until input"),
            SysMenuItem::builtin("toggle-gamemode", "Toggle Game Mode", "Fullscreen window & pause idle"),
            SysMenuItem::builtin("suspend", "Suspend (Sleep)", "Lock & suspend"),
            SysMenuItem::builtin("hibernate", "Hibernate", "Lock & hibernate"),
            SysMenuItem::builtin("reboot", "Reboot", "systemctl reboot"),
            SysMenuItem::builtin("reboot-bios", "Reboot to BIOS", "systemctl reboot --firmware-setup"),
            SysMenuItem::builtin("poweroff", "Power Off", "systemctl poweroff"),
            SysMenuItem::builtin("leave", "Leave twm", "Exit compositor"),
        ];
        let mut s = Self {
            visible: false,
            geometry: [0, 0, DEFAULT_WIDTH, 400],
            selected_index: 0,
            root_items: items.clone(),
            unfiltered_items: items.clone(),
            items,
            title: default_title(),
            query: String::new(),
            stack: Vec::new(),
        };
        s.reposition(output_w, output_h);
        s
    }

    /// Build the `Super+n` nested `tim` launcher menu:
    /// `empty -> tim`, `project -> ls ~/.local/src -> tim .`, `find -> tim -f`, `today`, `index`.
    pub fn open_tim_menu(&mut self, output_w: i32, output_h: i32) {
        let items = vec![
            SysMenuItem {
                id: "empty".into(),
                label: "empty".into(),
                hint: "Open tim".into(),
                action: MenuAction::Terminal {
                    args: "tim".into(),
                },
            },
            SysMenuItem {
                id: "project".into(),
                label: "project".into(),
                hint: "~/.local/src ->".into(),
                action: MenuAction::DynamicList {
                    title: "Projects (~/.local/src)".into(),
                    list_command: "ls -1A \"$HOME/.local/src\" 2>/dev/null".into(),
                    on_select: "--working-directory \"$HOME/.local/src/\"{} tim .".into(),
                    in_terminal: true,
                },
            },
            SysMenuItem {
                id: "find".into(),
                label: "find".into(),
                hint: "Find file in ~/.local/src ->".into(),
                action: MenuAction::DynamicList {
                    title: "Find in Project (~/.local/src)".into(),
                    list_command: "ls -1A \"$HOME/.local/src\" 2>/dev/null".into(),
                    on_select: "--working-directory \"$HOME/.local/src/\"{} tim -f".into(),
                    in_terminal: true,
                },
            },
            SysMenuItem {
                id: "today".into(),
                label: "today".into(),
                hint: "Today's diary note".into(),
                action: MenuAction::Terminal {
                    args: "tim --notes-today".into(),
                },
            },
            SysMenuItem {
                id: "index".into(),
                label: "index".into(),
                hint: "Notes index".into(),
                action: MenuAction::Terminal {
                    args: "tim --notes-index".into(),
                },
            },
        ];
        self.open_custom("tim", items, output_w, output_h);
    }

    pub fn open_custom(
        &mut self,
        title: impl Into<String>,
        items: Vec<SysMenuItem>,
        output_w: i32,
        output_h: i32,
    ) {
        self.stack.clear();
        self.title = title.into();
        self.query.clear();
        self.unfiltered_items = items.clone();
        self.items = items;
        self.selected_index = 0;
        self.visible = true;
        self.reposition(output_w, output_h);
    }

    pub fn push_page(
        &mut self,
        title: impl Into<String>,
        items: Vec<SysMenuItem>,
        output_w: i32,
        output_h: i32,
    ) {
        let prev_items = std::mem::replace(&mut self.unfiltered_items, items.clone());
        let prev_query = std::mem::take(&mut self.query);
        self.stack.push(MenuPage {
            title: self.title.clone(),
            items: prev_items,
            query: prev_query,
            selected_index: self.selected_index,
        });
        self.title = title.into();
        self.items = items;
        self.selected_index = 0;
        self.reposition(output_w, output_h);
    }

    /// Pop to parent submenu if nested; otherwise hide the menu.
    /// Returns `true` if popped to a parent page, `false` if hidden.
    pub fn pop_or_hide(&mut self, output_w: i32, output_h: i32) -> bool {
        if let Some(prev) = self.stack.pop() {
            self.title = prev.title;
            self.unfiltered_items = prev.items;
            self.query = prev.query;
            self.apply_filter(output_w, output_h);
            self.selected_index = prev.selected_index.min(self.items.len().saturating_sub(1));
            true
        } else {
            self.hide();
            false
        }
    }

    pub fn open_system(&mut self, output_w: i32, output_h: i32) {
        if !self.root_items.is_empty() {
            self.unfiltered_items = self.root_items.clone();
            self.items = self.root_items.clone();
        }
        self.title = default_title();
        self.query.clear();
        self.stack.clear();
        self.selected_index = 0;
        self.visible = true;
        self.reposition(output_w, output_h);
    }

    /// Append a character to the fuzzy filter query and update visible items.
    pub fn input_char(&mut self, c: char, output_w: i32, output_h: i32) {
        self.query.push(c);
        self.apply_filter(output_w, output_h);
    }

    /// Remove the last character from the fuzzy filter query.
    /// Returns `true` if a character was removed, `false` if query was already empty.
    pub fn backspace_query(&mut self, output_w: i32, output_h: i32) -> bool {
        if self.query.pop().is_some() {
            self.apply_filter(output_w, output_h);
            true
        } else {
            false
        }
    }

    /// Filter `unfiltered_items` by `self.query` using Spotlight-style fuzzy scoring.
    pub fn apply_filter(&mut self, output_w: i32, output_h: i32) {
        let q = self.query.trim();
        if q.is_empty() {
            self.items.clear();
            self.items.extend(self.unfiltered_items.iter().cloned());
        } else {
            let mut scored: Vec<(i32, usize)> = self
                .unfiltered_items
                .iter()
                .enumerate()
                .filter_map(|(idx, item)| {
                    let s_label = fuzzy_score(q, &item.label);
                    let s_id = fuzzy_score(q, &item.id);
                    let s_hint = fuzzy_score(q, &item.hint).map(|s| s - 20);
                    let best = [s_label, s_id, s_hint].into_iter().flatten().max()?;
                    Some((best, idx))
                })
                .collect();
            scored.sort_unstable_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
            self.items.clear();
            self.items.reserve(scored.len());
            for (_, idx) in scored {
                self.items.push(self.unfiltered_items[idx].clone());
            }
        }
        self.selected_index = 0;
        self.reposition(output_w, output_h);
    }

    pub fn reposition(&mut self, output_w: i32, output_h: i32) {
        let w = DEFAULT_WIDTH.min((output_w - 40).max(280));
        let rows = self.items.len().max(1) as i32;
        let total_h = HEADER_HEIGHT + (rows * ROW_HEIGHT) + FOOTER_HEIGHT + 8;
        let h = total_h.min((output_h - 40).max(200));
        let x = ((output_w - w) / 2).max(0);
        let y = ((output_h - h) / 2).max(0);
        self.geometry = [x, y, w, h];
    }

    pub fn max_visible_rows(&self) -> usize {
        let body_h = (self.geometry[3] - HEADER_HEIGHT - FOOTER_HEIGHT).max(ROW_HEIGHT);
        (body_h / ROW_HEIGHT) as usize
    }

    pub fn scroll_offset(&self) -> usize {
        let max_rows = self.max_visible_rows().max(1);
        if self.selected_index >= max_rows {
            self.selected_index + 1 - max_rows
        } else {
            0
        }
    }

    pub fn show(&mut self) {
        if !self.root_items.is_empty() && self.stack.is_empty() {
            self.unfiltered_items = self.root_items.clone();
            self.items = self.root_items.clone();
            self.title = default_title();
            self.query.clear();
        }
        self.visible = true;
        self.selected_index = 0;
    }

    pub fn hide(&mut self) {
        self.visible = false;
        self.query.clear();
        self.stack.clear();
    }

    pub fn toggle(&mut self) {
        if self.visible {
            self.hide();
        } else {
            self.show();
        }
    }

    pub fn select_next(&mut self) {
        if !self.items.is_empty() {
            self.selected_index = (self.selected_index + 1) % self.items.len();
        }
    }

    pub fn select_prev(&mut self) {
        if !self.items.is_empty() {
            self.selected_index = (self.selected_index + self.items.len() - 1) % self.items.len();
        }
    }

    pub fn selected_id(&self) -> Option<&str> {
        self.items
            .get(self.selected_index)
            .map(|item| item.id.as_str())
    }

    pub fn selected_item(&self) -> Option<&SysMenuItem> {
        self.items.get(self.selected_index)
    }

    pub fn item_at(&self, px: f64, py: f64) -> Option<usize> {
        if !self.visible {
            return None;
        }
        let [mx, my, mw, mh] = self.geometry;
        if px < (mx + PADDING_X) as f64
            || px >= (mx + mw - PADDING_X) as f64
            || py < (my + HEADER_HEIGHT) as f64
            || py >= (my + mh - FOOTER_HEIGHT) as f64
        {
            return None;
        }
        let row = ((py - (my + HEADER_HEIGHT) as f64) / ROW_HEIGHT as f64).floor() as usize;
        let idx = self.scroll_offset() + row;
        (idx < self.items.len()).then_some(idx)
    }

    pub const fn header_height() -> i32 {
        HEADER_HEIGHT
    }

    pub const fn row_height() -> i32 {
        ROW_HEIGHT
    }

    pub const fn footer_height() -> i32 {
        FOOTER_HEIGHT
    }
}

#[inline]
fn find_ignore_ascii_case(haystack: &str, needle: &str) -> Option<usize> {
    let hb = haystack.as_bytes();
    let nb = needle.as_bytes();
    let nlen = nb.len();
    if nlen == 0 {
        return Some(0);
    }
    if nlen > hb.len() {
        return None;
    }
    let first = nb[0];
    let mut i = 0;
    let end = hb.len() - nlen;
    while i <= end {
        if hb[i].eq_ignore_ascii_case(&first) && hb[i..i + nlen].eq_ignore_ascii_case(nb) {
            return Some(i);
        }
        i += 1;
    }
    None
}

/// Case-insensitive fuzzy subsequence scorer (higher = better match).
/// Zero-allocation implementation over UTF-8 / ASCII.
pub fn fuzzy_score(query: &str, candidate: &str) -> Option<i32> {
    if query.is_empty() {
        return Some(0);
    }
    if candidate.len() >= query.len() && candidate.as_bytes()[..query.len()].eq_ignore_ascii_case(query.as_bytes()) {
        return Some(1000 - candidate.len() as i32);
    }
    if let Some(pos) = find_ignore_ascii_case(candidate, query) {
        return Some(600 - pos as i32 * 4 - candidate.len() as i32);
    }
    let mut score = 100i32;
    let mut q_chars = query.chars().map(|c| c.to_ascii_lowercase()).peekable();
    let mut prev_match = false;
    let mut prev_ch = ' ';
    for (idx, ch_raw) in candidate.chars().enumerate() {
        let ch = ch_raw.to_ascii_lowercase();
        let Some(&target) = q_chars.peek() else {
            break;
        };
        if ch == target {
            score += if prev_match { 25 } else { 10 };
            if idx == 0 || !prev_ch.is_ascii_alphanumeric() {
                score += 15;
            }
            prev_match = true;
            q_chars.next();
        } else {
            prev_match = false;
            score -= 1;
        }
        prev_ch = ch;
    }
    if q_chars.peek().is_none() {
        Some(score)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sysmenu_navigation_and_hit_testing() {
        let mut menu = SysMenuState::new(1920, 1080);
        assert!(!menu.visible);
        menu.show();
        assert!(menu.visible);
        assert_eq!(menu.selected_id(), Some("lock"));
        menu.select_next();
        assert_eq!(menu.selected_id(), Some("screen-off"));
        menu.select_prev();
        assert_eq!(menu.selected_id(), Some("lock"));
        menu.select_prev();
        assert_eq!(menu.selected_id(), Some("leave"));

        let [mx, my, mw, _] = menu.geometry;
        let hit = menu.item_at((mx + mw / 2) as f64, (my + HEADER_HEIGHT + 10) as f64);
        assert_eq!(hit, Some(0));
    }

    #[test]
    fn nested_menu_push_pop_and_tim_menu() {
        let mut menu = SysMenuState::new(1920, 1080);
        menu.open_tim_menu(1920, 1080);
        assert!(menu.visible);
        assert_eq!(menu.title, "tim");
        assert_eq!(menu.items.len(), 5);
        assert_eq!(menu.items[0].id, "empty");
        assert_eq!(menu.items[1].id, "project");
        assert_eq!(menu.items[2].id, "find");
        assert_eq!(menu.items[3].id, "today");
        assert_eq!(menu.items[4].id, "index");

        menu.push_page(
            "Projects (~/.local/src)",
            vec![
                SysMenuItem::builtin("twm", "twm", "terminal"),
                SysMenuItem::builtin("dwl", "dwl", "terminal"),
            ],
            1920,
            1080,
        );
        assert_eq!(menu.title, "Projects (~/.local/src)");
        assert_eq!(menu.stack.len(), 1);

        // First pop returns to Neovim root
        assert!(menu.pop_or_hide(1920, 1080));
        assert!(menu.visible);
        assert_eq!(menu.title, "tim");
        assert!(menu.stack.is_empty());

        // Second pop hides menu
        assert!(!menu.pop_or_hide(1920, 1080));
        assert!(!menu.visible);
    }

    #[test]
    fn fuzzy_filter_ranks_matches_and_backspace_restores() {
        let mut menu = SysMenuState::new(1920, 1080);
        menu.open_system(1920, 1080);
        let initial_len = menu.items.len();
        assert_eq!(initial_len, 9);
        assert!(menu.items.iter().any(|item| item.id == "toggle-gamemode"));
        assert!(menu.items.iter().any(|item| item.id == "reboot-bios"));
        // Removed entries stay available via their own actions/keybinds.
        for removed in [
            "spotlight",
            "screenshot-region",
            "screenshot-screen",
            "clipmenu",
            "toggle-bar",
            "toggle-night-light",
        ] {
            assert!(
                !menu.items.iter().any(|item| item.id == removed),
                "sysmenu should not include {removed}"
            );
        }

        // Fuzzy query "loc" matches "Lock Session" (id: lock)
        for ch in ['l', 'o', 'c'] {
            menu.input_char(ch, 1920, 1080);
        }
        assert_eq!(menu.query, "loc");
        assert!(!menu.items.is_empty());
        assert_eq!(menu.items[0].id, "lock");

        // Backspace clears query and restores all items
        assert!(menu.backspace_query(1920, 1080));
        assert!(menu.backspace_query(1920, 1080));
        assert!(menu.backspace_query(1920, 1080));
        assert!(!menu.backspace_query(1920, 1080));
        assert_eq!(menu.items.len(), initial_len);
    }
}
