//! Unokai-themed rasterizers for bar, dock, Spotlight HUD, radial menu, OSK, and sysmenu.

use super::primitives::*;
use crate::ui::anim::HoverTarget;

#[inline]
fn clip_str(s: &str, max_chars: usize) -> &str {
    match s.char_indices().nth(max_chars) {
        Some((idx, _)) => &s[..idx],
        None => s,
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_panel_chrome(
    buf: &mut [u8],
    size: (u32, u32),
    panel: [i32; 4],
    radius: f32,
    pad: i32,
    shadow_alpha: u8,
    bg: [u8; 4],
    border_w: f32,
    border_color: [u8; 4],
    specular_alpha: u8,
) {
    draw_soft_shadow(buf, size, panel, radius, pad, shadow_alpha);
    fill_rounded_rect(buf, size, panel, radius, bg);
    if specular_alpha > 0 {
        draw_top_specular(buf, size, panel, radius, specular_alpha);
    }
    stroke_rounded_rect(buf, size, panel, radius, border_w, border_color);
}

#[allow(clippy::too_many_arguments)]
fn draw_pill_button(
    buf: &mut [u8],
    size: (u32, u32),
    rect: [i32; 4],
    radius: f32,
    bg: [u8; 4],
    border: [u8; 4],
    fg: [u8; 4],
    label: &str,
) {
    fill_rounded_rect(buf, size, rect, radius, bg);
    stroke_rounded_rect(buf, size, rect, radius, 1.0, border);
    let tw = label.chars().count() as i32 * 6;
    draw_text(
        buf,
        size,
        label,
        rect[0] + (rect[2] - tw) / 2,
        rect[1] + (rect[3] - 7) / 2,
        1,
        fg,
    );
}

fn draw_slider(
    buf: &mut [u8],
    size: (u32, u32),
    rect: [i32; 4],
    ratio: f32,
    accent: [u8; 4],
) {
    let [sx, sy, sw, sh] = rect;
    let track_y = sy + (sh - 6) / 2;
    fill_rounded_rect(buf, size, [sx, track_y, sw, 6], 3.0, [0x3b, 0x3a, 0x32, 0xff]);
    let fill_w = ((sw as f32) * ratio.clamp(0.0, 1.0)).round() as i32;
    if fill_w > 0 {
        fill_rounded_rect(buf, size, [sx, track_y, fill_w.max(6), 6], 3.0, accent);
    }
    let knob_cx = (sx + fill_w).clamp(sx + 5, sx + sw - 5) as f32;
    let knob_cy = (sy + sh / 2) as f32;
    fill_circle_aa(buf, size, knob_cx, knob_cy, 6.5, [0xf8, 0xf8, 0xf2, 0xff]);
    stroke_circle_aa(buf, size, knob_cx, knob_cy, 6.5, 1.2, accent);
}

fn widget_palette(widget: &crate::ui::bar::BarWidget, index: usize) -> ([u8; 4], [u8; 4], [u8; 4]) {
    // Returns (pill_bg, accent, value_fg) in the Unokai palette.
    let fg = [0xf8, 0xf8, 0xf2, 0xff];
    match widget.id.as_str() {
        "twm-volume" => {
            if widget.text.contains("MUTE") || widget.text.starts_with('\u{00d7}') {
                ([0x40, 0x24, 0x2d, 0xff], [0xf9, 0x26, 0x72, 0xff], [0xf8, 0xc8, 0xd8, 0xff])
            } else {
                ([0x23, 0x35, 0x39, 0xff], [0x66, 0xd9, 0xef, 0xff], fg)
            }
        }
        "twm-backlight" => ([0x39, 0x2f, 0x22, 0xff], [0xfd, 0x97, 0x1f, 0xff], fg),
        "twm-battery" => {
            let pct = widget
                .text
                .split_whitespace()
                .find_map(|tok| tok.trim_end_matches('%').parse::<u32>().ok())
                .unwrap_or(100);
            let charging = widget.text.starts_with('\u{26a1}');
            if !charging && pct <= 20 {
                ([0x44, 0x22, 0x2b, 0xff], [0xf9, 0x26, 0x72, 0xff], [0xff, 0xd8, 0xe0, 0xff])
            } else if !charging && pct <= 45 {
                ([0x38, 0x34, 0x22, 0xff], [0xe6, 0xdb, 0x74, 0xff], fg)
            } else {
                ([0x2a, 0x37, 0x22, 0xff], [0xa6, 0xe2, 0x2e, 0xff], fg)
            }
        }
        "twm-sysmon" => ([0x22, 0x35, 0x2e, 0xff], [0xa6, 0xe2, 0x2e, 0xff], fg),
        "twm-clock" => ([0x37, 0x34, 0x24, 0xff], [0xe6, 0xdb, 0x74, 0xff], fg),
        "twm-nightlight" => {
            if widget.text.contains("OFF") {
                ([0x28, 0x29, 0x2e, 0xff], [0x75, 0x71, 0x5e, 0xff], [0xa6, 0xa8, 0xb0, 0xff])
            } else {
                ([0x3c, 0x24, 0x2d, 0xff], [0xf9, 0x26, 0x72, 0xff], [0xf9, 0x26, 0x72, 0xff])
            }
        }
        "twm-keepawake" => {
            if widget.text.contains("ON") {
                ([0x3a, 0x33, 0x1e, 0xff], [0xe6, 0xdb, 0x74, 0xff], [0xf8, 0xf8, 0xf2, 0xff])
            } else {
                ([0x28, 0x29, 0x2e, 0xff], [0x75, 0x71, 0x5e, 0xff], [0xa6, 0xa8, 0xb0, 0xff])
            }
        }
        "twm-wifi" => {
            if widget.text.contains("OFF") || widget.text.contains("---") {
                ([0x28, 0x29, 0x2e, 0xff], [0x75, 0x71, 0x5e, 0xff], [0xa6, 0xa8, 0xb0, 0xff])
            } else {
                ([0x23, 0x35, 0x39, 0xff], [0x66, 0xd9, 0xef, 0xff], fg)
            }
        }
        "twm-bt" => ([0x2d, 0x28, 0x3c, 0xff], [0xae, 0x81, 0xff, 0xff], fg),
        "twm-tray-toggle" => ([0x32, 0x31, 0x29, 0xff], [0xa6, 0xe2, 0x2e, 0xff], fg),
        id if id.starts_with("twm-tray-") => ([0x32, 0x31, 0x29, 0xff], [0xa6, 0xe2, 0x2e, 0xff], fg),
        "twm-gamepad" => {
            if widget.text.contains("WM") {
                ([0x22, 0x3a, 0x2c, 0xff], [0xa6, 0xe2, 0x2e, 0xff], fg)
            } else {
                ([0x2e, 0x30, 0x36, 0xff], [0xb0, 0xb2, 0xba, 0xff], fg)
            }
        }
        _ => {
            let accents = [
                ([0x32, 0x2b, 0x41, 0xff], [0xae, 0x81, 0xff, 0xff]),
                ([0x22, 0x37, 0x35, 0xff], [0xa1, 0xef, 0xe4, 0xff]),
                ([0x3a, 0x29, 0x39, 0xff], [0xfd, 0x5f, 0xf0, 0xff]),
            ];
            let (bg, acc) = accents[index % accents.len()];
            (bg, acc, fg)
        }
    }
}

pub(super) fn rasterize_bar(
    buf: &mut [u8],
    w: i32,
    h: i32,
    state: &crate::ShellState,
    focused_title: &str,
    now: std::time::Instant,
) {
    let size = (w as u32, h as u32);
    let scale = state.anim_scale();
    let anim = &state.ui_anim;

    // Subtle vertical depth across the bar surface + crisp 1px rule
    fill_rect(buf, size, [0, 0, w, h], [0x26, 0x27, 0x21, 0xff]);
    fill_rect(buf, size, [0, 0, w, 1], [0x31, 0x32, 0x2b, 0xff]);
    fill_rect(buf, size, [0, h - 1, w, 1], [0x3c, 0x3b, 0x32, 0xff]);

    let text_y = ((h - 7) / 2).max(1);

    for (index, tag) in state
        .bar
        .visible_tag_indicators(state.active_tags, &state.windows)
        .iter()
        .enumerate()
    {
        let [x, ty, tw, th] = crate::ui::bar::tag_pill_rect(h, index);
        let hov = anim.hover_amount(HoverTarget::BarTag(index as u32), now, scale);
        let prs = anim.press_amount(HoverTarget::BarTag(index as u32), now, scale);

        let mut bg = if tag.active {
            [0xa6, 0xe2, 0x2e, 0xff]
        } else if tag.urgent {
            [0xf9, 0x26, 0x72, 0xff]
        } else if tag.occupied {
            [0x36, 0x35, 0x2c, 0xff]
        } else {
            [0x2b, 0x2c, 0x25, 0xb0]
        };
        if hov > 0.01 && !tag.active {
            bg = lerp_rgba(bg, [0x45, 0x44, 0x38, 0xff], hov * 0.75);
        }
        if prs > 0.01 {
            bg = lighten_rgba(bg, prs * 0.25);
        }
        fill_rounded_rect(buf, size, [x, ty, tw, th], 4.5, bg);

        if tag.occupied && !tag.active {
            fill_rounded_rect(
                buf,
                size,
                [x + 6, ty + th - 3, 8, 2],
                1.0,
                [0x66, 0xd9, 0xef, 0xe0],
            );
        } else if hov > 0.05 && !tag.active {
            fill_rounded_rect(
                buf,
                size,
                [x + 7, ty + th - 3, 6, 2],
                1.0,
                [0x66, 0xd9, 0xef, (hov * 140.0) as u8],
            );
        }

        let fg = if tag.active {
            [0x1a, 0x1b, 0x16, 0xff]
        } else if tag.urgent {
            [0xff, 0xff, 0xff, 0xff]
        } else if tag.occupied {
            [0xf8, 0xf8, 0xf2, 0xff]
        } else {
            lerp_rgba([0x74, 0x70, 0x5d, 0xff], [0xc8, 0xc4, 0xae, 0xff], hov)
        };
        let mut tag_buf = [0u8; 10];
        let tag_label = match tag.tag {
            1..=9 => {
                tag_buf[0] = b'0' + tag.tag as u8;
                std::str::from_utf8(&tag_buf[..1]).unwrap_or("?")
            }
            n => {
                let mut v = n;
                let mut i = tag_buf.len();
                if v == 0 {
                    i -= 1;
                    tag_buf[i] = b'0';
                } else {
                    while v > 0 && i > 0 {
                        i -= 1;
                        tag_buf[i] = b'0' + (v % 10) as u8;
                        v /= 10;
                    }
                }
                std::str::from_utf8(&tag_buf[i..]).unwrap_or("?")
            }
        };
        draw_text(buf, size, tag_label, x + 7, text_y, 1, fg);
    }

    // Layout pill (Unokai purple accent)
    let layout_rect = crate::ui::bar::layout_pill_rect(h);
    let layout_hov = anim.hover_amount(HoverTarget::BarLayout, now, scale);
    let layout_prs = anim.press_amount(HoverTarget::BarLayout, now, scale);
    let mut layout_bg = lerp_rgba([0x33, 0x2b, 0x42, 0xff], [0x41, 0x37, 0x54, 0xff], layout_hov);
    if layout_prs > 0.01 {
        layout_bg = lighten_rgba(layout_bg, layout_prs * 0.22);
    }
    let layout_sym = state
        .layout
        .parse::<crate::wm::LayoutKind>()
        .map(|k| k.symbol())
        .unwrap_or_else(|_| crate::ui::bar::BarState::layout_symbol(&state.layout));
    fill_rounded_rect(buf, size, layout_rect, 4.5, layout_bg);
    fill_rounded_rect(
        buf,
        size,
        [layout_rect[0] + 1, layout_rect[1] + 3, 2, layout_rect[3] - 6],
        1.0,
        [0xae, 0x81, 0xff, 0xff],
    );
    draw_text(
        buf,
        size,
        layout_sym,
        layout_rect[0] + 9,
        text_y,
        1,
        lerp_rgba([0xae, 0x81, 0xff, 0xff], [0xc8, 0xa8, 0xff, 0xff], layout_hov),
    );

    // Focused title (auto-clipped cleanly before widgets so they never collide)
    let widgets_x = crate::ui::bar::widgets_start_x(w, &state.bar.widgets);
    if !focused_title.is_empty() {
        let title_x = 272;
        let max_chars = ((widgets_x - title_x - 10) / 6).max(0) as usize;
        if max_chars >= 4 {
            let char_count = focused_title.chars().count();
            let title_trimmed = if char_count > max_chars {
                let mut s: String = focused_title.chars().take(max_chars.saturating_sub(2)).collect();
                s.push_str("..");
                s
            } else {
                focused_title.to_string()
            };
            draw_text(
                buf,
                size,
                &title_trimmed,
                title_x,
                text_y,
                1,
                [0xe8, 0xe8, 0xe0, 0xff],
            );
        }
    }

    // Right-aligned colorful Unokai status widgets
    for (idx, w_rect) in crate::ui::bar::widget_rects(w, h, &state.bar.widgets) {
        let widget = &state.bar.widgets[idx];
        let label = crate::ui::bar::widget_label(widget);
        let (mut pill_bg, accent, value_fg) = widget_palette(widget, idx);
        let hov = anim.hover_amount(HoverTarget::BarWidget(idx), now, scale);
        let prs = anim.press_amount(HoverTarget::BarWidget(idx), now, scale);
        if hov > 0.01 {
            pill_bg = lighten_rgba(pill_bg, hov * 0.14);
        }
        if prs > 0.01 {
            pill_bg = lighten_rgba(pill_bg, prs * 0.2);
        }
        fill_rounded_rect(buf, size, w_rect, 4.5, pill_bg);
        fill_rounded_rect(
            buf,
            size,
            [w_rect[0] + 1, w_rect[1] + 3, 2, w_rect[3] - 6],
            1.0,
            accent,
        );
        let mut chars = label.chars();
        if let Some(first) = chars.next() {
            let icon_or_first = !first.is_ascii_alphanumeric()
                || widget.id == "twm-volume"
                || widget.id == "twm-backlight"
                || widget.id == "twm-battery"
                || widget.id == "twm-clock";
            if icon_or_first {
                let mut first_buf = [0u8; 4];
                let first_str = first.encode_utf8(&mut first_buf);
                draw_text(buf, size, first_str, w_rect[0] + 6, text_y, 1, accent);
                let rest = chars.as_str();
                if !rest.is_empty() {
                    draw_text(buf, size, rest, w_rect[0] + 12, text_y, 1, value_fg);
                }
            } else {
                draw_text(buf, size, &label, w_rect[0] + 6, text_y, 1, accent);
            }
        }
    }

    // Close [X] button (Unokai pink/crimson `#f92672`)
    let close_hov = anim.hover_amount(HoverTarget::BarClose, now, scale);
    let close_prs = anim.press_amount(HoverTarget::BarClose, now, scale);
    let mut close_bg = lerp_rgba([0x3e, 0x20, 0x2b, 0xff], [0x5c, 0x26, 0x38, 0xff], close_hov);
    if close_prs > 0.01 {
        close_bg = lerp_rgba(close_bg, [0xf9, 0x26, 0x72, 0xff], close_prs * 0.45);
    }
    let close_rect = crate::ui::bar::BarState::close_button_rect_for(w, h);
    fill_rect(buf, size, close_rect, close_bg);
    fill_rounded_rect(
        buf,
        size,
        [close_rect[0] + 6, h - 3, close_rect[2] - 12, 2],
        1.0,
        [0xf9, 0x26, 0x72, (170.0 + close_hov * 85.0) as u8],
    );
    draw_text(
        buf,
        size,
        "X",
        close_rect[0] + (close_rect[2] - 5) / 2,
        text_y,
        1,
        lerp_rgba([0xf9, 0x26, 0x72, 0xff], [0xff, 0xc8, 0xd8, 0xff], close_hov * 0.5),
    );
}

pub(super) fn rasterize_dock(
    buf: &mut [u8],
    bw: i32,
    bh: i32,
    pad: i32,
    state: &crate::ShellState,
    now: std::time::Instant,
) {
    let size = (bw as u32, bh as u32);
    let dock = &state.dock;
    let [dx, dy, dw, dh] = dock.geometry;
    let scale = state.anim_scale();
    let anim = &state.ui_anim;

    let panel_rect = [pad, pad, dw, dh];
    draw_soft_shadow(buf, size, panel_rect, 14.0, pad, 62);
    fill_rounded_rect(buf, size, panel_rect, 14.0, [0x1f, 0x20, 0x1b, 0xf4]);
    stroke_rounded_rect(buf, size, panel_rect, 14.0, 1.0, [0x4c, 0x4b, 0x40, 0xee]);
    draw_top_specular(buf, size, panel_rect, 14.0, 24);

    let tray_count = state.bar.tray_items.len();
    if tray_count == 0 {
        let msg = "No tray apps";
        let tw = msg.len() as i32 * 6;
        draw_text(
            buf,
            size,
            msg,
            pad + (dw - tw) / 2,
            pad + (dh - 7) / 2,
            1,
            [0x75, 0x71, 0x5e, 0xff],
        );
        return;
    }

    let badge_palette: [[u8; 4]; 6] = [
        [0x66, 0xd9, 0xef, 0xff], // cyan
        [0xa6, 0xe2, 0x2e, 0xff], // green
        [0xfd, 0x97, 0x1f, 0xff], // orange
        [0xae, 0x81, 0xff, 0xff], // purple
        [0xf9, 0x26, 0x72, 0xff], // magenta
        [0xe6, 0xdb, 0x74, 0xff], // yellow
    ];

    for (index, item) in state.bar.tray_items.iter().enumerate() {
        if let Some([ix, iy, iw, ih]) = dock.tray_slot_rect(index, tray_count) {
            let rx = pad + (ix - dx);
            let ry = pad + (iy - dy);
            let hov = anim.hover_amount(HoverTarget::DockItem(index), now, scale);
            let card_bg = lerp_rgba([0x2b, 0x2c, 0x24, 0xff], [0x38, 0x3a, 0x2f, 0xff], hov);
            let card_border = lerp_rgba([0x43, 0x42, 0x38, 0xc8], [0xa6, 0xe2, 0x2e, 0xe0], hov);

            fill_rounded_rect(buf, size, [rx, ry, iw, ih], 9.0, card_bg);
            stroke_rounded_rect(buf, size, [rx, ry, iw, ih], 9.0, 1.0, card_border);

            let badge_sz = (ih - 14).clamp(18, 24);
            let bx = rx + 8;
            let by = ry + (ih - badge_sz) / 2;
            let hash = item
                .label
                .bytes()
                .fold(0usize, |acc, b| acc.wrapping_mul(31).wrapping_add(b as usize));
            let accent = badge_palette[hash % badge_palette.len()];
            let badge_bg = lerp_rgba(
                [accent[0] / 4, accent[1] / 4, accent[2] / 4, 0xff],
                [accent[0] / 3, accent[1] / 3, accent[2] / 3, 0xff],
                hov,
            );
            fill_rounded_rect(buf, size, [bx, by, badge_sz, badge_sz], 6.0, badge_bg);
            stroke_rounded_rect(buf, size, [bx, by, badge_sz, badge_sz], 6.0, 1.0, accent);

            let initial = item
                .label
                .chars()
                .find(|c| c.is_alphanumeric())
                .unwrap_or('T')
                .to_ascii_uppercase();
            let mut initial_buf = [0u8; 4];
            let initial_str = initial.encode_utf8(&mut initial_buf);
            draw_text(
                buf,
                size,
                initial_str,
                bx + (badge_sz - 5) / 2,
                by + (badge_sz - 7) / 2,
                1,
                accent,
            );

            let text_x = bx + badge_sz + 8;
            let avail_px = (rx + iw - 8 - text_x).max(0);
            let max_chars = (avail_px / 6).max(1) as usize;
            let char_count = item.label.chars().count();
            let owned_label: String;
            let label: &str = if char_count > max_chars {
                owned_label = if max_chars > 2 {
                    let mut s: String = item.label.chars().take(max_chars - 2).collect();
                    s.push_str("..");
                    s
                } else {
                    item.label.chars().take(max_chars).collect()
                };
                &owned_label
            } else {
                &item.label
            };
            draw_text(
                buf,
                size,
                label,
                text_x,
                ry + (ih - 7) / 2,
                1,
                lerp_rgba([0xf2, 0xf2, 0xea, 0xff], [0xa6, 0xe2, 0x2e, 0xff], hov),
            );
        }
    }
}


pub(super) fn rasterize_spotlight(
    buf: &mut [u8],
    bw: i32,
    bh: i32,
    pad: i32,
    state: &crate::ShellState,
    now: std::time::Instant,
) {
    let size = (bw as u32, bh as u32);
    let spot = &state.spotlight;
    let [_, _, w, h] = spot.geometry;
    let scale = state.anim_scale();
    let anim = &state.ui_anim;

    let panel_rect = [pad, pad, w, h];
    draw_soft_shadow(buf, size, panel_rect, 10.0, pad, 62);
    fill_rounded_rect(buf, size, panel_rect, 10.0, [0x24, 0x25, 0x1f, 0xf6]);
    stroke_rounded_rect(buf, size, panel_rect, 10.0, 1.0, [0x50, 0x4f, 0x43, 0xf0]);
    draw_top_specular(buf, size, panel_rect, 10.0, 24);

    // Recessed search input box
    let input_rect = [pad + 14, pad + 14, w - 28, 36];
    fill_rounded_rect(buf, size, input_rect, 6.0, [0x1c, 0x1d, 0x18, 0xff]);
    stroke_rounded_rect(buf, size, input_rect, 6.0, 1.0, [0x4c, 0x4b, 0x40, 0xff]);
    fill_rounded_rect(
        buf,
        size,
        [pad + 15, pad + 20, 2, 24],
        1.0,
        [0xa6, 0xe2, 0x2e, 0xd0],
    );
    draw_text(buf, size, ">", pad + 25, pad + 24, 2, [0xa6, 0xe2, 0x2e, 0xff]);

    let query_txt: String = spot.query.chars().take(42).collect();
    let display_query = if query_txt.is_empty() {
        "Type to search apps, windows, or math..."
    } else {
        query_txt.as_str()
    };
    let q_color = if query_txt.is_empty() {
        [0x74, 0x70, 0x5d, 0xff]
    } else {
        [0xf8, 0xf8, 0xf2, 0xff]
    };
    draw_text(
        buf,
        size,
        display_query,
        pad + 46,
        if query_txt.is_empty() { pad + 28 } else { pad + 24 },
        if query_txt.is_empty() { 1 } else { 2 },
        q_color,
    );
    if !query_txt.is_empty() {
        let caret_x = pad + 46 + (query_txt.chars().count() as i32 * 12).min(w - 96);
        fill_rounded_rect(buf, size, [caret_x, pad + 22, 2, 18], 1.0, [0x66, 0xd9, 0xef, 0xd8]);
    }

    // Subtle hairline separator under search input
    fill_rect(buf, size, [pad + 14, pad + 56, w - 28, 1], [0x38, 0x37, 0x2e, 0xd0]);

    let max_rows = 6;
    let start_idx = spot.selected_index.saturating_sub(max_rows - 1);
    let visible_sel_row = (anim.spotlight_sel.sample(now, scale) - start_idx as f32)
        .clamp(0.0, (max_rows - 1) as f32);
    if !spot.candidates.is_empty() {
        let glide_y = pad + 64 + (visible_sel_row * 40.0).round() as i32;
        fill_rounded_rect(buf, size, [pad + 14, glide_y, w - 28, 34], 6.0, [0x37, 0x36, 0x2d, 0xff]);
        fill_rounded_rect(buf, size, [pad + 15, glide_y + 5, 3, 24], 1.5, [0x66, 0xd9, 0xef, 0xff]);
    }

    for (row, candidate) in spot
        .candidates
        .iter()
        .skip(start_idx)
        .take(max_rows)
        .enumerate()
    {
        let idx = start_idx + row;
        let ry = pad + 64 + row as i32 * 40;
        let selected = idx == spot.selected_index;
        let hov = anim.hover_amount(HoverTarget::SpotlightItem(idx), now, scale);
        if !selected && hov > 0.02 {
            fill_rounded_rect(
                buf,
                size,
                [pad + 14, ry, w - 28, 34],
                6.0,
                [0x31, 0x30, 0x28, (hov * 180.0) as u8],
            );
        }
        let name: String = candidate.name.chars().take(42).collect();
        draw_text(
            buf,
            size,
            &name,
            pad + 26,
            ry + 6,
            1,
            if selected {
                [0x66, 0xd9, 0xef, 0xff]
            } else {
                lerp_rgba([0xe8, 0xe8, 0xe0, 0xff], [0xff, 0xff, 0xf8, 0xff], hov)
            },
        );
        if let Some(ref desc) = candidate.description {
            let d: String = desc.chars().take(58).collect();
            draw_text(buf, size, &d, pad + 26, ry + 19, 1, [0x9c, 0x99, 0x88, 0xff]);
        }
        let badge = match candidate.kind.as_str() {
            "window" => "WIN",
            "calculator" => "CALC",
            _ => "APP",
        };
        let badge_w = badge.len() as i32 * 6 + 10;
        let bx = pad + w - 22 - badge_w;
        fill_rounded_rect(buf, size, [bx, ry + 9, badge_w, 15], 4.0, [0x2a, 0x2b, 0x24, 0xd0]);
        draw_text(
            buf,
            size,
            badge,
            bx + 5,
            ry + 13,
            1,
            if selected {
                [0xa6, 0xe2, 0x2e, 0xe0]
            } else {
                [0x74, 0x70, 0x5d, 0xff]
            },
        );
    }
}

pub(super) fn rasterize_radial(
    buf: &mut [u8],
    bw: i32,
    bh: i32,
    pad: i32,
    radial: &crate::ui::radial::RadialMenuState,
) {
    let size = (bw as u32, bh as u32);
    let w = bw - pad * 2;
    let h = bh - pad * 2;
    let cx = bw as f32 * 0.5;
    let cy = bh as f32 * 0.5;
    let disc_r = (w.min(h) as f32 * 0.5 - 4.0).max(40.0);

    // True circular translucent disc with subtle outer ring
    fill_circle_aa(buf, size, cx, cy + 2.0, disc_r + 3.0, [0, 0, 0, 48]);
    fill_circle_aa(buf, size, cx, cy, disc_r, [0x24, 0x25, 0x1f, 0xee]);
    stroke_circle_aa(buf, size, cx, cy, disc_r, 1.5, [0x50, 0x4f, 0x43, 0xf0]);
    stroke_circle_aa(buf, size, cx, cy, disc_r * 0.34, 1.0, [0x3d, 0x3c, 0x32, 0xb0]);
    fill_circle_aa(buf, size, cx, cy, 4.0, [0xfd, 0x97, 0x1f, 0xd0]);

    let n = radial.slices.len().max(1);
    let slice_arc = (2.0 * std::f64::consts::PI) / (n as f64);
    let ring_r = (w.min(h) as f64) * 0.34;
    for (idx, label) in radial.slices.iter().enumerate() {
        let angle = radial.start_angle + (idx as f64) * slice_arc;
        let sx = cx as i32 + (angle.cos() * ring_r).round() as i32 - 38;
        let sy = cy as i32 + (angle.sin() * ring_r).round() as i32 - 12;
        let selected = radial.selected_slice == Some(idx as u32);
        let bg = if selected {
            [0x66, 0xd9, 0xef, 0xff]
        } else {
            [0x34, 0x35, 0x2c, 0xf0]
        };
        let fg = if selected {
            [0x1a, 0x1b, 0x16, 0xff]
        } else {
            [0xf8, 0xf8, 0xf2, 0xff]
        };
        fill_rounded_rect(buf, size, [sx, sy, 76, 24], 6.0, bg);
        if !selected {
            stroke_rounded_rect(buf, size, [sx, sy, 76, 24], 6.0, 1.0, [0x4c, 0x4b, 0x40, 0xc0]);
        }
        let tw = label.chars().count() as i32 * 6;
        draw_text(buf, size, label, sx + ((76 - tw) / 2).max(4), sy + 8, 1, fg);
    }
}

pub(super) fn rasterize_osk(
    buf: &mut [u8],
    bw: i32,
    bh: i32,
    pad: i32,
    osk: &crate::ui::osk::OskState,
) {
    let size = (bw as u32, bh as u32);
    let w = bw - pad * 2;
    let h = bh - pad * 2;
    let panel_rect = [pad, pad, w, h];
    draw_soft_shadow(buf, size, panel_rect, 10.0, pad, 56);
    fill_rounded_rect(buf, size, panel_rect, 10.0, [0x24, 0x25, 0x1f, 0xf4]);
    stroke_rounded_rect(buf, size, panel_rect, 10.0, 1.0, [0x50, 0x4f, 0x43, 0xf0]);
    draw_top_specular(buf, size, panel_rect, 10.0, 22);

    let rows = osk.keys.len().max(1) as i32;
    let row_h = (h - 20) / rows;
    for (r_idx, row) in osk.keys.iter().enumerate() {
        let cols = row.len().max(1) as i32;
        let col_w = (w - 20) / cols;
        for (c_idx, label) in row.iter().enumerate() {
            let kx = pad + 10 + c_idx as i32 * col_w + 3;
            let ky = pad + 10 + r_idx as i32 * row_h + 3;
            let kw = (col_w - 6).max(16);
            let kh = (row_h - 6).max(16);
            let selected = osk.selected_key == [r_idx, c_idx];
            let bg = if selected {
                [0xae, 0x81, 0xff, 0xff]
            } else {
                [0x34, 0x35, 0x2c, 0xff]
            };
            let fg = if selected {
                [0x1a, 0x1b, 0x16, 0xff]
            } else {
                [0xf8, 0xf8, 0xf2, 0xff]
            };
            fill_rounded_rect(buf, size, [kx, ky, kw, kh], 5.0, bg);
            stroke_rounded_rect(
                buf,
                size,
                [kx, ky, kw, kh],
                5.0,
                1.0,
                if selected {
                    [0xc8, 0xa8, 0xff, 0xff]
                } else {
                    [0x49, 0x48, 0x3e, 0xd0]
                },
            );
            let lw = label.chars().count() as i32 * 6;
            draw_text(
                buf,
                size,
                label,
                kx + ((kw - lw) / 2).max(4),
                ky + (kh - 7) / 2,
                1,
                fg,
            );
        }
    }
}


pub(super) fn rasterize_file_picker(
    buf: &mut [u8],
    bw: i32,
    bh: i32,
    pad: i32,
    fp: &crate::ui::file_picker::FilePickerState,
) {
    use crate::ui::file_picker::PickerFocus;

    let size = (bw as u32, bh as u32);
    let [_, _, w, h] = fp.geometry;
    let panel = [pad, pad, w, h];
    draw_soft_shadow(buf, size, panel, 12.0, pad, 64);
    fill_rounded_rect(buf, size, panel, 12.0, [0x20, 0x21, 0x1c, 0xf8]);
    stroke_rounded_rect(buf, size, panel, 12.0, 1.0, [0x50, 0x4f, 0x43, 0xf0]);
    draw_top_specular(buf, size, panel, 12.0, 24);

    // Header: mode badge + title + quick action buttons (Up, Home, Hidden)
    let (badge_txt, badge_fg, badge_bg) = if fp.save_mode {
        ("SAVE", [0xa6, 0xe2, 0x2e, 0xff], [0x2a, 0x37, 0x22, 0xff])
    } else if fp.directory_mode {
        ("FOLDER", [0xfd, 0x97, 0x1f, 0xff], [0x3b, 0x2c, 0x1e, 0xff])
    } else {
        ("OPEN", [0x66, 0xd9, 0xef, 0xff], [0x22, 0x35, 0x3a, 0xff])
    };
    let badge_w = (badge_txt.len() as i32) * 6 + 12;
    fill_rounded_rect(buf, size, [pad + 14, pad + 10, badge_w, 20], 5.0, badge_bg);
    stroke_rounded_rect(buf, size, [pad + 14, pad + 10, badge_w, 20], 5.0, 1.0, badge_fg);
    draw_text(buf, size, badge_txt, pad + 20, pad + 17, 1, badge_fg);

    let (new_r, up_r, home_r, hid_r) = fp.header_button_rects();
    let title_x = pad + 14 + badge_w + 10;
    let max_title_chars = ((new_r[0] - (title_x - pad) - 8) / 6).max(8) as usize;
    let title_clipped: String = fp.title.chars().take(max_title_chars).collect();
    draw_text(buf, size, &title_clipped, title_x, pad + 17, 1, [0xf8, 0xf8, 0xf2, 0xff]);

    let draw_hdr_btn = |r: [i32; 4], label: &str, active: bool, buf: &mut [u8]| {
        let bg = if active { [0x34, 0x3a, 0x28, 0xff] } else { [0x2a, 0x2b, 0x24, 0xff] };
        let bd = if active { [0xa6, 0xe2, 0x2e, 0xd0] } else { [0x46, 0x45, 0x3b, 0xd0] };
        let fg = if active { [0xa6, 0xe2, 0x2e, 0xff] } else { [0xcf, 0xcf, 0xc2, 0xff] };
        fill_rounded_rect(buf, size, [pad + r[0], pad + r[1], r[2], r[3]], 5.0, bg);
        stroke_rounded_rect(buf, size, [pad + r[0], pad + r[1], r[2], r[3]], 5.0, 1.0, bd);
        let tw = (label.chars().count() as i32) * 6;
        draw_text(buf, size, label, pad + r[0] + (r[2] - tw) / 2, pad + r[1] + 8, 1, fg);
    };
    draw_hdr_btn(new_r, "+ Dir", fp.focus == PickerFocus::NewFolder, buf);
    draw_hdr_btn(up_r, "..", false, buf);
    draw_hdr_btn(home_r, "Home", false, buf);
    draw_hdr_btn(hid_r, if fp.show_hidden { "Dot:ON" } else { "Dot" }, fp.show_hidden, buf);

    // Breadcrumb bar: y in [38, 62)
    fill_rounded_rect(buf, size, [pad + 14, pad + 38, w - 28, 24], 6.0, [0x19, 0x1a, 0x15, 0xff]);
    stroke_rounded_rect(buf, size, [pad + 14, pad + 38, w - 28, 24], 6.0, 1.0, [0x38, 0x37, 0x2e, 0xff]);
    let crumbs = fp.breadcrumbs();
    let skip = crumbs.len().saturating_sub(5);
    let mut cx = pad + 18;
    for (i, (label, _)) in crumbs.iter().skip(skip).enumerate() {
        if i > 0 {
            draw_text(buf, size, ">", cx + 3, pad + 47, 1, [0x75, 0x71, 0x5e, 0xff]);
            cx += 14;
        }
        let clipped: String = label.chars().take(16).collect();
        let seg_w = (clipped.chars().count() as i32) * 6 + 12;
        if cx + seg_w > pad + w - 18 {
            break;
        }
        let is_last = skip + i + 1 == crumbs.len();
        let seg_bg = if is_last { [0x26, 0x32, 0x36, 0xff] } else { [0x24, 0x25, 0x1f, 0xff] };
        let seg_fg = if is_last { [0x66, 0xd9, 0xef, 0xff] } else { [0xcf, 0xcf, 0xc2, 0xff] };
        fill_rounded_rect(buf, size, [cx, pad + 41, seg_w, 18], 4.0, seg_bg);
        draw_text(buf, size, &clipped, cx + 6, pad + 47, 1, seg_fg);
        cx += seg_w;
    }

    // Filter bar: y in [68, 96)
    let filter_focused = fp.focus == PickerFocus::List;
    let filter_border = if filter_focused && !fp.query.is_empty() {
        [0x66, 0xd9, 0xef, 0xd8]
    } else {
        [0x3c, 0x3b, 0x32, 0xff]
    };
    fill_rounded_rect(buf, size, [pad + 14, pad + 68, w - 28, 28], 6.0, [0x18, 0x19, 0x15, 0xff]);
    stroke_rounded_rect(buf, size, [pad + 14, pad + 68, w - 28, 28], 6.0, 1.0, filter_border);
    let (filter_text, filter_fg) = if fp.query.is_empty() {
        if fp.save_mode && fp.focus == PickerFocus::Filename {
            ("Filter list (Tab or Arrow keys to browse/filter)...", [0x75, 0x71, 0x5e, 0xff])
        } else {
            ("Filter files (/ root, ~ home, Backspace up)...", [0x75, 0x71, 0x5e, 0xff])
        }
    } else {
        ("", [0xf8, 0xf8, 0xf2, 0xff])
    };
    if fp.query.is_empty() {
        draw_text(buf, size, filter_text, pad + 22, pad + 79, 1, filter_fg);
    } else {
        let fg = [0xf8, 0xf8, 0xf2, 0xff];
        let mut qx = pad + 22;
        draw_text(buf, size, "Filter: ", qx, pad + 79, 1, fg);
        qx += 8 * 6;
        draw_text(buf, size, &fp.query, qx, pad + 79, 1, fg);
        qx += fp.query.chars().count() as i32 * 6;
        draw_text(buf, size, "_", qx, pad + 79, 1, fg);
    }

    // File list rows
    let filtered = fp.filtered_entries();
    let list_y = pad + fp.header_height();
    let row_h = fp.row_height();
    let (start, count) = fp.visible_window();
    if filtered.is_empty() {
        let empty_msg = if fp.query.is_empty() { "Empty directory" } else { "No matching entries" };
        let tw = (empty_msg.len() as i32) * 6;
        draw_text(
            buf,
            size,
            empty_msg,
            pad + (w - tw) / 2,
            list_y + 40,
            1,
            [0x75, 0x71, 0x5e, 0xff],
        );
    } else {
        for (vis_idx, entry) in filtered.iter().skip(start).take(count).enumerate() {
            let idx = start + vis_idx;
            let ry = list_y + (vis_idx as i32) * row_h;
            let selected = idx == fp.selected_index && fp.focus == PickerFocus::List;
            if selected {
                fill_rounded_rect(buf, size, [pad + 12, ry + 2, w - 24, row_h - 4], 6.0, [0x24, 0x35, 0x3a, 0xff]);
                fill_rect(buf, size, [pad + 14, ry + 6, 3, row_h - 12], [0x66, 0xd9, 0xef, 0xff]);
            }
            if entry.is_dir {
                fill_rounded_rect(buf, size, [pad + 22, ry + 7, 26, 16], 4.0, [0x23, 0x35, 0x39, 0xff]);
                draw_text(buf, size, "DIR", pad + 26, ry + 11, 1, [0x66, 0xd9, 0xef, 0xff]);
            } else {
                fill_rounded_rect(buf, size, [pad + 22, ry + 7, 26, 16], 4.0, [0x2c, 0x2d, 0x26, 0xff]);
                draw_text(buf, size, "DOC", pad + 26, ry + 11, 1, [0x90, 0x8e, 0x7a, 0xff]);
            }
            let fg = if selected {
                [0xf8, 0xf8, 0xf2, 0xff]
            } else if entry.is_dir {
                [0x9d, 0xe4, 0xf2, 0xff]
            } else {
                [0xcf, 0xcf, 0xc2, 0xff]
            };
            let max_name_chars = ((w - 76) / 6).max(16) as usize;
            let line: String = entry.name.chars().take(max_name_chars).collect();
            draw_text(buf, size, &line, pad + 56, ry + 11, 1, fg);
        }
    }

    // Footer separator
    let footer_top = pad + h - fp.footer_height();
    fill_rect(buf, size, [pad + 14, footer_top, w - 28, 1], [0x38, 0x37, 0x2e, 0xd0]);

    // Dedicated New Folder input box or Filename input box in save_mode
    if fp.focus == PickerFocus::NewFolder {
        let (input_r, create_r, cancel_nf_r) = fp.new_folder_bar_rects();
        let nf_bd = if fp.new_folder_error.is_some() {
            [0xf9, 0x26, 0x72, 0xe8]
        } else {
            [0x66, 0xd9, 0xef, 0xe8]
        };
        fill_rounded_rect(buf, size, [pad + input_r[0], pad + input_r[1], input_r[2], input_r[3]], 6.0, [0x17, 0x18, 0x14, 0xff]);
        stroke_rounded_rect(buf, size, [pad + input_r[0], pad + input_r[1], input_r[2], input_r[3]], 6.0, 1.0, nf_bd);
        draw_text(buf, size, "New Dir:", pad + input_r[0] + 8, pad + input_r[1] + 9, 1, [0x66, 0xd9, 0xef, 0xff]);
        if fp.new_folder_name.is_empty() {
            draw_text(buf, size, "Type folder name...", pad + input_r[0] + 62, pad + input_r[1] + 9, 1, [0x75, 0x71, 0x5e, 0xff]);
        } else {
            let max_nf = ((input_r[2] - 74) / 6).max(12) as usize;
            let clipped: String = fp.new_folder_name.chars().rev().take(max_nf).collect::<Vec<_>>().into_iter().rev().collect();
            let line = format!("{clipped}_");
            draw_text(buf, size, &line, pad + input_r[0] + 62, pad + input_r[1] + 9, 1, [0xf8, 0xf8, 0xf2, 0xff]);
        }

        let can_create = fp.can_create_folder();
        let (cr_bg, cr_bd, cr_fg) = if can_create {
            ([0x22, 0x35, 0x3a, 0xff], [0x66, 0xd9, 0xef, 0xf0], [0x66, 0xd9, 0xef, 0xff])
        } else {
            ([0x24, 0x25, 0x20, 0xff], [0x3c, 0x3b, 0x32, 0xd0], [0x6c, 0x6a, 0x5c, 0xff])
        };
        fill_rounded_rect(buf, size, [pad + create_r[0], pad + create_r[1], create_r[2], create_r[3]], 6.0, cr_bg);
        stroke_rounded_rect(buf, size, [pad + create_r[0], pad + create_r[1], create_r[2], create_r[3]], 6.0, 1.0, cr_bd);
        draw_text(buf, size, "Create", pad + create_r[0] + (create_r[2] - 36) / 2, pad + create_r[1] + 9, 1, cr_fg);

        fill_rounded_rect(buf, size, [pad + cancel_nf_r[0], pad + cancel_nf_r[1], cancel_nf_r[2], cancel_nf_r[3]], 6.0, [0x2a, 0x2b, 0x24, 0xff]);
        stroke_rounded_rect(buf, size, [pad + cancel_nf_r[0], pad + cancel_nf_r[1], cancel_nf_r[2], cancel_nf_r[3]], 6.0, 1.0, [0x4c, 0x4b, 0x40, 0xff]);
        draw_text(buf, size, "x", pad + cancel_nf_r[0] + (cancel_nf_r[2] - 6) / 2, pad + cancel_nf_r[1] + 9, 1, [0xcf, 0xcf, 0xc2, 0xff]);
    } else if fp.save_mode {
        let fn_focused = fp.focus == PickerFocus::Filename;
        let fn_bd = if fn_focused {
            [0xa6, 0xe2, 0x2e, 0xe8]
        } else {
            [0x42, 0x41, 0x37, 0xff]
        };
        let fn_y = footer_top + 6;
        fill_rounded_rect(buf, size, [pad + 14, fn_y, w - 28, 26], 6.0, [0x17, 0x18, 0x14, 0xff]);
        stroke_rounded_rect(buf, size, [pad + 14, fn_y, w - 28, 26], 6.0, 1.0, fn_bd);
        draw_text(buf, size, "Name:", pad + 22, fn_y + 9, 1, [0xa6, 0xe2, 0x2e, 0xff]);
        if fp.filename.trim().is_empty() {
            let ph = if fn_focused { "Type filename to save..." } else { "(empty - Tab to name)" };
            draw_text(buf, size, ph, pad + 60, fn_y + 9, 1, [0x75, 0x71, 0x5e, 0xff]);
        } else {
            let cursor = if fn_focused { "_" } else { "" };
            let max_fn = ((w - 84) / 6).max(12) as usize;
            let clipped: String = fp.filename.chars().rev().take(max_fn).collect::<Vec<_>>().into_iter().rev().collect();
            let line = format!("{clipped}{cursor}");
            draw_text(buf, size, &line, pad + 60, fn_y + 9, 1, [0xf8, 0xf8, 0xf2, 0xff]);
        }
    }

    // Footer hint + Cancel / Primary Action buttons
    let (hint, hint_fg) = if fp.focus == PickerFocus::NewFolder {
        if let Some(err) = &fp.new_folder_error {
            (err.as_str(), [0xf9, 0x26, 0x72, 0xff])
        } else {
            ("Enter: create folder  Esc: cancel", [0x75, 0x71, 0x5e, 0xff])
        }
    } else if fp.save_mode {
        ("Tab: focus  Ctrl+N: new dir  Ctrl+S: save", [0x75, 0x71, 0x5e, 0xff])
    } else if fp.directory_mode {
        ("Enter: open  Ctrl+N: new dir  Ctrl+Enter: select", [0x75, 0x71, 0x5e, 0xff])
    } else {
        ("Enter: open  Ctrl+N: new dir  Ctrl+H: hidden", [0x75, 0x71, 0x5e, 0xff])
    };
    draw_text(buf, size, hint, pad + 16, pad + h - 28, 1, hint_fg);

    let (cancel_r, confirm_r) = fp.footer_button_rects();
    fill_rounded_rect(buf, size, [pad + cancel_r[0], pad + cancel_r[1], cancel_r[2], cancel_r[3]], 6.0, [0x2a, 0x2b, 0x24, 0xff]);
    stroke_rounded_rect(buf, size, [pad + cancel_r[0], pad + cancel_r[1], cancel_r[2], cancel_r[3]], 6.0, 1.0, [0x4c, 0x4b, 0x40, 0xff]);
    draw_text(buf, size, "Cancel", pad + cancel_r[0] + (cancel_r[2] - 36) / 2, pad + cancel_r[1] + 9, 1, [0xcf, 0xcf, 0xc2, 0xff]);

    let (confirm_lbl, confirm_enabled) = if fp.save_mode {
        ("Save", fp.can_confirm_save())
    } else if fp.directory_mode {
        ("Select Folder", true)
    } else {
        ("Open", !filtered.is_empty())
    };
    let (c_bg, c_bd, c_fg) = if confirm_enabled {
        ([0x2d, 0x3b, 0x22, 0xff], [0xa6, 0xe2, 0x2e, 0xf0], [0xa6, 0xe2, 0x2e, 0xff])
    } else {
        ([0x24, 0x25, 0x20, 0xff], [0x3c, 0x3b, 0x32, 0xd0], [0x6c, 0x6a, 0x5c, 0xff])
    };
    fill_rounded_rect(buf, size, [pad + confirm_r[0], pad + confirm_r[1], confirm_r[2], confirm_r[3]], 6.0, c_bg);
    stroke_rounded_rect(buf, size, [pad + confirm_r[0], pad + confirm_r[1], confirm_r[2], confirm_r[3]], 6.0, 1.0, c_bd);
    let ctw = (confirm_lbl.len() as i32) * 6;
    draw_text(buf, size, confirm_lbl, pad + confirm_r[0] + (confirm_r[2] - ctw) / 2, pad + confirm_r[1] + 9, 1, c_fg);
}

pub(super) fn rasterize_share_picker(
    buf: &mut [u8],
    bw: i32,
    bh: i32,
    pad: i32,
    sp: &crate::ui::share_picker::SharePickerState,
) {
    let size = (bw as u32, bh as u32);
    let [_, _, w, h] = sp.geometry;
    let panel = [pad, pad, w, h];
    draw_panel_chrome(
        buf,
        size,
        panel,
        10.0,
        pad,
        62,
        [0x24, 0x25, 0x1f, 0xf8],
        1.0,
        [0x50, 0x4f, 0x43, 0xf0],
        24,
    );

    draw_text(buf, size, "SCREEN SHARE TARGET", pad + 16, pad + 14, 1, [0xfd, 0x97, 0x1f, 0xff]);
    fill_rect(buf, size, [pad + 14, pad + 34, w - 28, 1], [0x38, 0x37, 0x2e, 0xd0]);

    for (idx, tgt) in sp.targets.iter().take(8).enumerate() {
        let ry = pad + 44 + (idx as i32) * 34;
        let selected = idx == sp.selected_index;
        if selected {
            fill_rounded_rect(buf, size, [pad + 12, ry + 2, w - 24, 30], 5.0, [0x3b, 0x2c, 0x1e, 0xff]);
            fill_rect(buf, size, [pad + 14, ry + 6, 3, 22], [0xfd, 0x97, 0x1f, 0xff]);
        }
        let fg = if selected { [0xf8, 0xf8, 0xf2, 0xff] } else { [0xcf, 0xcf, 0xc2, 0xff] };
        draw_text(buf, size, clip_str(&tgt.label, 58), pad + 24, ry + 13, 1, fg);
    }
}

pub(super) fn rasterize_network_popup(
    buf: &mut [u8],
    bw: i32,
    bh: i32,
    pad: i32,
    net: &crate::ui::net_bt::NetworkPopupState,
) {
    let size = (bw as u32, bh as u32);
    let [_, _, w, h] = net.geometry;
    let panel = [pad, pad, w, h];
    draw_panel_chrome(
        buf,
        size,
        panel,
        10.0,
        pad,
        58,
        [0x24, 0x25, 0x1f, 0xf8],
        1.0,
        [0x50, 0x4f, 0x43, 0xf0],
        0,
    );

    draw_text(buf, size, "WI-FI", pad + 14, pad + 14, 1, [0x66, 0xd9, 0xef, 0xff]);
    let status = if net.wifi_enabled { "ON (toggle)" } else { "OFF (toggle)" };
    draw_text(buf, size, status, pad + 54, pad + 14, 1, [0xa6, 0xe2, 0x2e, 0xff]);
    let btn_rect = [pad + w - 74, pad + 8, 62, 20];
    let btn_bg = if net.refreshing {
        [0x3e, 0x3d, 0x32, 0xff]
    } else {
        [0x23, 0x35, 0x39, 0xff]
    };
    let btn_label = if net.refreshing { "SCAN..." } else { "RESCAN" };
    draw_pill_button(
        buf,
        size,
        btn_rect,
        4.0,
        btn_bg,
        [0x66, 0xd9, 0xef, 0xaa],
        [0x66, 0xd9, 0xef, 0xff],
        btn_label,
    );
    fill_rect(buf, size, [pad + 12, pad + 34, w - 24, 1], [0x38, 0x37, 0x2e, 0xd0]);

    if !net.wifi_enabled {
        draw_text(buf, size, "Wi-Fi radio disabled", pad + 14, pad + 48, 1, [0x75, 0x71, 0x5e, 0xff]);
        return;
    }
    if net.networks.is_empty() {
        let msg = if net.refreshing { "Scanning..." } else { "No networks found" };
        draw_text(buf, size, msg, pad + 14, pad + 48, 1, [0x75, 0x71, 0x5e, 0xff]);
        return;
    }
    for (idx, item) in net.networks.iter().take(7).enumerate() {
        let ry = pad + 42 + (idx as i32) * 28;
        let selected = idx == net.selected_index;
        if item.active {
            fill_rounded_rect(buf, size, [pad + 10, ry + 2, w - 20, 24], 5.0, [0x23, 0x35, 0x39, 0xff]);
        } else if selected {
            fill_rounded_rect(buf, size, [pad + 10, ry + 2, w - 20, 24], 5.0, [0x38, 0x37, 0x2e, 0xff]);
        }
        if selected {
            fill_rect(buf, size, [pad + 10, ry + 5, 3, 18], [0x66, 0xd9, 0xef, 0xff]);
        }
        let prefix = if item.active { "* " } else { "  " };
        let lock = if item.secured { " [SEC]" } else { "" };
        let line = format!("{}{} ({}%){}", prefix, item.ssid, item.signal, lock);
        let fg = if item.active { [0x66, 0xd9, 0xef, 0xff] } else { [0xf8, 0xf8, 0xf2, 0xff] };
        draw_text(buf, size, clip_str(&line, 40), pad + 14, ry + 9, 1, fg);
    }
}

pub(super) fn rasterize_bt_popup(
    buf: &mut [u8],
    bw: i32,
    bh: i32,
    pad: i32,
    bt: &crate::ui::net_bt::BluetoothPopupState,
) {
    let size = (bw as u32, bh as u32);
    let [_, _, w, h] = bt.geometry;
    let panel = [pad, pad, w, h];
    draw_panel_chrome(
        buf,
        size,
        panel,
        10.0,
        pad,
        58,
        [0x24, 0x25, 0x1f, 0xf8],
        1.0,
        [0x50, 0x4f, 0x43, 0xf0],
        0,
    );

    draw_text(buf, size, "BLUETOOTH", pad + 14, pad + 14, 1, [0xae, 0x81, 0xff, 0xff]);
    let status = if bt.powered { "ON (toggle)" } else { "OFF (toggle)" };
    draw_text(buf, size, status, pad + 92, pad + 14, 1, [0xa6, 0xe2, 0x2e, 0xff]);
    fill_rect(buf, size, [pad + 12, pad + 34, w - 24, 1], [0x38, 0x37, 0x2e, 0xd0]);

    if bt.devices.is_empty() {
        let msg = if bt.refreshing { "Scanning..." } else { "No paired devices" };
        draw_text(buf, size, msg, pad + 14, pad + 48, 1, [0x75, 0x71, 0x5e, 0xff]);
        return;
    }
    for (idx, dev) in bt.devices.iter().take(7).enumerate() {
        let ry = pad + 42 + (idx as i32) * 28;
        if dev.connected {
            fill_rounded_rect(buf, size, [pad + 10, ry + 2, w - 20, 24], 5.0, [0x2f, 0x29, 0x40, 0xff]);
        }
        let prefix = if dev.connected { "* " } else { "  " };
        let line = format!("{}{}", prefix, dev.name);
        let fg = if dev.connected { [0xae, 0x81, 0xff, 0xff] } else { [0xf8, 0xf8, 0xf2, 0xff] };
        draw_text(buf, size, clip_str(&line, 40), pad + 14, ry + 9, 1, fg);
    }
}

fn draw_tag_icon(buf: &mut [u8], size: (u32, u32), idx: usize, x: i32, y: i32, color: [u8; 4]) {
    // 8x8 pixel icons for tags 6..9 (indices 5..=8)
    let rows: [u8; 8] = match idx {
        5 => [0x7e, 0xff, 0xff, 0xff, 0x7e, 0x18, 0x10, 0x00], // Chat bubble
        6 => [0x1e, 0x12, 0x12, 0x12, 0x72, 0xf6, 0x60, 0x00], // Music note
        7 => [0x3c, 0x5a, 0x81, 0xff, 0x81, 0x5a, 0x3c, 0x00], // Web globe
        _ => [0x00, 0x7e, 0xdb, 0xff, 0xff, 0xa5, 0x00, 0x00], // Gamepad
    };
    for (ry, bits) in rows.iter().enumerate() {
        for rx in 0..8 {
            if (bits & (0x80 >> rx)) != 0 {
                fill_rect(buf, size, [x + rx, y + ry as i32, 1, 1], color);
            }
        }
    }
}

pub(super) fn rasterize_tag_grid(
    buf: &mut [u8],
    bw: i32,
    bh: i32,
    pad: i32,
    state: &crate::ShellState,
) {
    let size = (bw as u32, bh as u32);
    let [gx, gy, w, h] = state.tag_grid.geometry;
    let panel_rect = [pad, pad, w, h];
    draw_soft_shadow(buf, size, panel_rect, 10.0, pad, 62);
    fill_rounded_rect(buf, size, panel_rect, 10.0, [0x24, 0x25, 0x1f, 0xf8]);
    stroke_rounded_rect(buf, size, panel_rect, 10.0, 1.0, [0x50, 0x4f, 0x43, 0xf0]);
    draw_top_specular(buf, size, panel_rect, 10.0, 24);

    draw_text(buf, size, "WORKSPACES (1-5 FREE / 6-9 DEDICATED)", pad + 18, pad + 14, 1, [0xa6, 0xe2, 0x2e, 0xff]);

    let indicators = state.bar.tag_indicators(state.active_tags, &state.windows);
    for (idx, ind) in indicators.iter().enumerate() {
        let [cx, cy, cw, ch] = state.tag_grid.cell_rect(idx);
        let lx = pad + (cx - gx);
        let ly = pad + (cy - gy);
        let selected = idx == state.tag_grid.selected_index;
        let bg = if selected {
            [0x2b, 0x3b, 0x40, 0xff]
        } else if ind.active {
            [0x36, 0x3a, 0x28, 0xff]
        } else {
            [0x1c, 0x1d, 0x18, 0xff]
        };
        let border = if selected {
            [0x66, 0xd9, 0xef, 0xff]
        } else if ind.active {
            [0xa6, 0xe2, 0x2e, 0xd0]
        } else {
            [0x42, 0x41, 0x37, 0xff]
        };
        fill_rounded_rect(buf, size, [lx, ly, cw, ch], 7.0, bg);
        stroke_rounded_rect(buf, size, [lx, ly, cw, ch], 7.0, 1.5, border);

        let label = crate::config::TAG_GRID_LABELS.get(idx).copied().unwrap_or("?");
        if idx >= 5 {
            draw_tag_icon(buf, size, idx, lx + 12, ly + 11, [0x66, 0xd9, 0xef, 0xff]);
            draw_text(buf, size, label, lx + 26, ly + 12, 1, [0xf8, 0xf8, 0xf2, 0xff]);
        } else {
            draw_text(buf, size, label, lx + 10, ly + 12, 1, [0xf8, 0xf8, 0xf2, 0xff]);
        }

        let win_count = state.windows.iter().filter(|win| (win.tag & (1u32 << idx)) != 0).count();
        let count_str = if win_count == 0 {
            "empty".to_string()
        } else if win_count == 1 {
            "1 win".to_string()
        } else {
            format!("{win_count} wins")
        };
        let sub_fg = if win_count > 0 { [0x66, 0xd9, 0xef, 0xff] } else { [0x75, 0x71, 0x5e, 0xff] };
        draw_text(buf, size, &count_str, lx + 10, ly + 34, 1, sub_fg);
    }

    draw_text(buf, size, "Arrows / D-Pad: move   Enter / B: switch   Esc: close", pad + 18, pad + h - 18, 1, [0x75, 0x71, 0x5e, 0xff]);
}

pub(super) fn rasterize_emoji(
    buf: &mut [u8],
    bw: i32,
    bh: i32,
    pad: i32,
    state: &crate::ShellState,
) {
    let size = (bw as u32, bh as u32);
    let [_, _, w, h] = state.emoji.geometry;
    let panel_rect = [pad, pad, w, h];
    draw_soft_shadow(buf, size, panel_rect, 10.0, pad, 62);
    fill_rounded_rect(buf, size, panel_rect, 10.0, [0x24, 0x25, 0x1f, 0xf8]);
    stroke_rounded_rect(buf, size, panel_rect, 10.0, 1.0, [0x50, 0x4f, 0x43, 0xf0]);
    draw_top_specular(buf, size, panel_rect, 10.0, 24);

    draw_text(buf, size, "EMOJI & SYMBOLS (COPIES TO CLIPBOARD)", pad + 16, pad + 14, 1, [0xae, 0x81, 0xff, 0xff]);

    fill_rounded_rect(buf, size, [pad + 14, pad + 34, w - 28, 25], 6.0, [0x1c, 0x1d, 0x18, 0xff]);
    stroke_rounded_rect(buf, size, [pad + 14, pad + 34, w - 28, 25], 6.0, 1.0, [0x42, 0x41, 0x37, 0xff]);
    draw_text(buf, size, ">", pad + 22, pad + 43, 1, [0xae, 0x81, 0xff, 0xff]);
    if state.emoji.query.is_empty() {
        draw_text(buf, size, "Search emoji or symbol (e.g. fire, dash)...", pad + 36, pad + 43, 1, [0x75, 0x71, 0x5e, 0xff]);
    } else {
        let prompt = format!("{}_", state.emoji.query);
        draw_text(buf, size, &prompt, pad + 36, pad + 43, 1, [0xf8, 0xf8, 0xf2, 0xff]);
    }

    let filtered = state.emoji.filtered();
    let list_y = pad + 68;
    let row_h = 30;
    if filtered.is_empty() {
        draw_text(buf, size, "No matching symbols", pad + 22, list_y + 10, 1, [0x75, 0x71, 0x5e, 0xff]);
        return;
    }

    let max_rows = 9usize;
    let start = if state.emoji.selected_index >= max_rows {
        state.emoji.selected_index + 1 - max_rows
    } else {
        0
    };
    for (vis_idx, entry) in filtered.iter().skip(start).take(max_rows).enumerate() {
        let idx = start + vis_idx;
        let ry = list_y + (vis_idx as i32) * row_h;
        let selected = idx == state.emoji.selected_index;
        if selected {
            fill_rounded_rect(buf, size, [pad + 12, ry + 2, w - 24, row_h - 4], 6.0, [0x2f, 0x29, 0x40, 0xff]);
            fill_rect(buf, size, [pad + 14, ry + 5, 3, row_h - 10], [0xae, 0x81, 0xff, 0xff]);
        }
        let fg = if selected { [0xf8, 0xf8, 0xf2, 0xff] } else { [0xcf, 0xcf, 0xc2, 0xff] };
        let row_label = format!("{}  ({})", entry.code, entry.keywords);
        let clipped: String = row_label.chars().take(58).collect();
        draw_text(buf, size, &clipped, pad + 24, ry + 11, 1, fg);
    }
}

pub(super) fn rasterize_lockscreen(
    buf: &mut [u8],
    bw: i32,
    bh: i32,
    state: &crate::ShellState,
) {
    let size = (bw as u32, bh as u32);
    fill_rect(buf, size, [0, 0, bw, bh], [0x14, 0x15, 0x11, 0xff]);

    let card_w = 380.min((bw - 40).max(260));
    let card_h = 190;
    let cx = (bw - card_w) / 2;
    let cy = (bh - card_h) / 2;
    let card = [cx, cy, card_w, card_h];
    fill_rounded_rect(buf, size, card, 12.0, [0x24, 0x25, 0x1f, 0xff]);
    stroke_rounded_rect(buf, size, card, 12.0, 1.5, [0x66, 0xd9, 0xef, 0xe0]);

    draw_text(buf, size, "SESSION LOCKED", cx + 22, cy + 22, 2, [0x66, 0xd9, 0xef, 0xff]);
    let user_line = format!("User: {}", state.lockscreen.username);
    draw_text(buf, size, &user_line, cx + 22, cy + 54, 1, [0xa6, 0xe2, 0x2e, 0xff]);

    let box_rect = [cx + 22, cy + 78, card_w - 44, 30];
    fill_rounded_rect(buf, size, box_rect, 6.0, [0x1a, 0x1b, 0x16, 0xff]);
    stroke_rounded_rect(buf, size, box_rect, 6.0, 1.0, [0x4f, 0x4e, 0x42, 0xff]);
    let dots: String = if state.lockscreen.password.is_empty() {
        String::new()
    } else {
        "*".repeat(state.lockscreen.password.len().min(36))
    };
    let display = if dots.is_empty() {
        "Enter password...".to_string()
    } else {
        format!("{dots}_")
    };
    let fg = if dots.is_empty() { [0x75, 0x71, 0x5e, 0xff] } else { [0xf8, 0xf8, 0xf2, 0xff] };
    draw_text(buf, size, &display, cx + 32, cy + 89, 1, fg);

    if state.lockscreen.verifying {
        draw_text(buf, size, "Verifying...", cx + 22, cy + 124, 1, [0xe6, 0xdb, 0x74, 0xff]);
    } else if let Some(ref err) = state.lockscreen.error {
        draw_text(buf, size, err, cx + 22, cy + 124, 1, [0xf9, 0x26, 0x72, 0xff]);
    } else {
        draw_text(buf, size, "Press Enter to unlock", cx + 22, cy + 124, 1, [0x90, 0x8e, 0x7a, 0xff]);
    }
}

pub(super) fn rasterize_clipboard(
    buf: &mut [u8],
    bw: i32,
    bh: i32,
    pad: i32,
    state: &crate::ShellState,
) {
    let size = (bw as u32, bh as u32);
    let [_, _, w, h] = state.clipboard.geometry;
    let panel_rect = [pad, pad, w, h];
    draw_soft_shadow(buf, size, panel_rect, 10.0, pad, 62);
    fill_rounded_rect(buf, size, panel_rect, 10.0, [0x24, 0x25, 0x1f, 0xf8]);
    stroke_rounded_rect(buf, size, panel_rect, 10.0, 1.0, [0x50, 0x4f, 0x43, 0xf0]);
    draw_top_specular(buf, size, panel_rect, 10.0, 24);

    let (title, accent) = if state.clipboard.delete_mode {
        ("DELETE CLIPBOARD", [0xf9, 0x26, 0x72, 0xff])
    } else {
        ("CLIPBOARD HISTORY", [0xa6, 0xe2, 0x2e, 0xff])
    };
    draw_text(buf, size, title, pad + 16, pad + 14, 1, accent);

    let filtered = state.clipboard.filtered_entries();
    let count_badge = format!("{} items", filtered.len());
    let bw_badge = count_badge.chars().count() as i32 * 6 + 12;
    let bx_badge = (pad + w - bw_badge - 14).max(pad + 160);
    fill_rounded_rect(buf, size, [bx_badge, pad + 10, bw_badge, 17], 4.5, [0x23, 0x35, 0x39, 0xff]);
    draw_text(buf, size, &count_badge, bx_badge + 6, pad + 15, 1, [0x66, 0xd9, 0xef, 0xff]);

    fill_rounded_rect(buf, size, [pad + 14, pad + 34, w - 28, 25], 6.0, [0x1c, 0x1d, 0x18, 0xff]);
    stroke_rounded_rect(buf, size, [pad + 14, pad + 34, w - 28, 25], 6.0, 1.0, [0x42, 0x41, 0x37, 0xff]);
    draw_text(buf, size, ">", pad + 22, pad + 43, 1, accent);
    if state.clipboard.query.is_empty() {
        draw_text(buf, size, "Filter clipboard...", pad + 36, pad + 43, 1, [0x75, 0x71, 0x5e, 0xff]);
    } else {
        let prompt = format!("{}_", state.clipboard.query);
        draw_text(buf, size, &prompt, pad + 36, pad + 43, 1, [0xf8, 0xf8, 0xf2, 0xff]);
    }

    let list_y = pad + 68;
    let row_h = 34;
    if filtered.is_empty() {
        draw_text(buf, size, "Clipboard history is empty", pad + 22, list_y + 12, 1, [0x75, 0x71, 0x5e, 0xff]);
        return;
    }

    let max_rows = 9usize;
    let total = filtered.len();
    let start = if state.clipboard.selected_index >= max_rows {
        state.clipboard.selected_index + 1 - max_rows
    } else {
        0
    };
    for (vis_idx, entry) in filtered.iter().skip(start).take(max_rows).enumerate() {
        let idx = start + vis_idx;
        let ry = list_y + (vis_idx as i32) * row_h;
        let selected = idx == state.clipboard.selected_index;
        if selected {
            let sel_bg = if state.clipboard.delete_mode {
                [0x44, 0x20, 0x2a, 0xff]
            } else {
                [0x2b, 0x36, 0x3a, 0xff]
            };
            fill_rounded_rect(buf, size, [pad + 12, ry + 2, w - 24, row_h - 4], 6.0, sel_bg);
            fill_rect(buf, size, [pad + 14, ry + 6, 3, row_h - 12], accent);
        }
        let fg = if selected { [0xf8, 0xf8, 0xf2, 0xff] } else { [0xcf, 0xcf, 0xc2, 0xff] };
        if let Some(img) = &entry.image {
            fill_rounded_rect(buf, size, [pad + 22, ry + 8, 28, 18], 4.0, [0x23, 0x35, 0x39, 0xff]);
            draw_text(buf, size, "IMG", pad + 27, ry + 14, 1, [0x66, 0xd9, 0xef, 0xff]);
            let _ = img;
            draw_text(buf, size, clip_str(&entry.preview, 54), pad + 56, ry + 13, 1, fg);
        } else {
            draw_text(buf, size, clip_str(&entry.preview, 62), pad + 24, ry + 13, 1, fg);
        }
    }

    if let Some(sel_entry) = filtered.get(state.clipboard.selected_index) {
        if let Some(img) = &sel_entry.image {
            if !img.thumb_rgba.is_empty() && img.thumb_w > 0 && img.thumb_h > 0 {
                let vis_count = filtered.len().clamp(1, max_rows) as i32;
                let preview_y = list_y + vis_count * row_h + 4;
                let box_h = crate::ui::clipboard::PREVIEW_PANE_HEIGHT - 12;
                if preview_y + box_h <= pad + h - 6 {
                    let box_rect = [pad + 14, preview_y, w - 28, box_h];
                    fill_rounded_rect(buf, size, box_rect, 6.0, [0x1a, 0x1b, 0x16, 0xff]);
                    stroke_rounded_rect(buf, size, box_rect, 6.0, 1.0, [0x42, 0x41, 0x37, 0xff]);
                    let tw = img.thumb_w as i32;
                    let th = img.thumb_h as i32;
                    let tx = pad + 24 + ((220 - tw) / 2).max(0);
                    let ty = preview_y + ((box_h - th) / 2).max(0);
                    blit_premul(buf, size, &img.thumb_rgba, tw, th, tx, ty);
                    let dim = format!("{} x {}", img.width, img.height);
                    draw_text(buf, size, &dim, pad + 256, preview_y + 28, 1, [0x66, 0xd9, 0xef, 0xff]);
                    draw_text(buf, size, &img.mime, pad + 256, preview_y + 46, 1, [0xa6, 0xe2, 0x2e, 0xff]);
                    let kb = img.bytes.len().div_ceil(1024);
                    let sz = format!("{kb} KB");
                    draw_text(buf, size, &sz, pad + 256, preview_y + 64, 1, [0xcf, 0xcf, 0xc2, 0xff]);
                    draw_text(buf, size, "Enter: copy", pad + 256, preview_y + 88, 1, [0x75, 0x71, 0x5e, 0xff]);
                }
            }
        }
    }
    let _ = total;
}

pub(super) fn rasterize_screenshot_overlay(
    buf: &mut [u8],
    bw: i32,
    bh: i32,
    state: &crate::ShellState,
) {
    let size = (bw as u32, bh as u32);
    let shot = &state.screenshot;
    let hl = shot.active_highlight_rect();
    let expected = (bw.max(0) as usize) * (bh.max(0) as usize) * 4;
    let has_frozen = shot.frozen_w as i32 == bw
        && shot.frozen_h as i32 == bh
        && shot.frozen_rgba.len() >= expected;

    if has_frozen {
        for y in 0..bh.max(0) {
            let row_off = y as usize * bw as usize * 4;
            for x in 0..bw.max(0) {
                let in_hl = hl.is_some_and(|[hx, hy, hw, hh]| {
                    x >= hx && x < hx + hw && y >= hy && y < hy + hh
                });
                let off = row_off + x as usize * 4;
                let r = shot.frozen_rgba[off];
                let g = shot.frozen_rgba[off + 1];
                let b = shot.frozen_rgba[off + 2];
                if in_hl {
                    buf[off] = r;
                    buf[off + 1] = g;
                    buf[off + 2] = b;
                    buf[off + 3] = 255;
                } else {
                    buf[off] = (r as u16 * 12 / 25) as u8;
                    buf[off + 1] = (g as u16 * 12 / 25) as u8;
                    buf[off + 2] = (b as u16 * 12 / 25) as u8;
                    buf[off + 3] = 255;
                }
            }
        }
    } else {
        // Fallback translucent dim when no frozen buffer is attached (e.g. unit tests)
        for px in buf.as_chunks_mut::<4>().0 {
            px[0] = 0x18;
            px[1] = 0x19;
            px[2] = 0x14;
            px[3] = 0xb0;
        }
    }

    let accent = match shot.mode {
        Some(crate::ui::screenshot::ScreenshotMode::Window) => [0x66, 0xd9, 0xef, 0xff],
        _ => [0xa6, 0xe2, 0x2e, 0xff],
    };

    if let Some([hx, hy, hw, hh]) = hl {
        stroke_rounded_rect(buf, size, [hx, hy, hw, hh], 0.0, 2.0, accent);
        let badge = if shot.mode == Some(crate::ui::screenshot::ScreenshotMode::Window)
            && !shot.hovered_label.is_empty()
        {
            shot.hovered_label.clone()
        } else {
            format!("{hw} x {hh}")
        };
        let label = clip_str(&badge, 56);
        let tw = (label.len() as i32 * 6 + 16).min(bw - 16).max(60);
        let bx = hx.clamp(8, (bw - tw - 8).max(8));
        let by = if hy >= 28 { hy - 26 } else { (hy + 6).min((bh - 28).max(4)) };
        fill_rounded_rect(buf, size, [bx, by, tw, 22], 5.0, [0x24, 0x25, 0x1f, 0xf2]);
        stroke_rounded_rect(buf, size, [bx, by, tw, 22], 5.0, 1.0, accent);
        draw_text(buf, size, label, bx + 8, by + 7, 1, [0xf8, 0xf8, 0xf2, 0xff]);
    }

    let hint = match shot.mode {
        Some(crate::ui::screenshot::ScreenshotMode::Window) => {
            "Click window or Enter to capture  |  Right-click / Esc to cancel"
        }
        _ => "Drag to select region  |  Right-click / Esc to cancel",
    };
    let hw = (hint.len() as i32 * 6 + 24).min(bw - 16).max(160);
    let hx = ((bw - hw) / 2).max(8);
    let hy = (bh - 42).max(8);
    fill_rounded_rect(buf, size, [hx, hy, hw, 26], 6.0, [0x24, 0x25, 0x1f, 0xec]);
    stroke_rounded_rect(buf, size, [hx, hy, hw, 26], 6.0, 1.0, accent);
    draw_text(buf, size, hint, hx + 12, hy + 9, 1, [0xf8, 0xf8, 0xf2, 0xff]);
}

pub(super) fn rasterize_sysmenu(
    buf: &mut [u8],
    bw: i32,
    bh: i32,
    pad: i32,
    state: &crate::ShellState,
    now: std::time::Instant,
) {
    let size = (bw as u32, bh as u32);
    let [_, _, w, h] = state.sysmenu.geometry;
    let scale = state.anim_scale();
    let anim = &state.ui_anim;

    let panel_rect = [pad, pad, w, h];
    draw_soft_shadow(buf, size, panel_rect, 10.0, pad, 62);
    fill_rounded_rect(buf, size, panel_rect, 10.0, [0x24, 0x25, 0x1f, 0xf8]);
    stroke_rounded_rect(buf, size, panel_rect, 10.0, 1.0, [0x50, 0x4f, 0x43, 0xf0]);
    draw_top_specular(buf, size, panel_rect, 10.0, 24);

    // Clean header with hairline rule
    let title = if state.sysmenu.title.is_empty() {
        "twm SYSTEM"
    } else {
        state.sysmenu.title.as_str()
    };
    draw_text(
        buf,
        size,
        title,
        pad + 16,
        pad + 14,
        2,
        [0xa6, 0xe2, 0x2e, 0xff],
    );
    let badge = format!(
        "{} {}%{}",
        state.layout.to_ascii_uppercase(),
        state.battery.percent,
        if state.power_mode == "game" { " GAME" } else { "" }
    );
    let badge_w = badge.chars().count() as i32 * 6 + 12;
    let badge_x = (pad + w - badge_w - 14).max(pad + 160);
    fill_rounded_rect(buf, size, [badge_x, pad + 12, badge_w, 17], 4.5, [0x23, 0x35, 0x39, 0xff]);
    draw_text(
        buf,
        size,
        &badge,
        badge_x + 6,
        pad + 17,
        1,
        [0x66, 0xd9, 0xef, 0xff],
    );
    fill_rect(buf, size, [pad + 14, pad + 39, w - 28, 1], [0x38, 0x37, 0x2e, 0xd0]);

    // Fuzzy-find input box (y = pad + 44 .. pad + 70)
    fill_rounded_rect(buf, size, [pad + 14, pad + 44, w - 28, 25], 6.0, [0x1c, 0x1d, 0x18, 0xff]);
    stroke_rounded_rect(buf, size, [pad + 14, pad + 44, w - 28, 25], 6.0, 1.0, [0x42, 0x41, 0x37, 0xff]);
    draw_text(buf, size, ">", pad + 22, pad + 53, 1, [0xa6, 0xe2, 0x2e, 0xff]);
    if state.sysmenu.query.is_empty() {
        draw_text(buf, size, "Type to filter...", pad + 36, pad + 53, 1, [0x75, 0x71, 0x5e, 0xff]);
    } else {
        let prompt = format!("{}_", state.sysmenu.query);
        draw_text(buf, size, &prompt, pad + 36, pad + 53, 1, [0xf8, 0xf8, 0xf2, 0xff]);
    }

    let hdr_h = crate::ui::sysmenu::SysMenuState::header_height();
    let row_h = crate::ui::sysmenu::SysMenuState::row_height();
    let footer_h = crate::ui::sysmenu::SysMenuState::footer_height();
    let scroll_off = state.sysmenu.scroll_offset();

    // Smoothly gliding selection highlight
    let sel_row_f = (anim.sysmenu_sel.sample(now, scale) - scroll_off as f32).max(0.0);
    let glide_ry = pad + hdr_h + (sel_row_f * row_h as f32).round() as i32;
    if glide_ry + row_h <= pad + h - footer_h {
        fill_rounded_rect(
            buf,
            size,
            [pad + 12, glide_ry + 2, w - 24, row_h - 4],
            6.0,
            [0x37, 0x36, 0x2d, 0xff],
        );
        fill_rounded_rect(
            buf,
            size,
            [pad + 13, glide_ry + 7, 3, row_h - 14],
            1.5,
            [0x66, 0xd9, 0xef, 0xff],
        );
    }

    for (vis_row, (idx, item)) in state
        .sysmenu
        .items
        .iter()
        .enumerate()
        .skip(scroll_off)
        .enumerate()
    {
        let ry = pad + hdr_h + vis_row as i32 * row_h;
        if ry + row_h > pad + h - footer_h {
            break;
        }
        let selected = idx == state.sysmenu.selected_index;
        let hov = anim.hover_amount(HoverTarget::SysMenuItem(idx), now, scale);
        if !selected && hov > 0.02 {
            fill_rounded_rect(
                buf,
                size,
                [pad + 12, ry + 2, w - 24, row_h - 4],
                6.0,
                [0x31, 0x30, 0x28, (hov * 180.0) as u8],
            );
        }
        let fg = if selected {
            [0x66, 0xd9, 0xef, 0xff]
        } else {
            lerp_rgba([0xf0, 0xf0, 0xe8, 0xff], [0xff, 0xff, 0xf8, 0xff], hov)
        };
        let num = if idx < 9 {
            format!("{:>2}.", idx + 1)
        } else if idx == 9 {
            " 0.".to_string()
        } else {
            "  .".to_string()
        };
        draw_text(buf, size, &num, pad + 20, ry + 13, 1, [0x74, 0x70, 0x5d, 0xff]);
        draw_text(buf, size, &item.label, pad + 44, ry + 13, 1, fg);
        let hint_len = item.hint.chars().count() as i32 * 6;
        let hint_x = (pad + w - hint_len - 20).max(pad + 200);
        draw_text(
            buf,
            size,
            &item.hint,
            hint_x,
            ry + 13,
            1,
            if selected {
                [0xe6, 0xdb, 0x74, 0xff]
            } else {
                [0x8f, 0x89, 0x62, 0xff]
            },
        );
    }

    if state.sysmenu.items.is_empty() {
        draw_text(
            buf,
            size,
            "(no matches)",
            pad + 24,
            pad + hdr_h + 13,
            1,
            [0x75, 0x71, 0x5e, 0xff],
        );
    }

    fill_rect(buf, size, [pad + 14, pad + h - 27, w - 28, 1], [0x38, 0x37, 0x2e, 0xd0]);
    let footer_hint = if state.sysmenu.stack.is_empty() {
        "[C-j/k] Move  [Mod+1-0] Pick  [Esc] Close"
    } else {
        "[C-j/k] Move  [Mod+1-0] Pick  [Esc] Back"
    };
    draw_text(
        buf,
        size,
        footer_hint,
        pad + 18,
        pad + h - 18,
        1,
        [0x7c, 0x78, 0x64, 0xff],
    );
}

pub(super) fn rasterize_volume_popup(
    buf: &mut [u8],
    bw: i32,
    bh: i32,
    pad: i32,
    vol: &crate::ui::volume::VolumePopupState,
) {
    let size = (bw as u32, bh as u32);
    let [gx, gy, gw, gh] = vol.geometry;
    let panel = [pad, pad, gw, gh];

    draw_soft_shadow(buf, size, panel, 10.0, pad, 64);
    fill_rounded_rect(buf, size, panel, 10.0, [0x26, 0x27, 0x21, 0xf4]);
    draw_top_specular(buf, size, panel, 10.0, 26);

    let border_col = if vol.muted {
        [0xf9, 0x26, 0x72, 0xe8]
    } else {
        [0x66, 0xd9, 0xef, 0xe8]
    };
    stroke_rounded_rect(buf, size, panel, 10.0, 1.5, border_col);

    // Header: ♪ AUDIO + percentage
    let header_col = if vol.muted {
        [0xf9, 0x26, 0x72, 0xff]
    } else {
        [0x66, 0xd9, 0xef, 0xff]
    };
    draw_text(buf, size, "\u{266a} AUDIO", pad + 14, pad + 13, 1, header_col);
    let pct_str = if vol.muted {
        "MUTED".to_string()
    } else {
        format!("{:>3}%", vol.volume_pct)
    };
    let pct_x = pad + gw - 14 - (pct_str.chars().count() as i32 * 6);
    draw_text(
        buf,
        size,
        &pct_str,
        pct_x,
        pad + 13,
        1,
        if vol.muted {
            [0xf9, 0x26, 0x72, 0xff]
        } else {
            [0xf8, 0xf8, 0xf2, 0xff]
        },
    );

    // Sink name
    let max_sink_chars = ((gw - 28) / 6).max(8) as usize;
    let sink_label: String = if vol.sink_name.chars().count() > max_sink_chars {
        let mut s: String = vol
            .sink_name
            .chars()
            .take(max_sink_chars.saturating_sub(1))
            .collect();
        s.push('~');
        s
    } else {
        vol.sink_name.clone()
    };
    draw_text(
        buf,
        size,
        &sink_label,
        pad + 14,
        pad + 30,
        1,
        [0xa6, 0xa6, 0x9a, 0xff],
    );

    // Slider track
    let sr = vol.slider_rect();
    let sx = sr[0] - gx + pad;
    let sy = sr[1] - gy + pad;
    let sw = sr[2];
    let sh = sr[3];
    let track_y = sy + (sh - 6) / 2;
    fill_rounded_rect(buf, size, [sx, track_y, sw, 6], 3.0, [0x3b, 0x3a, 0x32, 0xff]);

    let fill_ratio = (vol.volume_pct.min(100) as f32) / 100.0;
    let fill_w = ((sw as f32) * fill_ratio).round() as i32;
    let fill_col = if vol.muted {
        [0xf9, 0x26, 0x72, 0xd0]
    } else {
        [0x66, 0xd9, 0xef, 0xff]
    };
    if fill_w > 0 {
        fill_rounded_rect(buf, size, [sx, track_y, fill_w.max(6), 6], 3.0, fill_col);
    }
    let knob_cx = (sx + fill_w).clamp(sx + 5, sx + sw - 5) as f32;
    let knob_cy = (sy + sh / 2) as f32;
    fill_circle_aa(buf, size, knob_cx, knob_cy, 6.5, [0xf8, 0xf8, 0xf2, 0xff]);
    stroke_circle_aa(buf, size, knob_cx, knob_cy, 6.5, 1.2, fill_col);

    // Buttons: [-5], [+5], [MUTE], [MIC]
    let draw_btn = |buf: &mut [u8], r: [i32; 4], label: &str, bg: [u8; 4], border: [u8; 4], fg: [u8; 4]| {
        let bx = r[0] - gx + pad;
        let by = r[1] - gy + pad;
        let bw_r = r[2];
        let bh_r = r[3];
        fill_rounded_rect(buf, size, [bx, by, bw_r, bh_r], 5.0, bg);
        stroke_rounded_rect(buf, size, [bx, by, bw_r, bh_r], 5.0, 1.0, border);
        let tw = label.chars().count() as i32 * 6;
        let tx = bx + (bw_r - tw) / 2;
        let ty = by + (bh_r - 7) / 2;
        draw_text(buf, size, label, tx, ty, 1, fg);
    };

    draw_btn(
        buf,
        vol.vol_down_rect(),
        "-5",
        [0x34, 0x35, 0x2d, 0xff],
        [0x50, 0x4f, 0x45, 0xff],
        [0xf8, 0xf8, 0xf2, 0xff],
    );
    draw_btn(
        buf,
        vol.vol_up_rect(),
        "+5",
        [0x34, 0x35, 0x2d, 0xff],
        [0x50, 0x4f, 0x45, 0xff],
        [0xf8, 0xf8, 0xf2, 0xff],
    );
    draw_btn(
        buf,
        vol.mute_rect(),
        if vol.muted { "UNMUTE" } else { "MUTE" },
        if vol.muted {
            [0x46, 0x22, 0x2f, 0xff]
        } else {
            [0x24, 0x36, 0x3b, 0xff]
        },
        if vol.muted {
            [0xf9, 0x26, 0x72, 0xe0]
        } else {
            [0x66, 0xd9, 0xef, 0xc0]
        },
        if vol.muted {
            [0xff, 0xc8, 0xd8, 0xff]
        } else {
            [0xf8, 0xf8, 0xf2, 0xff]
        },
    );
    draw_btn(
        buf,
        vol.mic_mute_rect(),
        if vol.mic_muted { "MIC OFF" } else { "MIC ON" },
        if vol.mic_muted {
            [0x44, 0x24, 0x2c, 0xff]
        } else {
            [0x2a, 0x38, 0x24, 0xff]
        },
        if vol.mic_muted {
            [0xf9, 0x26, 0x72, 0xc0]
        } else {
            [0xa6, 0xe2, 0x2e, 0xc0]
        },
        [0xf8, 0xf8, 0xf2, 0xff],
    );

    // Output devices (sinks)
    if !vol.sinks.is_empty() {
        let sec_y = vol.sinks_section_y() - gy + pad;
        fill_rect(buf, size, [pad + 14, sec_y + 2, gw - 28, 1], [0x49, 0x48, 0x3e, 0xc0]);
        draw_text(buf, size, "OUTPUT DEVICE", pad + 14, sec_y + 8, 1, [0xa6, 0xa6, 0x9a, 0xff]);
        for (idx, sink) in vol
            .sinks
            .iter()
            .take(crate::ui::volume::MAX_VISIBLE_SINKS)
            .enumerate()
        {
            let r = vol.sink_rect(idx);
            let rx = r[0] - gx + pad;
            let ry = r[1] - gy + pad;
            let rw = r[2];
            let rh = r[3];
            let (bg, border, fg) = if sink.is_default {
                ([0x24, 0x36, 0x3b, 0xff], [0x66, 0xd9, 0xef, 0xe0], [0x66, 0xd9, 0xef, 0xff])
            } else {
                ([0x2e, 0x2f, 0x28, 0xff], [0x49, 0x48, 0x3e, 0xc0], [0xc8, 0xc8, 0xbe, 0xff])
            };
            fill_rounded_rect(buf, size, [rx, ry, rw, rh], 5.0, bg);
            stroke_rounded_rect(buf, size, [rx, ry, rw, rh], 5.0, 1.0, border);
            let prefix = if sink.is_default { "> " } else { "  " };
            let max_chars = ((rw - 16) / 6).max(6) as usize;
            let full = format!("{prefix}{}", sink.description);
            let label: String = if full.chars().count() > max_chars {
                let mut s: String = full.chars().take(max_chars.saturating_sub(1)).collect();
                s.push('~');
                s
            } else {
                full
            };
            draw_text(buf, size, &label, rx + 8, ry + 6, 1, fg);
        }
    }

    // App audio streams
    if !vol.apps.is_empty() {
        let sec_y = vol.apps_section_y() - gy + pad;
        fill_rect(buf, size, [pad + 14, sec_y + 2, gw - 28, 1], [0x49, 0x48, 0x3e, 0xc0]);
        draw_text(buf, size, "APPS", pad + 14, sec_y + 8, 1, [0xa6, 0xa6, 0x9a, 0xff]);
        for (idx, app) in vol
            .apps
            .iter()
            .take(crate::ui::volume::MAX_VISIBLE_APPS)
            .enumerate()
        {
            let row_y = vol.app_row_y(idx) - gy + pad;
            let max_chars = ((gw - 74) / 6).max(8) as usize;
            let name: String = if app.name.chars().count() > max_chars {
                let mut s: String = app.name.chars().take(max_chars.saturating_sub(1)).collect();
                s.push('~');
                s
            } else {
                app.name.clone()
            };
            draw_text(buf, size, &name, pad + 14, row_y + 3, 1, [0xf8, 0xf8, 0xf2, 0xff]);
            let pct_lbl = if app.muted {
                "MUTE".to_string()
            } else {
                format!("{:>3}%", app.volume_pct)
            };
            draw_text(
                buf,
                size,
                &pct_lbl,
                pad + gw - 52,
                row_y + 3,
                1,
                if app.muted {
                    [0xf9, 0x26, 0x72, 0xff]
                } else {
                    [0xa6, 0xe2, 0x2e, 0xff]
                },
            );

            let asr = vol.app_slider_rect(idx);
            let ax = asr[0] - gx + pad;
            let ay = asr[1] - gy + pad;
            let aw = asr[2];
            let ah = asr[3];
            let track_y = ay + (ah - 4) / 2;
            fill_rounded_rect(buf, size, [ax, track_y, aw, 4], 2.0, [0x3b, 0x3a, 0x32, 0xff]);
            let ratio = (app.volume_pct.min(100) as f32) / 100.0;
            let fw = ((aw as f32) * ratio).round() as i32;
            let col = if app.muted {
                [0xf9, 0x26, 0x72, 0xd0]
            } else {
                [0xa6, 0xe2, 0x2e, 0xff]
            };
            if fw > 0 {
                fill_rounded_rect(buf, size, [ax, track_y, fw.max(4), 4], 2.0, col);
            }
            let kcx = (ax + fw).clamp(ax + 4, ax + aw - 4) as f32;
            let kcy = (ay + ah / 2) as f32;
            fill_circle_aa(buf, size, kcx, kcy, 4.5, [0xf8, 0xf8, 0xf2, 0xff]);

            let mr = vol.app_mute_rect(idx);
            draw_btn(
                buf,
                mr,
                if app.muted { "UNM" } else { "MUTE" },
                if app.muted {
                    [0x46, 0x22, 0x2f, 0xff]
                } else {
                    [0x34, 0x35, 0x2d, 0xff]
                },
                if app.muted {
                    [0xf9, 0x26, 0x72, 0xe0]
                } else {
                    [0x50, 0x4f, 0x45, 0xff]
                },
                [0xf8, 0xf8, 0xf2, 0xff],
            );
        }
    }
}

pub(super) fn rasterize_night_light_popup(
    buf: &mut [u8],
    bw: i32,
    bh: i32,
    pad: i32,
    nl: &crate::ui::night_light::NightLightState,
) {
    let size = (bw as u32, bh as u32);
    let [gx, gy, gw, gh] = nl.geometry;
    let panel = [pad, pad, gw, gh];

    draw_panel_chrome(
        buf,
        size,
        panel,
        10.0,
        pad,
        64,
        [0x26, 0x27, 0x21, 0xf4],
        1.5,
        [0xfd, 0x97, 0x1f, 0xe8],
        26,
    );

    draw_text(buf, size, "NIGHT LIGHT", pad + 14, pad + 14, 1, [0xfd, 0x97, 0x1f, 0xff]);
    let k_str = format!("{}K", nl.kelvin);
    draw_text(buf, size, &k_str, pad + 14, pad + 30, 1, [0xf8, 0xf8, 0xf2, 0xff]);

    let tbr = nl.toggle_btn_rect();
    let (tbg, tborder, tfg, tlbl) = if nl.enabled {
        ([0x3b, 0x2c, 0x1e, 0xff], [0xfd, 0x97, 0x1f, 0xe0], [0xfd, 0x97, 0x1f, 0xff], "ON")
    } else {
        ([0x34, 0x35, 0x2d, 0xff], [0x50, 0x4f, 0x45, 0xff], [0xa6, 0xa6, 0x9a, 0xff], "OFF")
    };
    draw_pill_button(
        buf,
        size,
        [tbr[0] - gx + pad, tbr[1] - gy + pad, tbr[2], tbr[3]],
        5.0,
        tbg,
        tborder,
        tfg,
        tlbl,
    );

    let sr = nl.slider_rect();
    let span = (crate::ui::night_light::MAX_KELVIN - crate::ui::night_light::MIN_KELVIN) as f32;
    let fill_ratio = (nl.kelvin.saturating_sub(crate::ui::night_light::MIN_KELVIN)) as f32 / span;
    draw_slider(
        buf,
        size,
        [sr[0] - gx + pad, sr[1] - gy + pad, sr[2], sr[3]],
        fill_ratio,
        [0xfd, 0x97, 0x1f, 0xff],
    );

    let draw_btn = |buf: &mut [u8], r: [i32; 4], label: &str, active: bool| {
        let (bg, border, fg) = if active {
            ([0x3b, 0x2c, 0x1e, 0xff], [0xfd, 0x97, 0x1f, 0xe0], [0xfd, 0x97, 0x1f, 0xff])
        } else {
            ([0x34, 0x35, 0x2d, 0xff], [0x50, 0x4f, 0x45, 0xff], [0xf8, 0xf8, 0xf2, 0xff])
        };
        draw_pill_button(
            buf,
            size,
            [r[0] - gx + pad, r[1] - gy + pad, r[2], r[3]],
            5.0,
            bg,
            border,
            fg,
            label,
        );
    };

    draw_btn(buf, nl.step_down_rect(), "-250", false);
    draw_btn(buf, nl.step_up_rect(), "+250", false);
    for (k, r) in nl.preset_rects() {
        let lbl = format!("{k}K");
        let active = nl.enabled && (nl.kelvin as i32 - k as i32).abs() <= 100;
        draw_btn(buf, r, &lbl, active);
    }
}

pub(super) fn rasterize_brightness_popup(
    buf: &mut [u8],
    bw: i32,
    bh: i32,
    pad: i32,
    brt: &crate::ui::bar_popups::BrightnessPopupState,
) {
    let size = (bw as u32, bh as u32);
    let [gx, gy, gw, gh] = brt.geometry;
    let panel = [pad, pad, gw, gh];

    draw_panel_chrome(
        buf,
        size,
        panel,
        10.0,
        pad,
        64,
        [0x26, 0x27, 0x21, 0xf4],
        1.5,
        [0xe6, 0xdb, 0x74, 0xe8],
        26,
    );

    draw_text(buf, size, "\u{2600} BRIGHTNESS", pad + 14, pad + 13, 1, [0xe6, 0xdb, 0x74, 0xff]);
    let pct_str = format!("{:>3}%", brt.brightness_pct);
    let pct_x = pad + gw - 14 - (pct_str.chars().count() as i32 * 6);
    draw_text(buf, size, &pct_str, pct_x, pad + 13, 1, [0xf8, 0xf8, 0xf2, 0xff]);

    draw_text(buf, size, &brt.device_name, pad + 14, pad + 30, 1, [0xa6, 0xa6, 0x9a, 0xff]);

    let sr = brt.slider_rect();
    let fill_ratio = (brt.brightness_pct.min(100) as f32) / 100.0;
    draw_slider(
        buf,
        size,
        [sr[0] - gx + pad, sr[1] - gy + pad, sr[2], sr[3]],
        fill_ratio,
        [0xe6, 0xdb, 0x74, 0xff],
    );

    let draw_btn = |buf: &mut [u8], r: [i32; 4], label: &str, active: bool| {
        let (bg, border, fg) = if active {
            ([0x3b, 0x38, 0x22, 0xff], [0xe6, 0xdb, 0x74, 0xe0], [0xe6, 0xdb, 0x74, 0xff])
        } else {
            ([0x34, 0x35, 0x2d, 0xff], [0x50, 0x4f, 0x45, 0xff], [0xf8, 0xf8, 0xf2, 0xff])
        };
        draw_pill_button(
            buf,
            size,
            [r[0] - gx + pad, r[1] - gy + pad, r[2], r[3]],
            5.0,
            bg,
            border,
            fg,
            label,
        );
    };

    draw_btn(buf, brt.step_down_rect(), "-5", false);
    draw_btn(buf, brt.step_up_rect(), "+5", false);
    for (pct, r) in brt.preset_rects() {
        let lbl = format!("{pct}%");
        let active = (brt.brightness_pct as i32 - pct as i32).abs() <= 2;
        draw_btn(buf, r, &lbl, active);
    }
}

pub(super) fn rasterize_battery_popup(
    buf: &mut [u8],
    bw: i32,
    bh: i32,
    pad: i32,
    bat: &crate::ui::bar_popups::BatteryPopupState,
) {
    let size = (bw as u32, bh as u32);
    let [gx, gy, gw, gh] = bat.geometry;
    let panel = [pad, pad, gw, gh];

    draw_soft_shadow(buf, size, panel, 10.0, pad, 64);
    fill_rounded_rect(buf, size, panel, 10.0, [0x26, 0x27, 0x21, 0xf4]);
    draw_top_specular(buf, size, panel, 10.0, 26);
    stroke_rounded_rect(buf, size, panel, 10.0, 1.5, [0xa6, 0xe2, 0x2e, 0xe8]);

    let title = if bat.charging { "\u{26a1} POWER" } else { "\u{25ae} POWER" };
    draw_text(buf, size, title, pad + 14, pad + 13, 1, [0xa6, 0xe2, 0x2e, 0xff]);
    let pct_str = format!("{}%", bat.percent);
    let pct_x = pad + gw - 14 - (pct_str.chars().count() as i32 * 6);
    draw_text(buf, size, &pct_str, pct_x, pad + 13, 1, [0xf8, 0xf8, 0xf2, 0xff]);
    draw_text(
        buf,
        size,
        if bat.charging { "Charging - Select profile" } else { "Discharging - Select profile" },
        pad + 14,
        pad + 30,
        1,
        [0xa6, 0xa6, 0x9a, 0xff],
    );

    for (idx, (id, label, desc)) in crate::ui::bar_popups::POWER_PROFILES.iter().enumerate() {
        let r = bat.profile_rect(idx);
        let rx = r[0] - gx + pad;
        let ry = r[1] - gy + pad;
        let rw = r[2];
        let rh = r[3];
        let active = bat.active_profile == *id;
        let accent = match *id {
            "power-saver" => [0xa6, 0xe2, 0x2e, 0xff],
            "balanced" => [0x66, 0xd9, 0xef, 0xff],
            _ => [0xf9, 0x26, 0x72, 0xff],
        };
        let bg = if active { [0x32, 0x33, 0x2c, 0xff] } else { [0x2c, 0x2d, 0x26, 0xff] };
        let border = if active { accent } else { [0x49, 0x48, 0x3e, 0xd0] };
        fill_rounded_rect(buf, size, [rx, ry, rw, rh], 6.0, bg);
        stroke_rounded_rect(buf, size, [rx, ry, rw, rh], 6.0, if active { 1.5 } else { 1.0 }, border);
        if active {
            fill_rounded_rect(buf, size, [rx + 4, ry + 6, 3, rh - 12], 1.5, accent);
        }
        draw_text(buf, size, label, rx + 14, ry + 6, 1, if active { accent } else { [0xf8, 0xf8, 0xf2, 0xff] });
        draw_text(buf, size, desc, rx + 14, ry + 18, 1, [0xa6, 0xa6, 0x9a, 0xff]);
    }
}

pub(super) fn rasterize_clock_popup(
    buf: &mut [u8],
    bw: i32,
    bh: i32,
    pad: i32,
    clk: &crate::ui::bar_popups::ClockPopupState,
) {
    let size = (bw as u32, bh as u32);
    let [gx, gy, gw, gh] = clk.geometry;
    let panel = [pad, pad, gw, gh];

    draw_soft_shadow(buf, size, panel, 10.0, pad, 64);
    fill_rounded_rect(buf, size, panel, 10.0, [0x26, 0x27, 0x21, 0xf4]);
    draw_top_specular(buf, size, panel, 10.0, 26);
    stroke_rounded_rect(buf, size, panel, 10.0, 1.5, [0x66, 0xd9, 0xef, 0xe8]);

    // Big time display (scale 2)
    let time_str = format!("{:02}:{:02}:{:02}", clk.hour, clk.min, clk.sec);
    let tw = time_str.chars().count() as i32 * 12;
    draw_text(buf, size, &time_str, pad + (gw - tw) / 2, pad + 14, 2, [0x66, 0xd9, 0xef, 0xff]);

    const WDAYS: [&str; 7] = ["SUNDAY", "MONDAY", "TUESDAY", "WEDNESDAY", "THURSDAY", "FRIDAY", "SATURDAY"];
    const MONTHS: [&str; 12] = [
        "JANUARY", "FEBRUARY", "MARCH", "APRIL", "MAY", "JUNE",
        "JULY", "AUGUST", "SEPTEMBER", "OCTOBER", "NOVEMBER", "DECEMBER",
    ];
    let wday_s = WDAYS.get(clk.wday as usize).copied().unwrap_or("");
    let mon_s = MONTHS.get((clk.month.saturating_sub(1)) as usize).copied().unwrap_or("");
    let date_str = format!("{wday_s}, {:02} {mon_s} {}", clk.day, clk.year);
    let dw = date_str.chars().count() as i32 * 6;
    draw_text(buf, size, &date_str, pad + (gw - dw) / 2, pad + 42, 1, [0xf8, 0xf8, 0xf2, 0xff]);

    fill_rect(buf, size, [pad + 14, pad + 62, gw - 28, 1], [0x49, 0x48, 0x3e, 0xd0]);

    // Month header with < and >
    let draw_small_btn = |buf: &mut [u8], r: [i32; 4], lbl: &str| {
        let bx = r[0] - gx + pad;
        let by = r[1] - gy + pad;
        fill_rounded_rect(buf, size, [bx, by, r[2], r[3]], 4.0, [0x34, 0x35, 0x2d, 0xff]);
        stroke_rounded_rect(buf, size, [bx, by, r[2], r[3]], 4.0, 1.0, [0x50, 0x4f, 0x45, 0xff]);
        let lw = lbl.chars().count() as i32 * 6;
        draw_text(buf, size, lbl, bx + (r[2] - lw) / 2, by + (r[3] - 7) / 2, 1, [0xf8, 0xf8, 0xf2, 0xff]);
    };
    draw_small_btn(buf, clk.prev_month_rect(), "<");
    draw_small_btn(buf, clk.next_month_rect(), ">");

    let view_mon = MONTHS.get((clk.view_month.saturating_sub(1)) as usize).copied().unwrap_or("");
    let hdr = format!("{view_mon} {}", clk.view_year);
    let hw = hdr.chars().count() as i32 * 6;
    draw_text(buf, size, &hdr, pad + (gw - hw) / 2, pad + 78, 1, [0xe6, 0xdb, 0x74, 0xff]);

    // Weekday headers
    const HDR_DAYS: [&str; 7] = ["MO", "TU", "WE", "TH", "FR", "SA", "SU"];
    let cell_w = (gw - 28) / 7;
    let start_x = pad + 14;
    let hdr_y = pad + 100;
    for (i, d) in HDR_DAYS.iter().enumerate() {
        let cx = start_x + i as i32 * cell_w + (cell_w - 12) / 2;
        draw_text(buf, size, d, cx, hdr_y, 1, [0x75, 0x71, 0x5e, 0xff]);
    }

    // Calendar days
    let first_col = crate::ui::bar_popups::first_weekday_monday(clk.view_year, clk.view_month) as i32;
    let total_days = crate::ui::bar_popups::days_in_month(clk.view_year, clk.view_month);
    let is_current_month = clk.view_year == clk.year && clk.view_month == clk.month;
    for d in 1..=total_days {
        let slot = first_col + (d as i32 - 1);
        let col = slot % 7;
        let row = slot / 7;
        let cx = start_x + col * cell_w;
        let cy = pad + 116 + row * 19;
        let is_today = is_current_month && d == clk.day;
        if is_today {
            fill_rounded_rect(buf, size, [cx + 3, cy - 2, cell_w - 6, 15], 4.0, [0x66, 0xd9, 0xef, 0xff]);
        }
        let lbl = format!("{:>2}", d);
        let fg = if is_today {
            [0x22, 0x23, 0x1e, 0xff]
        } else if col >= 5 {
            [0xa6, 0xa6, 0x9a, 0xff]
        } else {
            [0xf8, 0xf8, 0xf2, 0xff]
        };
        draw_text(buf, size, &lbl, cx + (cell_w - 12) / 2, cy + 2, 1, fg);
    }

    draw_small_btn(buf, clk.today_rect(), "TODAY");
}

pub(super) fn rasterize_notifications(
    buf: &mut [u8],
    bw: i32,
    bh: i32,
    pad: i32,
    origin_y: i32,
    items: &[crate::ui::notifications::NotificationItem],
) {
    use crate::ui::notifications::{wrap_lines, NotificationUrgency};

    let size = (bw as u32, bh as u32);
    for item in items.iter().rev() {
        let [_, iy, iw, ih] = item.geometry;
        let lx = pad;
        let ly = (iy - origin_y) + pad;
        let panel = [lx, ly, iw, ih];

        let (accent, bg) = match item.urgency {
            NotificationUrgency::Low => ([0x75, 0x71, 0x5e, 0xe0], [0x24, 0x25, 0x1f, 0xf0]),
            NotificationUrgency::Normal => ([0x66, 0xd9, 0xef, 0xe8], [0x28, 0x29, 0x23, 0xf2]),
            NotificationUrgency::Critical => ([0xf9, 0x26, 0x72, 0xf5], [0x33, 0x20, 0x27, 0xf6]),
        };

        draw_soft_shadow(buf, size, panel, 8.0, pad, 56);
        fill_rounded_rect(buf, size, panel, 8.0, bg);
        draw_top_specular(buf, size, panel, 8.0, 22);
        stroke_rounded_rect(buf, size, panel, 8.0, 1.5, accent);

        // Left accent bar
        fill_rounded_rect(buf, size, [lx + 4, ly + 8, 3, ih - 16], 1.5, accent);

        let mut cy = ly + 9;
        if !item.app_name.trim().is_empty() {
            let app: String = item.app_name.chars().take(36).collect();
            draw_text(buf, size, &app.to_uppercase(), lx + 14, cy, 1, accent);
            draw_text(buf, size, "x", lx + iw - 16, cy, 1, [0x75, 0x71, 0x5e, 0xff]);
            cy += 13;
        } else {
            draw_text(buf, size, "x", lx + iw - 16, cy, 1, [0x75, 0x71, 0x5e, 0xff]);
        }

        let sum_lines = wrap_lines(&item.summary, 46, 2);
        if sum_lines.is_empty() {
            draw_text(buf, size, "Notification", lx + 14, cy, 1, [0xf8, 0xf8, 0xf2, 0xff]);
            cy += 12;
        } else {
            for line in sum_lines {
                draw_text(buf, size, &line, lx + 14, cy, 1, [0xf8, 0xf8, 0xf2, 0xff]);
                cy += 12;
            }
        }

        let body_lines = wrap_lines(&item.body, 48, 4);
        if !body_lines.is_empty() {
            cy += 2;
            for line in body_lines {
                draw_text(buf, size, &line, lx + 14, cy, 1, [0xc8, 0xc8, 0xbe, 0xff]);
                cy += 11;
            }
        }
    }
}

pub(super) fn rasterize_polkit_prompt(
    buf: &mut [u8],
    bw: i32,
    bh: i32,
    pad: i32,
    pk: &crate::ui::polkit::PolkitPromptState,
) {
    let size = (bw as u32, bh as u32);
    let [_, _, gw, gh] = pk.geometry;
    let panel = [pad, pad, gw, gh];

    draw_soft_shadow(buf, size, panel, 12.0, pad, 80);
    fill_rounded_rect(buf, size, panel, 12.0, [0x26, 0x27, 0x21, 0xf6]);
    draw_top_specular(buf, size, panel, 12.0, 28);
    stroke_rounded_rect(buf, size, panel, 12.0, 1.5, [0xf9, 0x26, 0x72, 0xe8]);

    draw_text(
        buf,
        size,
        "AUTHENTICATION REQUIRED",
        pad + 18,
        pad + 16,
        1,
        [0xf9, 0x26, 0x72, 0xff],
    );

    let sub = format!("User: {}  |  {}", pk.identity, pk.action_id);
    let sub_trunc: String = sub.chars().take(64).collect();
    draw_text(buf, size, &sub_trunc, pad + 18, pad + 34, 1, [0xa6, 0xa6, 0x9a, 0xff]);

    let msg_lines = crate::ui::notifications::wrap_lines(&pk.message, 66, 2);
    let mut my = pad + 56;
    for line in msg_lines {
        draw_text(buf, size, &line, pad + 18, my, 1, [0xf8, 0xf8, 0xf2, 0xff]);
        my += 14;
    }

    // Password input box
    let box_rect = [pad + 18, pad + 104, gw - 36, 36];
    fill_rounded_rect(buf, size, box_rect, 8.0, [0x1b, 0x1c, 0x17, 0xff]);
    stroke_rounded_rect(
        buf,
        size,
        box_rect,
        8.0,
        1.5,
        if pk.error.is_some() {
            [0xf9, 0x26, 0x72, 0xff]
        } else {
            [0x66, 0xd9, 0xef, 0xd8]
        },
    );

    let display_pw = if pk.submitting {
        "Verifying...".to_string()
    } else {
        let masked: String = "*".repeat(pk.password.chars().count().min(48));
        format!("{masked}_")
    };
    draw_text(
        buf,
        size,
        &display_pw,
        box_rect[0] + 12,
        box_rect[1] + 12,
        1,
        if pk.submitting {
            [0xa6, 0xa6, 0x9a, 0xff]
        } else {
            [0xf8, 0xf8, 0xf2, 0xff]
        },
    );

    if let Some(err) = &pk.error {
        let err_trunc: String = err.chars().take(64).collect();
        draw_text(buf, size, &err_trunc, pad + 18, pad + 152, 1, [0xf9, 0x26, 0x72, 0xff]);
    }

    draw_text(
        buf,
        size,
        "Enter: Authenticate    Esc: Cancel",
        pad + 18,
        pad + gh - 24,
        1,
        [0x75, 0x71, 0x5e, 0xff],
    );
}

pub(super) fn rasterize_sysmon_popup(
    buf: &mut [u8],
    bw: i32,
    bh: i32,
    pad: i32,
    sm: &crate::ui::sysmon::SysMonState,
) {
    let size = (bw as u32, bh as u32);
    let [gx, gy, gw, gh] = sm.geometry;
    let panel = [pad, pad, gw, gh];

    draw_panel_chrome(
        buf,
        size,
        panel,
        10.0,
        pad,
        64,
        [0x22, 0x23, 0x1e, 0xf6],
        1.5,
        [0xa6, 0xe2, 0x2e, 0xe8],
        26,
    );

    draw_text(
        buf,
        size,
        "SYSTEM MONITOR",
        pad + 14,
        pad + 15,
        1,
        [0xa6, 0xe2, 0x2e, 0xff],
    );

    let draw_sort_btn = |buf: &mut [u8], r: [i32; 4], label: &str, active: bool| {
        let (bg, border, fg) = if active {
            ([0x28, 0x38, 0x22, 0xff], [0xa6, 0xe2, 0x2e, 0xe0], [0xa6, 0xe2, 0x2e, 0xff])
        } else {
            ([0x30, 0x31, 0x29, 0xff], [0x50, 0x4f, 0x45, 0xff], [0xa6, 0xa6, 0x9a, 0xff])
        };
        draw_pill_button(
            buf,
            size,
            [r[0] - gx + pad, r[1] - gy + pad, r[2], r[3]],
            5.0,
            bg,
            border,
            fg,
            label,
        );
    };
    draw_sort_btn(
        buf,
        sm.sort_cpu_rect(),
        "CPU",
        sm.sort_by == crate::ui::sysmon::SysMonSort::Cpu,
    );
    draw_sort_btn(
        buf,
        sm.sort_mem_rect(),
        "MEM",
        sm.sort_by == crate::ui::sysmon::SysMonSort::Mem,
    );

    let draw_graph_card = |buf: &mut [u8],
                           y_off: i32,
                           title: &str,
                           right_info: &str,
                           hist_len: usize,
                           get_val: &dyn Fn(usize) -> Option<u8>,
                           empty_label: Option<&str>,
                           accent: [u8; 4]| {
        let card_x = pad + 14;
        let card_y = pad + y_off;
        let card_w = gw - 28;
        let card_h = 56;
        fill_rounded_rect(buf, size, [card_x, card_y, card_w, card_h], 6.0, [0x19, 0x1a, 0x16, 0xff]);
        stroke_rounded_rect(
            buf,
            size,
            [card_x, card_y, card_w, card_h],
            6.0,
            1.0,
            [0x3e, 0x40, 0x36, 0xff],
        );
        draw_text(buf, size, title, card_x + 8, card_y + 6, 1, accent);
        let rx = card_x + card_w - 8 - (right_info.chars().count() as i32 * 6);
        draw_text(buf, size, right_info, rx, card_y + 6, 1, [0xd0, 0xd0, 0xc6, 0xff]);

        let plot_x = card_x + 8;
        let plot_y = card_y + 18;
        let plot_w = card_w - 16;
        let plot_h = 32;
        // 50% gridline
        fill_rect(
            buf,
            size,
            [plot_x, plot_y + plot_h / 2, plot_w, 1],
            [0x2b, 0x2c, 0x26, 0xff],
        );

        let has_data = (0..hist_len).any(|i| get_val(i).is_some());
        if !has_data {
            if let Some(lbl) = empty_label {
                draw_text(
                    buf,
                    size,
                    lbl,
                    plot_x + 4,
                    plot_y + 11,
                    1,
                    [0x75, 0x71, 0x5e, 0xff],
                );
            }
            return;
        }

        let n = crate::ui::sysmon::HISTORY_LEN;
        let bar_fill = [accent[0], accent[1], accent[2], 0x55];
        let step_w = plot_w as f32 / n as f32;
        let start_slot = n.saturating_sub(hist_len);
        for i in 0..hist_len {
            let Some(val) = get_val(i) else { continue };
            let slot = start_slot + i;
            let bx = plot_x + (slot as f32 * step_w).floor() as i32;
            let bw_bar = ((step_w.ceil() as i32) - 1).max(2);
            let h_px = ((val as i32 * plot_h) / 100).clamp(1, plot_h);
            let by = plot_y + plot_h - h_px;
            fill_rect(buf, size, [bx, by, bw_bar, h_px], bar_fill);
            fill_rect(buf, size, [bx, by, bw_bar, 2.min(h_px)], accent);
        }
    };

    let cpu_peak = sm.cpu_history.iter().copied().max().unwrap_or(sm.cpu_percent);
    draw_graph_card(
        buf,
        40,
        &format!("CPU {:>3}% ({}C)", sm.cpu_percent, sm.cpu_cores),
        &format!("PEAK {:>3}%", cpu_peak),
        sm.cpu_history.len(),
        &|i| sm.cpu_history.get(i).copied(),
        None,
        [0xa6, 0xe2, 0x2e, 0xff],
    );

    draw_graph_card(
        buf,
        102,
        &format!("MEM {:>3}%", sm.mem_percent),
        &format!("{:.1}/{:.1} GB", sm.mem_used_gb, sm.mem_total_gb),
        sm.mem_history.len(),
        &|i| sm.mem_history.get(i).copied(),
        None,
        [0x66, 0xd9, 0xef, 0xff],
    );

    let gpu_title = match sm.gpu_percent {
        Some(p) => format!("GPU {:>3}%", p),
        None => "GPU  N/A".to_string(),
    };
    let gpu_right = match (sm.vram_used_gb, sm.vram_total_gb) {
        (Some(u), Some(t)) => format!("VRAM {:.1}/{:.1}G", u, t),
        _ => String::new(),
    };
    draw_graph_card(
        buf,
        164,
        &gpu_title,
        &gpu_right,
        sm.gpu_history.len(),
        &|i| sm.gpu_history.get(i).copied().flatten(),
        Some("NO GPU TELEMETRY"),
        [0xfd, 0x97, 0x1f, 0xff],
    );

    // Process table header
    let hdr_y = pad + 228;
    draw_text(
        buf,
        size,
        "PID     COMMAND            CPU%   MEM%",
        pad + 18,
        hdr_y,
        1,
        [0x8f, 0x90, 0x82, 0xff],
    );

    let list_y = sm.process_list_y() - gy + pad;
    for (idx, proc) in sm
        .processes
        .iter()
        .take(crate::ui::sysmon::MAX_PROCESS_ROWS)
        .enumerate()
    {
        let ry = list_y + idx as i32 * crate::ui::sysmon::ROW_HEIGHT;
        let hovered = sm.hovered_row == Some(idx);
        let row_bg = if hovered {
            [0x31, 0x33, 0x2b, 0xff]
        } else if idx % 2 == 0 {
            [0x27, 0x28, 0x22, 0xff]
        } else {
            [0x23, 0x24, 0x1f, 0xff]
        };
        fill_rounded_rect(buf, size, [pad + 14, ry, gw - 28, crate::ui::sysmon::ROW_HEIGHT - 2], 4.0, row_bg);
        let comm_owned: String;
        let comm_short: &str = if proc.comm.chars().count() > 17 {
            let mut s: String = proc.comm.chars().take(16).collect();
            s.push('.');
            comm_owned = s;
            &comm_owned
        } else {
            &proc.comm
        };
        let row_str = format!(
            "{:<7} {:<17} {:>5.1}% {:>5.1}%",
            proc.pid, comm_short, proc.cpu, proc.mem
        );
        let fg = [0xf8, 0xf8, 0xf2, 0xff];
        draw_text(buf, size, &row_str, pad + 20, ry + 6, 1, fg);
    }
}

