//! Built-in notification daemon state and layout for `twm-shell`.

use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};

pub const NOTIFICATION_WIDTH: i32 = 340;
pub const NOTIFICATION_MARGIN_X: i32 = 12;
pub const NOTIFICATION_MARGIN_Y: i32 = 10;
pub const NOTIFICATION_GAP: i32 = 8;
pub const NOTIFICATION_MAX_VISIBLE: usize = 4;
pub const NOTIFICATION_DEFAULT_TIMEOUT_MS: i32 = 5000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum NotificationUrgency {
    Low = 0,
    #[default]
    Normal = 1,
    Critical = 2,
}

impl NotificationUrgency {
    pub fn from_u8(v: u8) -> Self {
        match v {
            0 => Self::Low,
            2 => Self::Critical,
            _ => Self::Normal,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NotificationItem {
    pub id: u32,
    pub app_name: String,
    pub summary: String,
    pub body: String,
    pub urgency: NotificationUrgency,
    pub expire_timeout_ms: i32,
    /// Computed screen-space geometry `[x, y, w, h]`.
    pub geometry: [i32; 4],
    #[serde(skip)]
    pub expires_at: Option<Instant>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct NotificationState {
    pub items: Vec<NotificationItem>,
    pub next_id: u32,
}

impl NotificationState {
    #[allow(clippy::too_many_arguments)]
    pub fn push(
        &mut self,
        app_name: String,
        replaces_id: u32,
        summary: String,
        body: String,
        urgency: NotificationUrgency,
        expire_timeout_ms: i32,
        now: Instant,
    ) -> u32 {
        let clean_body = strip_basic_markup(&body);
        let timeout_ms = if expire_timeout_ms < 0 {
            if urgency == NotificationUrgency::Critical {
                0
            } else {
                NOTIFICATION_DEFAULT_TIMEOUT_MS
            }
        } else {
            expire_timeout_ms
        };
        let expires_at = if timeout_ms > 0 {
            Some(now + Duration::from_millis(timeout_ms as u64))
        } else {
            None
        };

        if replaces_id != 0 {
            if let Some(existing) = self.items.iter_mut().find(|n| n.id == replaces_id) {
                existing.app_name = app_name;
                existing.summary = summary;
                existing.body = clean_body;
                existing.urgency = urgency;
                existing.expire_timeout_ms = timeout_ms;
                existing.expires_at = expires_at;
                return replaces_id;
            }
        }

        self.next_id = self.next_id.saturating_add(1).max(1);
        let id = self.next_id;
        self.items.push(NotificationItem {
            id,
            app_name,
            summary,
            body: clean_body,
            urgency,
            expire_timeout_ms: timeout_ms,
            geometry: [0, 0, NOTIFICATION_WIDTH, 48],
            expires_at,
        });
        while self.items.len() > 16 {
            self.items.remove(0);
        }
        id
    }

    pub fn close(&mut self, id: u32) -> bool {
        let before = self.items.len();
        self.items.retain(|n| n.id != id);
        self.items.len() != before
    }

    pub fn clear_all(&mut self) -> bool {
        if self.items.is_empty() {
            return false;
        }
        self.items.clear();
        true
    }

    pub fn prune_expired(&mut self, now: Instant) -> bool {
        let before = self.items.len();
        self.items
            .retain(|n| n.expires_at.is_none_or(|exp| now < exp));
        self.items.len() != before
    }

    pub fn next_expiry(&self) -> Option<Instant> {
        self.items.iter().filter_map(|n| n.expires_at).min()
    }

    pub fn visible_items(&self) -> &[NotificationItem] {
        let len = self.items.len();
        let start = len.saturating_sub(NOTIFICATION_MAX_VISIBLE);
        &self.items[start..]
    }

    pub fn layout(&mut self, output_w: i32, bar_h: i32) {
        let len = self.items.len();
        let start = len.saturating_sub(NOTIFICATION_MAX_VISIBLE);
        let mut y = bar_h + NOTIFICATION_MARGIN_Y;
        let x = (output_w - NOTIFICATION_WIDTH - NOTIFICATION_MARGIN_X).max(8);

        for item in self.items[start..].iter_mut().rev() {
            let h = compute_toast_height(item);
            item.geometry = [x, y, NOTIFICATION_WIDTH, h];
            y += h + NOTIFICATION_GAP;
        }
    }

    pub fn item_at(&self, x: f64, y: f64) -> Option<u32> {
        self.visible_items().iter().rev().find_map(|item| {
            let [ix, iy, iw, ih] = item.geometry;
            if x >= ix as f64 && x < (ix + iw) as f64 && y >= iy as f64 && y < (iy + ih) as f64 {
                Some(item.id)
            } else {
                None
            }
        })
    }
}

pub fn wrap_lines(text: &str, max_chars: usize, max_lines: usize) -> Vec<String> {
    let mut lines = Vec::new();
    if text.trim().is_empty() || max_chars == 0 || max_lines == 0 {
        return lines;
    }
    for raw_line in text.lines() {
        let mut current = String::new();
        for word in raw_line.split_whitespace() {
            if current.is_empty() {
                if word.chars().count() > max_chars {
                    let truncated: String = word.chars().take(max_chars.saturating_sub(1)).collect();
                    lines.push(format!("{truncated}~"));
                    if lines.len() >= max_lines {
                        return lines;
                    }
                } else {
                    current.push_str(word);
                }
            } else if current.chars().count() + 1 + word.chars().count() <= max_chars {
                current.push(' ');
                current.push_str(word);
            } else {
                lines.push(std::mem::take(&mut current));
                if lines.len() >= max_lines {
                    return lines;
                }
                if word.chars().count() > max_chars {
                    let truncated: String = word.chars().take(max_chars.saturating_sub(1)).collect();
                    lines.push(format!("{truncated}~"));
                    if lines.len() >= max_lines {
                        return lines;
                    }
                } else {
                    current.push_str(word);
                }
            }
        }
        if !current.is_empty() {
            lines.push(current);
            if lines.len() >= max_lines {
                return lines;
            }
        }
    }
    lines
}

pub fn compute_toast_height(item: &NotificationItem) -> i32 {
    let summary_lines = wrap_lines(&item.summary, 46, 2);
    let body_lines = wrap_lines(&item.body, 48, 4);
    let has_app = !item.app_name.trim().is_empty();
    let header_h = if has_app { 16 } else { 8 };
    let sum_h = (summary_lines.len().max(1) as i32) * 12;
    let body_h = if body_lines.is_empty() {
        0
    } else {
        4 + (body_lines.len() as i32) * 11
    };
    (header_h + sum_h + body_h + 12).max(46)
}

fn strip_basic_markup(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut in_tag = false;
    for ch in input.chars() {
        match ch {
            '<' => in_tag = true,
            '>' if in_tag => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
}
