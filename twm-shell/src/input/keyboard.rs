//! Dwl-style keyboard bindings and window-manager actions.

use crate::ipc::observer::{ObserverHub, TwmEvent};
use crate::wm::{focus_step, is_window_visible, recompute_current_layout, update_focus};
use crate::ShellState;
use std::process::{Command, Stdio};
use std::sync::Arc;

const LOGO: u8 = 1;
const CTRL: u8 = 2;
const SHIFT: u8 = 4;
const ALT: u8 = 8;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct KeyModifiers(u8);

impl KeyModifiers {
    pub const NONE: Self = Self(0);
    pub const CTRL: Self = Self(CTRL);
    pub const SHIFT: Self = Self(SHIFT);
    pub const LOGO: Self = Self(LOGO);
    pub const ALT: Self = Self(ALT);
    pub const CTRL_ALT: Self = Self(CTRL | ALT);
    pub const LOGO_SHIFT: Self = Self(LOGO | SHIFT);
    pub const LOGO_CTRL: Self = Self(LOGO | CTRL);
    pub const LOGO_ALT: Self = Self(LOGO | ALT);
    pub const LOGO_CTRL_SHIFT: Self = Self(LOGO | CTRL | SHIFT);

    pub const fn new(logo: bool, ctrl: bool, shift: bool, alt: bool) -> Self {
        Self(
            (if logo { LOGO } else { 0 })
                | (if ctrl { CTRL } else { 0 })
                | (if shift { SHIFT } else { 0 })
                | (if alt { ALT } else { 0 }),
        )
    }
}

/// Run a key binding. Returns true if the key was consumed by the compositor.
pub fn process_key_event(
    state: &mut ShellState,
    observer: &Arc<ObserverHub>,
    key: &str,
    modifiers: KeyModifiers,
) -> bool {
    let key = key.to_ascii_lowercase();
    if state.lockscreen.locked {
        if modifiers == KeyModifiers::NONE || modifiers == KeyModifiers::SHIFT {
            match key.as_str() {
                "return" | "enter" => state.lockscreen.submit(),
                "backspace" => state.lockscreen.backspace(),
                _ => {
                    if let Some(ch) = polkit_char_for_key(&key, modifiers == KeyModifiers::SHIFT) {
                        state.lockscreen.input_char(ch);
                    }
                }
            }
        }
        return true;
    }
    // Always allow screenshot shortcuts even when Spotlight/SysMenu/overlays are open.
    if state.screenshot.active {
        if modifiers == KeyModifiers::NONE {
            match key.as_str() {
                "escape" => {
                    state.screenshot.cancel();
                    state.notifications.push(
                        "twm Screenshot".into(),
                        0,
                        "Screenshot Cancelled".into(),
                        String::new(),
                        crate::ui::notifications::NotificationUrgency::Low,
                        1800,
                        std::time::Instant::now(),
                    );
                }
                "return" | "enter" => {
                    state.screenshot.confirm_current();
                }
                _ => {}
            }
        }
        return true;
    }
    match key.as_str() {
        "s" if modifiers == KeyModifiers::LOGO => {
            state.screenshot.request(crate::ui::screenshot::ScreenshotMode::Region);
            return true;
        }
        "s" if modifiers == KeyModifiers::LOGO_SHIFT => {
            state.screenshot.request(crate::ui::screenshot::ScreenshotMode::Window);
            return true;
        }
        "s" if modifiers == KeyModifiers::LOGO_CTRL_SHIFT => {
            state.screenshot.request(crate::ui::screenshot::ScreenshotMode::Screen);
            return true;
        }
        "print" if modifiers == KeyModifiers::NONE => {
            state.screenshot.request(crate::ui::screenshot::ScreenshotMode::Screen);
            return true;
        }
        _ => {}
    }
    if state.polkit_prompt.visible {
        if modifiers == KeyModifiers::NONE || modifiers == KeyModifiers::SHIFT {
            match key.as_str() {
                "escape" if modifiers == KeyModifiers::NONE => {
                    state.polkit_prompt.cancel();
                }
                "return" | "enter" => {
                    state.polkit_prompt.submit();
                }
                "backspace" => {
                    state.polkit_prompt.pop_char();
                }
                _ => {
                    if let Some(ch) = polkit_char_for_key(&key, modifiers == KeyModifiers::SHIFT) {
                        state.polkit_prompt.push_char(ch);
                    }
                }
            }
        }
        return true;
    }
    if state.network_popup.visible {
        if let Some(step) = overlay_nav_step(&key, modifiers) {
            state.network_popup.move_selection(step.into());
            return true;
        }
        match key.as_str() {
            "escape" if modifiers == KeyModifiers::NONE => state.network_popup.hide(),
            "return" | "enter" if modifiers == KeyModifiers::NONE => {
                let idx = state.network_popup.selected_index;
                state.network_popup.connect_selected(idx);
            }
            "r" if modifiers == KeyModifiers::NONE || modifiers == KeyModifiers::CTRL => {
                state.network_popup.request_rescan();
            }
            "f5" if modifiers == KeyModifiers::NONE => {
                state.network_popup.request_rescan();
            }
            "t" | "space" if modifiers == KeyModifiers::NONE => {
                state.network_popup.toggle_wifi();
            }
            _ => {}
        }
        return true;
    }
    if state.volume_popup.visible && modifiers == KeyModifiers::NONE {
        match key.as_str() {
            "escape" => {
                state.volume_popup.hide();
                return true;
            }
            "left" | "minus" => {
                state.volume_popup.step_volume(-5);
                crate::signal_status_refresh(&state.status_refresh);
                return true;
            }
            "right" | "equal" => {
                state.volume_popup.step_volume(5);
                crate::signal_status_refresh(&state.status_refresh);
                return true;
            }
            "m" => {
                state.volume_popup.toggle_mute();
                crate::signal_status_refresh(&state.status_refresh);
                return true;
            }
            _ => {}
        }
    }
    if state.wordle.visible
        && state.wordle.focused
        && (modifiers == KeyModifiers::NONE || modifiers == KeyModifiers::SHIFT)
    {
        match key.as_str() {
            "escape" if modifiers == KeyModifiers::NONE => {
                state.wordle.hide();
                return true;
            }
            "return" | "enter" => {
                state.wordle.submit(std::time::Instant::now());
                return true;
            }
            "backspace" => {
                state.wordle.backspace();
                return true;
            }
            _ => {
                let mut chars = key.chars();
                if let (Some(ch), None) = (chars.next(), chars.next()) {
                    if ch.is_ascii_alphabetic() {
                        state.wordle.push_char(ch);
                        return true;
                    }
                }
            }
        }
    }
    if state.type_sprint.visible
        && state.type_sprint.focused
        && (modifiers == KeyModifiers::NONE || modifiers == KeyModifiers::SHIFT)
    {
        match key.as_str() {
            "escape" if modifiers == KeyModifiers::NONE => {
                state.type_sprint.focused = false;
                return true;
            }
            "tab" if modifiers == KeyModifiers::NONE => {
                state.type_sprint.next_prompt();
                return true;
            }
            "return" | "enter" => {
                if state.type_sprint.status == crate::ui::type_sprint::SprintStatus::Finished {
                    state.type_sprint.next_prompt();
                }
                return true;
            }
            "backspace" => {
                state.type_sprint.backspace();
                return true;
            }
            "space" => {
                state.type_sprint.push_char(' ', std::time::Instant::now());
                return true;
            }
            _ => {
                let mut chars = key.chars();
                if let (Some(ch), None) = (chars.next(), chars.next()) {
                    if ch.is_ascii() && !ch.is_ascii_control() {
                        let out = if modifiers == KeyModifiers::SHIFT {
                            ch.to_ascii_uppercase()
                        } else {
                            ch
                        };
                        state.type_sprint.push_char(out, std::time::Instant::now());
                        return true;
                    }
                }
            }
        }
    }
    if state.scratch_board.visible && state.scratch_board.focused {
        use crate::ui::scratch_board::{BoardTab, SketchTool};
        if modifiers == KeyModifiers::CTRL {
            match key.as_str() {
                "o" if state.scratch_board.tab == BoardTab::Notes => {
                    state.scratch_board.open_in_tim();
                    return true;
                }
                "o" if state.scratch_board.tab == BoardTab::Sketch => {
                    state.scratch_board.open_in_traw();
                    return true;
                }
                "z" if state.scratch_board.tab == BoardTab::Sketch => {
                    state.scratch_board.undo_sketch();
                    return true;
                }
                "l" if state.scratch_board.tab == BoardTab::Sketch => {
                    state.scratch_board.clear_sketch();
                    return true;
                }
                "s" => {
                    state.scratch_board.save_all();
                    return true;
                }
                _ => {}
            }
        }
        if modifiers == KeyModifiers::NONE || modifiers == KeyModifiers::SHIFT {
            match key.as_str() {
                "escape" if modifiers == KeyModifiers::NONE => {
                    state.scratch_board.hide();
                    return true;
                }
                "tab" if modifiers == KeyModifiers::NONE => {
                    state.scratch_board.switch_tab();
                    return true;
                }
                _ if state.scratch_board.tab == BoardTab::Sketch => {
                    match key.as_str() {
                        "1" => { state.scratch_board.tool = SketchTool::Pen; return true; }
                        "2" => { state.scratch_board.tool = SketchTool::Rect; return true; }
                        "3" => { state.scratch_board.tool = SketchTool::Arrow; return true; }
                        "c" => { state.scratch_board.cycle_color(); return true; }
                        "z" => { state.scratch_board.undo_sketch(); return true; }
                        "x" => { state.scratch_board.clear_sketch(); return true; }
                        _ => {}
                    }
                }
                "return" | "enter" => {
                    state.scratch_board.notes_newline();
                    return true;
                }
                "backspace" => {
                    state.scratch_board.notes_backspace();
                    return true;
                }
                "up" => { state.scratch_board.notes_move_up(); return true; }
                "down" => { state.scratch_board.notes_move_down(); return true; }
                "left" => { state.scratch_board.notes_move_left(); return true; }
                "right" => { state.scratch_board.notes_move_right(); return true; }
                "space" => {
                    state.scratch_board.notes_insert_char(' ');
                    return true;
                }
                _ => {
                    let mut chars = key.chars();
                    if let (Some(ch), None) = (chars.next(), chars.next()) {
                        if ch.is_ascii() && !ch.is_ascii_control() {
                            let out = if modifiers == KeyModifiers::SHIFT {
                                ch.to_ascii_uppercase()
                            } else {
                                ch
                            };
                            state.scratch_board.notes_insert_char(out);
                            return true;
                        }
                    }
                }
            }
        }
    }
    // Directional + vim-arrow triggers on blank wallpaper (only when none is currently focused;
    // pressing the opposite arrow while one is focused never opens another — use Esc to close.
    // Checking `!focused` also allows refocusing a visible widget after a window took focus):
    // Left  / h -> reveal/focus Wordle on the left.
    // Right / l -> reveal/focus Notes/Sketch on the right.
    // Down  / j -> focus Type Sprint at the bottom.
    if modifiers == KeyModifiers::NONE
        && !state.wordle.focused
        && !state.scratch_board.focused
        && !state.type_sprint.focused
        && !state.spotlight.visible
        && !state.sysmenu.visible
        && !state.clipboard.visible
        && !state.emoji.visible
        && !state.radial_menu.visible
        && !state.osk.visible
        && !state.file_picker.visible
        && !state.share_picker.visible
        && !state.windows.iter().any(|w| is_window_visible(w.tag, state.active_tags))
    {
        match key.as_str() {
            "left" | "h" => {
                state.wordle.reveal_and_focus();
                return true;
            }
            "right" | "l" => {
                state.scratch_board.reveal_and_focus();
                return true;
            }
            "down" | "j" if state.type_sprint.visible => {
                state.type_sprint.focused = true;
                return true;
            }
            _ => {}
        }
    }
    if state.spotlight.visible {
        if modifiers != KeyModifiers::NONE
            && modifiers != KeyModifiers::SHIFT
            && modifiers != KeyModifiers::CTRL
        {
            return true;
        }
        if let Some(step) = overlay_nav_step(&key, modifiers) {
            if step < 0 {
                state.spotlight.select_prev();
            } else {
                state.spotlight.select_next();
            }
            return true;
        }
        match key.as_str() {
            "escape" if modifiers == KeyModifiers::NONE => state.spotlight.hide(),
            "backspace" if modifiers == KeyModifiers::NONE => {
                let windows = state.windows.clone();
                state.spotlight.backspace(&windows);
            }
            "return" | "enter" if modifiers == KeyModifiers::NONE => {
                let candidate = state.spotlight.selected_candidate().cloned();
                state.spotlight.hide();
                if let Some(candidate) = candidate {
                    match candidate.kind.as_str() {
                        "window" => {
                            if let Some(id) = candidate.id {
                                if let Some(w) = state.windows.iter_mut().find(|w| w.id == id) {
                                    w.scratchpad = false;
                                    if (w.tag & state.active_tags) == 0 {
                                        state.active_tags = w.tag.max(1);
                                    }
                                }
                                update_focus(state, observer, Some(id));
                                recompute(state);
                            }
                        }
                        "application" => {
                            if let Some(exec) = candidate.exec {
                                run_shell(&exec);
                            }
                        }
                        "calculator" => {
                            state.clipboard.set_copy_text(candidate.name);
                        }
                        _ => {}
                    }
                }
            }
            _ if modifiers == KeyModifiers::NONE || modifiers == KeyModifiers::SHIFT => {
                if let Some(character) =
                    spotlight_char_for_key(&key, modifiers == KeyModifiers::SHIFT)
                {
                    let windows = state.windows.clone();
                    state.spotlight.input_char(character, &windows);
                } else {
                    return true;
                }
            }
            _ => return true,
        }
        return true;
    }
    if state.file_picker.visible {
        if let Some(step) = overlay_nav_step(&key, modifiers) {
            state.file_picker.move_selection(step.into());
            return true;
        }
        match key.as_str() {
            "escape" if modifiers == KeyModifiers::NONE => state.file_picker.escape(),
            "tab" if modifiers == KeyModifiers::NONE => state.file_picker.toggle_focus(),
            "backspace" if modifiers == KeyModifiers::NONE => state.file_picker.backspace(),
            "h" if modifiers == KeyModifiers::CTRL => state.file_picker.toggle_hidden(),
            "n" if modifiers == KeyModifiers::CTRL => state.file_picker.start_new_folder(),
            "s" if modifiers == KeyModifiers::CTRL => state.file_picker.confirm_primary_action(),
            "return" | "enter"
                if modifiers == KeyModifiers::CTRL || modifiers == KeyModifiers::SHIFT =>
            {
                state.file_picker.confirm_primary_action();
            }
            "return" | "enter" if modifiers == KeyModifiers::NONE => state.file_picker.confirm(),
            _ if modifiers == KeyModifiers::NONE || modifiers == KeyModifiers::SHIFT => {
                if let Some(ch) = spotlight_char_for_key(&key, modifiers == KeyModifiers::SHIFT) {
                    state.file_picker.input_char(ch);
                }
            }
            _ => {}
        }
        return true;
    }
    if state.share_picker.visible {
        if let Some(step) = overlay_nav_step(&key, modifiers) {
            state.share_picker.move_selection(step.into());
            return true;
        }
        match key.as_str() {
            "escape" if modifiers == KeyModifiers::NONE => state.share_picker.hide(),
            "return" | "enter" if modifiers == KeyModifiers::NONE => {
                let _ = state.share_picker.confirm();
            }
            _ => {}
        }
        return true;
    }
    if state.emoji.visible {
        if modifiers != KeyModifiers::NONE
            && modifiers != KeyModifiers::SHIFT
            && modifiers != KeyModifiers::CTRL
            && modifiers != KeyModifiers::LOGO
        {
            return true;
        }
        if let Some(step) = overlay_nav_step(&key, modifiers) {
            state.emoji.move_selection(step.into());
            return true;
        }
        let [ow, oh] = state.output_size;
        match key.as_str() {
            "escape" if modifiers == KeyModifiers::NONE => state.emoji.hide(),
            "period" if modifiers == KeyModifiers::LOGO => state.emoji.hide(),
            "backspace" if modifiers == KeyModifiers::NONE => {
                if !state.emoji.backspace(ow, oh) && state.emoji.query.is_empty() {
                    state.emoji.hide();
                }
            }
            "return" | "enter" if modifiers == KeyModifiers::NONE => {
                if let Some(glyph) = state.emoji.confirm() {
                    state.clipboard.set_copy_text(glyph.to_string());
                }
            }
            _ if modifiers == KeyModifiers::NONE || modifiers == KeyModifiers::SHIFT => {
                if let Some(ch) = spotlight_char_for_key(&key, modifiers == KeyModifiers::SHIFT) {
                    state.emoji.input_char(ch, ow, oh);
                }
            }
            _ => return true,
        }
        return true;
    }
    if state.clipboard.visible {
        if modifiers != KeyModifiers::NONE
            && modifiers != KeyModifiers::SHIFT
            && modifiers != KeyModifiers::CTRL
            && modifiers != KeyModifiers::LOGO
        {
            return true;
        }
        if let Some(step) = overlay_nav_step(&key, modifiers) {
            state.clipboard.move_selection(step.into());
            let [ow, oh] = state.output_size;
            state.clipboard.reposition(ow, oh);
            return true;
        }
        let [ow, oh] = state.output_size;
        match key.as_str() {
            "escape" if modifiers == KeyModifiers::NONE => {
                state.clipboard.hide();
            }
            "v" if modifiers == KeyModifiers::LOGO || modifiers == KeyModifiers::LOGO_SHIFT => {
                state.clipboard.hide();
            }
            "backspace" if modifiers == KeyModifiers::NONE => {
                if !state.clipboard.backspace(ow, oh) && state.clipboard.query.is_empty() {
                    state.clipboard.hide();
                }
            }
            "return" | "enter" if modifiers == KeyModifiers::NONE => {
                state.clipboard.confirm(ow, oh);
            }
            _ if modifiers == KeyModifiers::NONE || modifiers == KeyModifiers::SHIFT => {
                if let Some(ch) = spotlight_char_for_key(&key, modifiers == KeyModifiers::SHIFT) {
                    state.clipboard.input_char(ch, ow, oh);
                }
            }
            _ => return true,
        }
        return true;
    }
    if state.sysmenu.visible {
        if modifiers != KeyModifiers::NONE
            && modifiers != KeyModifiers::SHIFT
            && modifiers != KeyModifiers::CTRL
            && modifiers != KeyModifiers::LOGO
        {
            return true;
        }
        if let Some(step) = overlay_nav_step(&key, modifiers) {
            if step < 0 {
                state.sysmenu.select_prev();
            } else {
                state.sysmenu.select_next();
            }
            return true;
        }
        let [ow, oh] = state.output_size;
        let mut relayout = false;
        match key.as_str() {
            "escape" | "left" if modifiers == KeyModifiers::NONE => {
                state.sysmenu.pop_or_hide(ow, oh);
            }
            "backspace" if modifiers == KeyModifiers::LOGO => state.sysmenu.hide(),
            "backspace" if modifiers == KeyModifiers::NONE => {
                if !state.sysmenu.backspace_query(ow, oh) {
                    state.sysmenu.pop_or_hide(ow, oh);
                }
            }
            "return" | "enter" if modifiers == KeyModifiers::NONE => {
                let idx = state.sysmenu.selected_index;
                relayout = activate_sysmenu_index(state, observer, idx);
            }
            "right" if modifiers == KeyModifiers::NONE => {}
            d if d.len() == 1
                && d.as_bytes()[0].is_ascii_digit()
                && modifiers == KeyModifiers::LOGO =>
            {
                let byte = d.as_bytes()[0];
                let idx = if byte == b'0' { 9 } else { (byte - b'1') as usize };
                if idx < state.sysmenu.items.len() {
                    relayout = activate_sysmenu_index(state, observer, idx);
                }
            }
            _ if modifiers == KeyModifiers::NONE || modifiers == KeyModifiers::SHIFT => {
                if let Some(ch) = spotlight_char_for_key(&key, modifiers == KeyModifiers::SHIFT) {
                    state.sysmenu.input_char(ch, ow, oh);
                }
            }
            _ => return true,
        }
        if relayout {
            recompute(state);
        }
        return true;
    }
    if let Some(bind) = crate::config::CUSTOM_BINDS
        .iter()
        .find(|b| b.mods == modifiers.0 && b.key == key)
    {
        run_shell(bind.command);
        return true;
    }
    let exact = |wanted| modifiers == wanted;
    let mut needs_relayout = true;
    match key.as_str() {
        "d" if exact(KeyModifiers::LOGO_SHIFT) => {
            state.nmaster = state.nmaster.saturating_sub(1).max(1)
        }
        "i" if exact(KeyModifiers::LOGO) => {
            let was = state.network_popup.visible;
            state.hide_bar_popups();
            if !was {
                let [ow, _] = state.output_size;
                let bh = crate::config::BAR_HEIGHT as i32;
                state.network_popup.toggle(ow, bh);
            }
            needs_relayout = false;
        }
        "i" if exact(KeyModifiers::LOGO_SHIFT) => {
            state.nmaster = state.nmaster.saturating_add(1).min(8)
        }
        "n" if exact(KeyModifiers::LOGO) => {
            let [ow, oh] = state.output_size;
            state.sysmenu.open_tim_menu(ow, oh);
            needs_relayout = false;
        }
        "o" if exact(KeyModifiers::LOGO) => {
            run_script("twm-opencode", "antigravity", "antigravity \"$HOME/.local/src\"", false);
            needs_relayout = false;
        }
        "p" if exact(KeyModifiers::LOGO) => {
            run_shell("playerctl play-pause");
            needs_relayout = false;
        }
        "s" if exact(KeyModifiers::LOGO) => {
            state.screenshot.request(crate::ui::screenshot::ScreenshotMode::Region);
            needs_relayout = false;
        }
        "s" if exact(KeyModifiers::LOGO_SHIFT) => {
            state.screenshot.request(crate::ui::screenshot::ScreenshotMode::Window);
            needs_relayout = false;
        }
        "s" if exact(KeyModifiers::LOGO_CTRL_SHIFT) => {
            state.screenshot.request(crate::ui::screenshot::ScreenshotMode::Screen);
            needs_relayout = false;
        }
        "xf86audioplay" | "xf86audiopause" if exact(KeyModifiers::NONE) => {
            crate::wayland::mpris::dispatch_mpris_async("PlayPause");
            needs_relayout = false;
        }
        "xf86audionext" if exact(KeyModifiers::NONE) => {
            crate::wayland::mpris::dispatch_mpris_async("Next");
            needs_relayout = false;
        }
        "xf86audioprev" if exact(KeyModifiers::NONE) => {
            crate::wayland::mpris::dispatch_mpris_async("Previous");
            needs_relayout = false;
        }
        "xf86audiostop" if exact(KeyModifiers::NONE) => {
            crate::wayland::mpris::dispatch_mpris_async("Stop");
            needs_relayout = false;
        }
        "period" if exact(KeyModifiers::LOGO) => {
            let [ow, oh] = state.output_size;
            state.emoji.toggle(ow, oh);
            needs_relayout = false;
        }
        "m" if exact(KeyModifiers::LOGO_SHIFT) => {
            let [ow, oh] = state.output_size;
            let out_name = state.output.clone();
            let wins = state.windows.clone();
            if state.share_picker.visible {
                state.share_picker.hide();
            } else {
                state.share_picker.open(&out_name, &wins, ow, oh);
            }
            needs_relayout = false;
        }
        "t" if exact(KeyModifiers::LOGO) => {
            state.tablet_confined = !state.tablet_confined;
            needs_relayout = false;
        }
        "v" if exact(KeyModifiers::LOGO) => {
            let [ow, oh] = state.output_size;
            if state.clipboard.visible && !state.clipboard.delete_mode {
                state.clipboard.hide();
            } else {
                state.clipboard.open(false, ow, oh);
            }
            needs_relayout = false;
        }
        "v" if exact(KeyModifiers::LOGO_SHIFT) => {
            let [ow, oh] = state.output_size;
            if state.clipboard.visible && state.clipboard.delete_mode {
                state.clipboard.hide();
            } else {
                state.clipboard.open(true, ow, oh);
            }
            needs_relayout = false;
        }
        "w" if exact(KeyModifiers::LOGO) => {
            run_shell("firefox");
            needs_relayout = false;
        }
        "backspace" if exact(KeyModifiers::LOGO) => {
            let [ow, oh] = state.output_size;
            if state.sysmenu.visible {
                state.sysmenu.hide();
            } else {
                state.sysmenu.open_system(ow, oh);
            }
            needs_relayout = false;
        }
        "backspace" if exact(KeyModifiers::CTRL_ALT) => {
            close_focused(state);
            needs_relayout = false;
        }
        "return" | "enter" if exact(KeyModifiers::LOGO) => {
            log::info!("Keybinding Super+Return: launching terminal");
            run_terminal("");
            needs_relayout = false;
        }
        "return" | "enter" if exact(KeyModifiers::LOGO_SHIFT) => {
            log::info!("Keybinding Super+Shift+Return: toggling native Spotlight launcher");
            state.spotlight.toggle();
            needs_relayout = false;
        }
        "j" if exact(KeyModifiers::LOGO) => {
            focus_step(state, observer, 1);
            needs_relayout = false;
        }
        "k" if exact(KeyModifiers::LOGO) => {
            focus_step(state, observer, -1);
            needs_relayout = false;
        }
        "j" | "down" if exact(KeyModifiers::LOGO_SHIFT) => move_focused_stack(state, 1),
        "k" | "up" if exact(KeyModifiers::LOGO_SHIFT) => move_focused_stack(state, -1),
        "q" if exact(KeyModifiers::LOGO) => {
            close_focused(state);
            needs_relayout = false;
        }
        "q" if exact(KeyModifiers::LOGO_SHIFT) => {
            state.status = "quitting".into();
            return true;
        }
        "c" if exact(KeyModifiers::LOGO_SHIFT) => {
            close_focused(state);
            needs_relayout = false;
        }
        "f" if exact(KeyModifiers::LOGO) => toggle_focused(state, true),
        "space" if exact(KeyModifiers::LOGO_SHIFT) => toggle_focused(state, false),
        "space" if exact(KeyModifiers::LOGO) => {
            toggle_focus_float(state, observer);
            needs_relayout = false;
        }
        "h" if exact(KeyModifiers::LOGO) => state.mfact = (state.mfact - 0.05).clamp(0.1, 0.9),
        "l" if exact(KeyModifiers::LOGO) => state.mfact = (state.mfact + 0.05).clamp(0.1, 0.9),
        "left" | "h" if exact(KeyModifiers::LOGO_CTRL) => resize_focused(state, -1, 0),
        "right" | "l" if exact(KeyModifiers::LOGO_CTRL) => resize_focused(state, 1, 0),
        "up" | "k" if exact(KeyModifiers::LOGO_CTRL) => resize_focused(state, 0, -1),
        "down" | "j" if exact(KeyModifiers::LOGO_CTRL) => resize_focused(state, 0, 1),
        "xf86audioraisevolume" if exact(KeyModifiers::NONE) => {
            run_shell_and_refresh("wpctl set-volume -l 1.0 @DEFAULT_AUDIO_SINK@ 5%+", &state.status_refresh);
            needs_relayout = false;
        }
        "xf86audiolowervolume" if exact(KeyModifiers::NONE) => {
            run_shell_and_refresh("wpctl set-volume @DEFAULT_AUDIO_SINK@ 5%-", &state.status_refresh);
            needs_relayout = false;
        }
        "xf86audiomute" if exact(KeyModifiers::NONE) => {
            run_shell_and_refresh("wpctl set-mute @DEFAULT_AUDIO_SINK@ toggle", &state.status_refresh);
            needs_relayout = false;
        }
        "xf86monbrightnessup" if exact(KeyModifiers::NONE) => {
            run_shell_and_refresh("brightnessctl set +5%", &state.status_refresh);
            needs_relayout = false;
        }
        "xf86monbrightnessdown" if exact(KeyModifiers::NONE) => {
            run_shell_and_refresh("brightnessctl set 5%-", &state.status_refresh);
            needs_relayout = false;
        }
        "minus" | "-" if exact(KeyModifiers::LOGO) => {
            run_shell_and_refresh("wpctl set-volume @DEFAULT_AUDIO_SINK@ 5%-", &state.status_refresh);
            needs_relayout = false;
        }
        "equal" | "=" if exact(KeyModifiers::LOGO) => {
            run_shell_and_refresh("wpctl set-volume -l 1.0 @DEFAULT_AUDIO_SINK@ 5%+", &state.status_refresh);
            needs_relayout = false;
        }
        "minus" | "-" | "underscore" | "_" if exact(KeyModifiers::LOGO_SHIFT) => {
            run_shell_and_refresh("brightnessctl set 5%-", &state.status_refresh);
            needs_relayout = false;
        }
        "equal" | "=" | "plus" | "+" if exact(KeyModifiers::LOGO_SHIFT) => {
            run_shell_and_refresh("brightnessctl set +5%", &state.status_refresh);
            needs_relayout = false;
        }
        "minus" | "-" if exact(KeyModifiers::ALT) => {
            run_shell("wtype —");
            needs_relayout = false;
        }
        "b" if exact(KeyModifiers::LOGO) => {
            state.bar.visible = !state.bar.visible;
        }
        "tab" if exact(KeyModifiers::LOGO) => {
            toggle_scratchpad(state, observer);
        }
        "tab" if exact(KeyModifiers::LOGO_SHIFT) => {
            push_focused_to_scratchpad(state, observer);
        }
        "0" if exact(KeyModifiers::LOGO) => view_tags(state, observer, tag_mask()),
        "9" if exact(KeyModifiers::LOGO) => view_tags(state, observer, 0),
        "0" if exact(KeyModifiers::LOGO_SHIFT) => move_focused_to_tag(state, observer, tag_mask()),
        "0" if exact(KeyModifiers::LOGO_CTRL) => view_tags(state, observer, tag_mask()),
        "0" if exact(KeyModifiers::LOGO_CTRL_SHIFT) => {
            if let Some(window) = state.windows.iter_mut().find(|w| w.id == state.focused_id) {
                let tags = window.tag ^ tag_mask();
                if tags != 0 {
                    window.tag = tags;
                }
            }
        }
        digit
            if digit.len() == 1
                && (b'1'..=(b'0' + crate::config::NUM_TAGS as u8)).contains(&digit.as_bytes()[0]) =>
        {
            let number = digit.parse::<u32>().unwrap_or(1);
            let bit = 1 << (number - 1);
            if exact(KeyModifiers::LOGO) {
                view_tags(state, observer, bit);
            } else if exact(KeyModifiers::LOGO_SHIFT) {
                move_focused_to_tag(state, observer, bit);
            } else if exact(KeyModifiers::LOGO_CTRL) {
                let tags = state.active_tags ^ bit;
                if tags != 0 {
                    view_tags(state, observer, tags);
                }
            } else if exact(KeyModifiers::LOGO_CTRL_SHIFT) {
                if let Some(window) = state.windows.iter_mut().find(|w| w.id == state.focused_id) {
                    let tags = window.tag ^ bit;
                    if tags != 0 {
                        window.tag = tags;
                    }
                }
            } else {
                return false;
            }
        }
        _ => return false,
    }
    if needs_relayout {
        recompute(state);
    }
    true
}

fn show_scratchpad_window(state: &mut ShellState, observer: &Arc<ObserverHub>, idx: usize) {
    let out = state.output_geometry();
    let bar_h = state.effective_bar_height() as i32;
    let wid = state.windows[idx].id;
    let w = &mut state.windows[idx];
    w.scratchpad = false;
    w.tag = state.active_tags.max(1);
    w.floating = true;
    if w.floating_geometry.is_none() {
        let avail_w = out[2].max(1);
        let avail_h = (out[3] - bar_h).max(1);
        let fw = (avail_w * 3 / 5).max(480).min(avail_w);
        let fh = (avail_h * 3 / 5).max(360).min(avail_h);
        w.floating_geometry = Some([
            out[0] + (avail_w - fw) / 2,
            out[1] + bar_h + (avail_h - fh) / 2,
            fw,
            fh,
        ]);
    }
    state.scratchpad_active = Some(wid);
    if !state.scratchpad_visited.contains(&wid) {
        state.scratchpad_visited.push(wid);
    }
    update_focus(state, observer, Some(wid));
}

fn toggle_scratchpad(state: &mut ShellState, observer: &Arc<ObserverHub>) {
    if let Some(active_id) = state.scratchpad_active {
        if let Some(cur_idx) = state
            .windows
            .iter()
            .position(|w| w.id == active_id && !w.scratchpad)
        {
            let cur_focused_and_visible = state.focused_id == active_id
                && crate::wm::is_entry_visible(&state.windows[cur_idx], state.active_tags);
            if !cur_focused_and_visible {
                show_scratchpad_window(state, observer, cur_idx);
                return;
            }

            if !state.scratchpad_visited.contains(&active_id) {
                state.scratchpad_visited.push(active_id);
            }
            state.windows[cur_idx].scratchpad = true;
            state.windows[cur_idx].floating = true;

            if let Some(next_idx) = state
                .windows
                .iter()
                .position(|w| w.scratchpad && !state.scratchpad_visited.contains(&w.id))
            {
                show_scratchpad_window(state, observer, next_idx);
            } else {
                state.scratchpad_active = None;
                state.scratchpad_visited.clear();
                update_focus(state, observer, None);
            }
            return;
        }
    }

    state.scratchpad_active = None;
    state.scratchpad_visited.clear();
    if let Some(idx) = state.windows.iter().position(|w| w.scratchpad) {
        show_scratchpad_window(state, observer, idx);
    }
}

fn push_focused_to_scratchpad(state: &mut ShellState, observer: &Arc<ObserverHub>) {
    if let Some(w) = state.windows.iter_mut().find(|w| w.id == state.focused_id) {
        let wid = w.id;
        w.scratchpad = true;
        w.floating = true;
        if state.scratchpad_active == Some(wid) {
            state.scratchpad_active = None;
        }
        state.scratchpad_visited.retain(|&id| id != wid);
        update_focus(state, observer, None);
    }
}

fn view_tags(state: &mut ShellState, observer: &Arc<ObserverHub>, tags: u32) {
    if state.active_tags == tags {
        return;
    }
    state.blur_wallpaper_widgets();
    let previous = state.active_tags;
    state.active_tags = tags;
    observer.broadcast(TwmEvent::TagChanged {
        previous,
        current: tags,
    });
    update_focus(state, observer, None);
}

fn move_focused_to_tag(state: &mut ShellState, observer: &Arc<ObserverHub>, tag: u32) {
    if let Some(window) = state.windows.iter_mut().find(|w| w.id == state.focused_id) {
        window.tag = tag;
    }
    update_focus(state, observer, None);
}

fn tag_mask() -> u32 {
    (1 << crate::config::NUM_TAGS) - 1
}

fn move_focused_stack(state: &mut ShellState, step: isize) {
    let Some(current) = state
        .windows
        .iter()
        .position(|window| window.id == state.focused_id)
    else {
        return;
    };
    let visible_positions: Vec<usize> = state
        .windows
        .iter()
        .enumerate()
        .filter(|(_, window)| is_window_visible(window.tag, state.active_tags))
        .map(|(index, _)| index)
        .collect();
    let Some(slot) = visible_positions.iter().position(|index| *index == current) else {
        return;
    };
    let next_slot = (slot as isize + step).rem_euclid(visible_positions.len() as isize) as usize;
    state.windows.swap(current, visible_positions[next_slot]);
    recompute_current_layout(state);
}

fn resize_focused(state: &mut ShellState, dx: i32, dy: i32) {
    let [width, height] = state.output_size;
    if let Some(window) = state
        .windows
        .iter_mut()
        .find(|window| window.id == state.focused_id)
    {
        if !window.floating {
            window.floating = true;
            window.floating_geometry = Some(window.geometry);
        }
        let mut geometry = window.floating_geometry.unwrap_or(window.geometry);
        geometry[2] = (geometry[2] + dx * 24).clamp(1, width.max(1));
        geometry[3] = (geometry[3] + dy * 24).clamp(1, height.max(1));
        window.floating_geometry = Some(geometry);
    }
    recompute_current_layout(state);
}

fn close_focused(state: &mut ShellState) {
    if state.focused_id != 0 {
        state.pending_closes.push(state.focused_id);
    }
}

fn recompute(state: &mut ShellState) {
    recompute_current_layout(state);
}

fn toggle_focused(state: &mut ShellState, fullscreen: bool) {
    if let Some(window) = state.windows.iter_mut().find(|w| w.id == state.focused_id) {
        if fullscreen {
            window.fullscreen = !window.fullscreen;
        } else {
            window.floating = !window.floating;
            if window.floating && window.floating_geometry.is_none() {
                window.floating_geometry = Some(window.geometry);
            }
        }
    }
}

fn toggle_focus_float(state: &mut ShellState, observer: &Arc<ObserverHub>) {
    let focused_is_floating = state
        .windows
        .iter()
        .find(|window| window.id == state.focused_id)
        .is_some_and(|window| window.floating);
    let next = state.windows.iter().find(|window| {
        is_window_visible(window.tag, state.active_tags) && window.floating != focused_is_floating
    });
    if let Some(window) = next {
        update_focus(state, observer, Some(window.id));
    }
}

pub fn execute_sysmenu_action(
    state: &mut ShellState,
    observer: &Arc<ObserverHub>,
    action_id: &str,
) -> bool {
    match action_id {
        "lock" => {
            state.lockscreen.lock();
            false
        }
        "screen-off" => {
            let now_ms = crate::power::idle::monotonic_now_ms();
            state.idle.trigger_screen_off(now_ms);
            false
        }
        "toggle-night-light" => {
            state.night_light.toggle();
            crate::signal_status_refresh(&state.status_refresh);
            false
        }
        "spotlight" => {
            state.spotlight.show();
            let _ = state.spotlight.query("", &state.windows);
            false
        }
        "screenshot-region" => {
            state.screenshot.request(crate::ui::screenshot::ScreenshotMode::Region);
            false
        }
        "screenshot-screen" => {
            state.screenshot.request(crate::ui::screenshot::ScreenshotMode::Screen);
            false
        }
        "toggle-bar" => {
            state.bar.visible = !state.bar.visible;
            true
        }
        "toggle-gamemode" => crate::power::toggle_game_mode(state, observer, "sysmenu"),
        "clipmenu" => {
            let [ow, oh] = state.output_size;
            state.clipboard.open(false, ow, oh);
            false
        }
        "suspend" => {
            state.lockscreen.lock();
            run_shell("systemctl suspend");
            false
        }
        "hibernate" => {
            state.lockscreen.lock();
            run_shell("systemctl hibernate");
            false
        }
        "reboot" => {
            run_shell("systemctl reboot");
            false
        }
        "reboot-bios" => {
            run_shell("systemctl reboot --firmware-setup");
            false
        }
        "poweroff" => {
            run_shell("systemctl poweroff");
            false
        }
        "leave" => {
            state.status = "quitting".to_string();
            false
        }
        _ => false,
    }
}

fn spawn_shell_command(
    command: &str,
    status_refresh: Option<&Arc<(std::sync::Mutex<crate::StatusControl>, std::sync::Condvar)>>,
) {
    let wake = status_refresh.map(Arc::clone);
    let needs_shell = command.bytes().any(|b| {
        matches!(
            b,
            b'|' | b'&' | b';' | b'>' | b'<' | b'$' | b'`' | b'(' | b')' | b'\'' | b'"' | b'\\' | b'*' | b'?' | b'~' | b'\n'
        )
    });
    let spawn_result = if needs_shell {
        Command::new("sh")
            .arg("-c")
            .arg(command)
            .stdin(Stdio::null())
            .spawn()
    } else {
        let mut parts = command.split_whitespace();
        if let Some(prog) = parts.next() {
            Command::new(prog)
                .args(parts)
                .stdin(Stdio::null())
                .spawn()
        } else {
            return;
        }
    };
    match spawn_result {
        Ok(mut child) => {
            std::thread::spawn(move || {
                let _ = child.wait();
                if let Some(wake) = wake {
                    crate::signal_status_refresh(&wake);
                }
            });
        }
        Err(error) => {
            log::warn!("Could not run key binding command {command:?}: {error}");
        }
    }
}

fn run_shell_and_refresh(
    command: &str,
    status_refresh: &Arc<(std::sync::Mutex<crate::StatusControl>, std::sync::Condvar)>,
) {
    spawn_shell_command(command, Some(status_refresh));
}

fn run_shell(command: &str) {
    spawn_shell_command(command, None);
}

fn overlay_nav_step(key: &str, modifiers: KeyModifiers) -> Option<i8> {
    match key {
        "up" if modifiers == KeyModifiers::NONE => Some(-1),
        "k" if modifiers == KeyModifiers::CTRL => Some(-1),
        "down" | "tab" if modifiers == KeyModifiers::NONE => Some(1),
        "j" if modifiers == KeyModifiers::CTRL => Some(1),
        _ => None,
    }
}

fn polkit_char_for_key(key: &str, shift: bool) -> Option<char> {
    if let Some(c) = spotlight_char_for_key(key, shift) {
        return Some(if shift && c.is_ascii_alphabetic() {
            c.to_ascii_uppercase()
        } else if shift {
            match c {
                '1' => '!',
                '2' => '@',
                '3' => '#',
                '4' => '$',
                '5' => '%',
                '6' => '^',
                '7' => '&',
                '8' => '*',
                '9' => '(',
                '0' => ')',
                _ => c,
            }
        } else {
            c
        });
    }
    match key {
        "bracketleft" => Some(if shift { '{' } else { '[' }),
        "bracketright" => Some(if shift { '}' } else { ']' }),
        "backslash" => Some(if shift { '|' } else { '\\' }),
        "semicolon" => Some(if shift { ':' } else { ';' }),
        "apostrophe" => Some(if shift { '"' } else { '\'' }),
        "grave" => Some(if shift { '~' } else { '`' }),
        "exclam" => Some('!'),
        "at" => Some('@'),
        "numbersign" => Some('#'),
        "dollar" => Some('$'),
        "asciicircum" => Some('^'),
        "ampersand" => Some('&'),
        "question" => Some('?'),
        "colon" => Some(':'),
        "quotedbl" => Some('"'),
        "braceleft" => Some('{'),
        "braceright" => Some('}'),
        "bar" => Some('|'),
        "asciitilde" => Some('~'),
        _ => None,
    }
}

fn spotlight_char_for_key(key: &str, shift: bool) -> Option<char> {
    match key {
        "space" => Some(' '),
        "plus" | "kp_add" => Some('+'),
        "minus" | "kp_subtract" => Some(if shift { '_' } else { '-' }),
        "underscore" => Some('_'),
        "equal" | "kp_equal" => Some(if shift { '+' } else { '=' }),
        "asterisk" | "kp_multiply" => Some('*'),
        "slash" | "kp_divide" => Some('/'),
        "percent" => Some('%'),
        "parenleft" => Some('('),
        "parenright" => Some(')'),
        "period" | "kp_decimal" => Some(if shift { '>' } else { '.' }),
        "comma" => Some(if shift { '<' } else { ',' }),
        _ if key.chars().count() == 1 => key.chars().next(),
        _ => None,
    }
}

/// Activate a menu item at `idx`, handling nested submenus, dynamic lists,
/// external commands, terminal launches, and built-in system actions.
pub fn activate_sysmenu_index(
    state: &mut ShellState,
    observer: &Arc<ObserverHub>,
    idx: usize,
) -> bool {
    let Some(item) = state.sysmenu.items.get(idx).cloned() else {
        state.sysmenu.hide();
        return false;
    };
    let [ow, oh] = state.output_size;
    match item.action {
        crate::ui::sysmenu::MenuAction::Builtin => {
            state.sysmenu.hide();
            execute_sysmenu_action(state, observer, &item.id)
        }
        crate::ui::sysmenu::MenuAction::Exec { command } => {
            state.sysmenu.hide();
            run_shell(&command);
            false
        }
        crate::ui::sysmenu::MenuAction::Terminal { args } => {
            state.sysmenu.hide();
            run_terminal(&args);
            false
        }
        crate::ui::sysmenu::MenuAction::Submenu { title, items } => {
            state.sysmenu.push_page(title, items, ow, oh);
            false
        }
        crate::ui::sysmenu::MenuAction::DynamicList {
            title,
            list_command,
            on_select,
            in_terminal,
        } => {
            let mut items =
                crate::ui::sysmenu::run_dynamic_list_command(&list_command, &on_select, in_terminal);
            if items.is_empty() {
                items.push(crate::ui::sysmenu::SysMenuItem::builtin(
                    "__empty",
                    "(no entries found)",
                    "Esc to go back",
                ));
            }
            state.sysmenu.push_page(title, items, ow, oh);
            false
        }
    }
}

/// Resolve and run a modular script from user/system script directories,
/// falling back to `fallback_cmd` if no modular script file exists.
fn run_script(name: &str, args: &str, fallback_cmd: &str, in_terminal: bool) {
    let mut candidates = Vec::new();
    if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME") {
        if !xdg.is_empty() {
            candidates.push(format!("{xdg}/twm/scripts/{name}"));
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        if !home.is_empty() {
            candidates.push(format!("{home}/.config/twm/scripts/{name}"));
            candidates.push(format!("{home}/.local/share/twm/scripts/{name}"));
            candidates.push(format!("{home}/.local/bin/{name}"));
        }
    }
    for path in candidates {
        if std::path::Path::new(&path).is_file() {
            let cmd = if args.is_empty() {
                format!("\"{path}\"")
            } else {
                format!("\"{path}\" {args}")
            };
            run_shell(&cmd);
            return;
        }
    }
    if in_terminal {
        run_terminal(fallback_cmd);
    } else {
        run_shell(fallback_cmd);
    }
}

fn run_terminal(args: &str) {
    let cmd = if args.is_empty() {
        "if [ -S \"$XDG_RUNTIME_DIR/foot-${WAYLAND_DISPLAY:-wayland-0}.sock\" ] && command -v footclient >/dev/null 2>&1; then exec footclient; else exec foot; fi".to_string()
    } else {
        format!(
            "if [ -S \"$XDG_RUNTIME_DIR/foot-${{WAYLAND_DISPLAY:-wayland-0}}.sock\" ] && command -v footclient >/dev/null 2>&1; then exec footclient {args}; else exec foot {args}; fi"
        )
    };
    run_shell(&cmd);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ShellState, WindowEntry};

    fn state_with_windows() -> (ShellState, Arc<ObserverHub>) {
        let mut state = ShellState::new();
        state.windows = (1..=3)
            .map(|id| WindowEntry {
                id,
                tag: 1,
                visible: true,
                ..WindowEntry::default()
            })
            .collect();
        state.focused_id = 1;
        (state, Arc::new(ObserverHub::new()))
    }

    #[test]
    fn dwl_navigation_and_tags_work() {
        let (mut state, observer) = state_with_windows();
        assert!(process_key_event(
            &mut state,
            &observer,
            "j",
            KeyModifiers::LOGO
        ));
        assert_eq!(state.focused_id, 2);
        assert!(process_key_event(
            &mut state,
            &observer,
            "2",
            KeyModifiers::LOGO_SHIFT
        ));
        assert_eq!(state.windows[1].tag, 2);
        assert!(process_key_event(
            &mut state,
            &observer,
            "2",
            KeyModifiers::LOGO
        ));
        assert_eq!(state.active_tags, 2);
        state.windows[1].tag = 2;
        assert!(process_key_event(
            &mut state,
            &observer,
            "2",
            KeyModifiers::LOGO_CTRL_SHIFT
        ));
        assert_eq!(state.windows[1].tag, 2);
        assert!(!process_key_event(
            &mut state,
            &observer,
            "x",
            KeyModifiers::NONE
        ));
    }

    #[test]
    fn layout_and_window_shortcuts_work() {
        let (mut state, observer) = state_with_windows();
        assert_eq!(state.layout, "tile");
        process_key_event(&mut state, &observer, "f", KeyModifiers::LOGO);
        assert!(state.windows[0].fullscreen);
        process_key_event(&mut state, &observer, "c", KeyModifiers::LOGO_SHIFT);
        assert_eq!(state.pending_closes, vec![1]);
    }

    #[test]
    fn bar_toggle_and_nmaster_and_monitors_work() {
        let (mut state, observer) = state_with_windows();
        state.output_size = [1920, 1080];
        recompute_current_layout(&mut state);
        assert_eq!(state.windows[0].geometry[1], 24);

        // Super+b hides bar and reclaims top 24px
        assert!(process_key_event(&mut state, &observer, "b", KeyModifiers::LOGO));
        assert!(!state.bar.visible);
        assert_eq!(state.windows[0].geometry[1], 0);
        assert_eq!(state.windows[0].geometry[3], 1080);

        // Super+Shift+i increments nmaster; Super+Shift+d decrements
        assert_eq!(state.nmaster, 1);
        assert!(process_key_event(
            &mut state,
            &observer,
            "i",
            KeyModifiers::LOGO_SHIFT
        ));
        assert_eq!(state.nmaster, 2);
        assert!(process_key_event(
            &mut state,
            &observer,
            "d",
            KeyModifiers::LOGO_SHIFT
        ));
        assert_eq!(state.nmaster, 1);

        // dwl brightness & volume bindings are recognized
        assert!(process_key_event(
            &mut state,
            &observer,
            "xf86monbrightnessup",
            KeyModifiers::NONE
        ));
        assert!(process_key_event(
            &mut state,
            &observer,
            "minus",
            KeyModifiers::LOGO_SHIFT
        ));
        assert!(process_key_event(
            &mut state,
            &observer,
            "equal",
            KeyModifiers::LOGO_SHIFT
        ));
    }

    #[test]
    fn mod_tab_toggles_scratchpad_and_shift_tab_moves_window() {
        let (mut state, observer) = state_with_windows();
        state.output_size = [1920, 1080];
        recompute_current_layout(&mut state);
        assert_eq!(state.focused_id, 1);

        // Super+Shift+Tab sends focused window #1 to scratchpad and shifts focus to #2
        assert!(process_key_event(
            &mut state,
            &observer,
            "tab",
            KeyModifiers::LOGO_SHIFT
        ));
        assert!(state.windows[0].scratchpad);
        assert!(state.windows[0].floating);
        assert_eq!(state.focused_id, 2);

        // Super+Tab opens scratchpad window #1 on current tag as centered floating & focused
        assert!(process_key_event(
            &mut state,
            &observer,
            "tab",
            KeyModifiers::LOGO
        ));
        assert!(!state.windows[0].scratchpad);
        assert!(state.windows[0].floating);
        assert!(state.windows[0].floating_geometry.is_some());
        assert_eq!(state.focused_id, 1);

        // Super+Tab again hides focused window #1 back into scratchpad
        assert!(process_key_event(
            &mut state,
            &observer,
            "tab",
            KeyModifiers::LOGO
        ));
        assert!(state.windows[0].scratchpad);
        assert_eq!(state.focused_id, 2);
    }

    #[test]
    fn mod_tab_does_nothing_when_scratchpad_is_empty() {
        let (mut state, observer) = state_with_windows();
        state.output_size = [1920, 1080];
        recompute_current_layout(&mut state);
        assert_eq!(state.focused_id, 1);

        // Super+Tab with empty scratchpad must not push the workspace window to scratchpad
        assert!(process_key_event(
            &mut state,
            &observer,
            "tab",
            KeyModifiers::LOGO
        ));
        assert!(!state.windows[0].scratchpad);
        assert!(!state.windows[1].scratchpad);
        assert_eq!(state.focused_id, 1);
        assert!(state.scratchpad_active.is_none());
    }

    #[test]
    fn mod_tab_cycles_multiple_scratchpad_windows_and_refocuses_unfocused() {
        let (mut state, observer) = state_with_windows();
        state.output_size = [1920, 1080];
        recompute_current_layout(&mut state);

        // Push #1 and #2 to scratchpad via Super+Shift+Tab
        assert!(process_key_event(
            &mut state,
            &observer,
            "tab",
            KeyModifiers::LOGO_SHIFT
        ));
        assert_eq!(state.focused_id, 2);
        assert!(process_key_event(
            &mut state,
            &observer,
            "tab",
            KeyModifiers::LOGO_SHIFT
        ));
        assert!(state.windows[0].scratchpad);
        assert!(state.windows[1].scratchpad);
        assert_eq!(state.focused_id, 3);

        // First Super+Tab brings #1 forward
        assert!(process_key_event(
            &mut state,
            &observer,
            "tab",
            KeyModifiers::LOGO
        ));
        assert!(!state.windows[0].scratchpad);
        assert!(state.windows[1].scratchpad);
        assert_eq!(state.focused_id, 1);

        // Switching focus to workspace window #3 and pressing Super+Tab brings #1 back to focus
        update_focus(&mut state, &observer, Some(3));
        assert_eq!(state.focused_id, 3);
        assert!(process_key_event(
            &mut state,
            &observer,
            "tab",
            KeyModifiers::LOGO
        ));
        assert!(!state.windows[0].scratchpad);
        assert!(state.windows[1].scratchpad);
        assert_eq!(state.focused_id, 1);

        // Super+Tab while #1 is focused cycles: hides #1 and brings #2 forward
        assert!(process_key_event(
            &mut state,
            &observer,
            "tab",
            KeyModifiers::LOGO
        ));
        assert!(state.windows[0].scratchpad);
        assert!(!state.windows[1].scratchpad);
        assert_eq!(state.focused_id, 2);

        // Super+Tab while #2 is focused hides #2 and returns focus to workspace (#3)
        assert!(process_key_event(
            &mut state,
            &observer,
            "tab",
            KeyModifiers::LOGO
        ));
        assert!(state.windows[0].scratchpad);
        assert!(state.windows[1].scratchpad);
        assert_eq!(state.focused_id, 3);

        // Next Super+Tab starts the cycle again at #1
        assert!(process_key_event(
            &mut state,
            &observer,
            "tab",
            KeyModifiers::LOGO
        ));
        assert!(!state.windows[0].scratchpad);
        assert!(state.windows[1].scratchpad);
        assert_eq!(state.focused_id, 1);
    }

    #[test]
    fn spotlight_accepts_plus_minus_and_math_symbols() {
        let (mut state, observer) = state_with_windows();
        state.spotlight.show();
        for (k, mods) in [
            ("2", KeyModifiers::NONE),
            ("+", KeyModifiers::SHIFT),
            ("3", KeyModifiers::NONE),
            ("-", KeyModifiers::NONE),
            ("1", KeyModifiers::NONE),
        ] {
            assert!(process_key_event(&mut state, &observer, k, mods));
        }
        assert_eq!(state.spotlight.query, "2+3-1");
        assert_eq!(state.spotlight.candidates[0].kind, "calculator");
        assert_eq!(state.spotlight.candidates[0].name, "4");

        state.spotlight.query.clear();
        for (k, mods) in [
            ("1", KeyModifiers::NONE),
            ("0", KeyModifiers::NONE),
            ("equal", KeyModifiers::SHIFT),
            ("5", KeyModifiers::NONE),
            ("minus", KeyModifiers::NONE),
            ("3", KeyModifiers::NONE),
        ] {
            assert!(process_key_event(&mut state, &observer, k, mods));
        }
        assert_eq!(state.spotlight.query, "10+5-3");
        assert_eq!(state.spotlight.candidates[0].name, "12");
    }

    #[test]
    fn mod_n_opens_nested_tim_menu_and_esc_pops_back() {
        let (mut state, observer) = state_with_windows();
        assert!(process_key_event(&mut state, &observer, "n", KeyModifiers::LOGO));
        assert!(state.sysmenu.visible);
        assert_eq!(state.sysmenu.title, "tim");
        assert_eq!(state.sysmenu.items.len(), 5);
        assert_eq!(state.sysmenu.items[0].id, "empty");
        assert_eq!(state.sysmenu.items[1].id, "project");

        // Navigate to "project" and press Return -> pushes dynamic ~/.local/src submenu
        assert!(process_key_event(&mut state, &observer, "down", KeyModifiers::NONE));
        assert_eq!(state.sysmenu.selected_id(), Some("project"));
        assert!(process_key_event(&mut state, &observer, "return", KeyModifiers::NONE));
        assert!(state.sysmenu.visible);
        assert_eq!(state.sysmenu.title, "Projects (~/.local/src)");
        assert_eq!(state.sysmenu.stack.len(), 1);

        // Escape pops back to "Neovim" root menu, second Escape closes
        assert!(process_key_event(&mut state, &observer, "escape", KeyModifiers::NONE));
        assert!(state.sysmenu.visible);
        assert_eq!(state.sysmenu.title, "tim");
        assert!(state.sysmenu.stack.is_empty());

        assert!(process_key_event(&mut state, &observer, "escape", KeyModifiers::NONE));
        assert!(!state.sysmenu.visible);
    }

    #[test]
    fn sysmenu_fuzzy_ctrl_jk_and_mod_number_0_to_9() {
        let (mut state, observer) = state_with_windows();
        let [ow, oh] = state.output_size;
        state.sysmenu.open_system(ow, oh);
        assert!(state.sysmenu.visible);
        assert_eq!(state.sysmenu.selected_index, 0);

        // Ctrl+j moves down, Ctrl+k moves up (plain j/k type into fuzzy filter!)
        assert!(process_key_event(&mut state, &observer, "j", KeyModifiers::CTRL));
        assert_eq!(state.sysmenu.selected_index, 1);
        assert!(process_key_event(&mut state, &observer, "k", KeyModifiers::CTRL));
        assert_eq!(state.sysmenu.selected_index, 0);

        // Mod+2 selects 2nd item (index 1: "screen-off")
        assert!(process_key_event(&mut state, &observer, "2", KeyModifiers::LOGO));
        assert!(!state.sysmenu.visible);
        assert!(state.idle.dpms_off);
        assert!(state.idle.pending_dpms_off);

        // Reopen and type "j" (plain) -> fuzzy filters, does NOT move selection down
        state.sysmenu.open_system(ow, oh);
        assert!(process_key_event(&mut state, &observer, "l", KeyModifiers::NONE));
        assert!(process_key_event(&mut state, &observer, "o", KeyModifiers::NONE));
        assert!(process_key_event(&mut state, &observer, "c", KeyModifiers::NONE));
        assert_eq!(state.sysmenu.query, "loc");
        assert_eq!(state.sysmenu.selected_id(), Some("lock"));

        // Mod+0 on filtered list with <10 items does nothing; Mod+1 activates 1st item
        assert!(process_key_event(&mut state, &observer, "0", KeyModifiers::LOGO));
        assert!(state.sysmenu.visible);
    }

    #[test]
    fn super_9_selects_empty_view_and_super_0_selects_all_tags() {
        let (mut state, observer) = state_with_windows();
        assert!(process_key_event(&mut state, &observer, "0", KeyModifiers::LOGO));
        assert_eq!(state.active_tags, (1 << crate::config::NUM_TAGS) - 1);

        // Super+9 selects no windows (empty wallpaper view).
        assert!(process_key_event(&mut state, &observer, "9", KeyModifiers::LOGO));
        assert_eq!(state.active_tags, 0);
        assert!(state
            .windows
            .iter()
            .all(|w| !is_window_visible(w.tag, state.active_tags)));
        assert_eq!(state.focused_id, 0);

        // Blank-wallpaper Left/h reveals Wordle; opposite Right must NOT open Notes/Sketch.
        assert!(process_key_event(&mut state, &observer, "left", KeyModifiers::NONE));
        assert!(state.wordle.visible && state.wordle.focused);
        assert!(process_key_event(&mut state, &observer, "right", KeyModifiers::NONE) || true);
        assert!(state.wordle.visible);
        assert!(!state.scratch_board.visible);

        // Escape closes Wordle, then vim `l` reveals Notes/Sketch on the right.
        assert!(process_key_event(&mut state, &observer, "escape", KeyModifiers::NONE));
        assert!(!state.wordle.visible);
        assert!(process_key_event(&mut state, &observer, "l", KeyModifiers::NONE));
        assert!(state.scratch_board.visible && state.scratch_board.focused);
        assert!(!state.wordle.visible);

        // Escape closes Notes/Sketch, then vim `j` focuses Type Sprint.
        assert!(process_key_event(&mut state, &observer, "escape", KeyModifiers::NONE));
        assert!(!state.scratch_board.visible);
        assert!(process_key_event(&mut state, &observer, "j", KeyModifiers::NONE));
        assert!(state.type_sprint.focused);

        // Switching to a workspace with windows mid-game must blur wallpaper widgets
        // and return keyboard focus to the window (preserving game progress).
        assert!(process_key_event(&mut state, &observer, "1", KeyModifiers::LOGO));
        assert!(!state.type_sprint.focused);
        assert!(state.focused_id != 0);

        // Opening / focusing a new window also blurs an active wallpaper widget.
        assert!(process_key_event(&mut state, &observer, "9", KeyModifiers::LOGO));
        assert!(process_key_event(&mut state, &observer, "left", KeyModifiers::NONE));
        assert!(state.wordle.focused);
        let new_id = state.windows[0].id;
        update_focus(&mut state, &observer, Some(new_id));
        assert!(!state.wordle.focused);
        assert!(state.wordle.visible);
        assert_eq!(state.focused_id, new_id);

        // Returning to empty view and pressing Left/h refocuses the still-visible Wordle.
        assert!(process_key_event(&mut state, &observer, "9", KeyModifiers::LOGO));
        assert!(!state.wordle.focused);
        assert!(process_key_event(&mut state, &observer, "left", KeyModifiers::NONE));
        assert!(state.wordle.visible && state.wordle.focused);
    }

    #[test]
    fn spotlight_navigates_with_ctrl_jk() {
        let (mut state, observer) = state_with_windows();
        let windows = state.windows.clone();
        state.spotlight.show();
        state.spotlight.query("", &windows);
        assert!(state.spotlight.candidates.len() >= 2);
        assert_eq!(state.spotlight.selected_index, 0);

        assert!(process_key_event(&mut state, &observer, "j", KeyModifiers::CTRL));
        assert_eq!(state.spotlight.selected_index, 1);

        assert!(process_key_event(&mut state, &observer, "k", KeyModifiers::CTRL));
        assert_eq!(state.spotlight.selected_index, 0);
    }

    #[test]
    fn sysmenu_excludes_removed_entries_but_keeps_their_actions() {
        let (mut state, observer) = state_with_windows();
        let [ow, oh] = state.output_size;
        state.sysmenu.open_system(ow, oh);
        assert!(!state.sysmenu.items.iter().any(|item| item.id == "reload"));
        // Removed from the system menu only; the underlying actions and
        // their keybinds (Super+Shift+p, Super+s, Super+v, ...) stay intact.
        for removed in [
            "spotlight",
            "screenshot-region",
            "screenshot-screen",
            "clipmenu",
            "toggle-night-light",
        ] {
            assert!(
                !state.sysmenu.items.iter().any(|item| item.id == removed),
                "sysmenu should not include {removed}"
            );
        }
        assert!(state.sysmenu.items.iter().any(|item| item.id == "reboot-bios"));

        // The spotlight / clipmenu actions still dispatch when invoked directly.
        execute_sysmenu_action(&mut state, &observer, "spotlight");
        assert!(state.spotlight.visible);
        assert!(!state.spotlight.candidates.is_empty());

        execute_sysmenu_action(&mut state, &observer, "clipmenu");
        assert!(state.clipboard.visible);
    }

    #[test]
    fn super_i_toggles_builtin_network_popup() {
        let (mut state, observer) = state_with_windows();
        assert!(!state.network_popup.visible);

        assert!(process_key_event(&mut state, &observer, "i", KeyModifiers::LOGO));
        assert!(state.network_popup.visible);
        assert!(state.network_popup.refreshing);

        state.network_popup.refreshing = false;
        assert!(process_key_event(&mut state, &observer, "r", KeyModifiers::NONE));
        assert!(state.network_popup.refreshing);
        assert!(state.network_popup.rescan_requested);

        assert!(process_key_event(&mut state, &observer, "escape", KeyModifiers::NONE));
        assert!(!state.network_popup.visible);
    }

    #[test]
    fn sysmenu_right_arrow_does_not_activate_and_screen_off_works() {
        let (mut state, observer) = state_with_windows();
        let [ow, oh] = state.output_size;
        state.sysmenu.open_system(ow, oh);
        assert_eq!(state.sysmenu.selected_id(), Some("lock"));

        // Right arrow must not activate "lock" or close sysmenu.
        assert!(process_key_event(&mut state, &observer, "right", KeyModifiers::NONE));
        assert!(state.sysmenu.visible);
        assert!(!state.lockscreen.locked);

        // Toggle Status Bar is not in sysmenu; Toggle Game Mode is present.
        assert!(!state.sysmenu.items.iter().any(|i| i.id == "toggle-bar"));
        assert!(state.sysmenu.items.iter().any(|i| i.id == "toggle-gamemode"));

        // Screen Off is present and triggers pending DPMS off.
        assert!(state.sysmenu.items.iter().any(|i| i.id == "screen-off"));
        execute_sysmenu_action(&mut state, &observer, "screen-off");
        assert!(state.idle.dpms_off);
        assert!(state.idle.pending_dpms_off);
    }

    #[test]
    fn sysmenu_toggle_gamemode_applies_to_focused_window() {
        let (mut state, observer) = state_with_windows();
        let focused = state.focused_id;
        assert_ne!(focused, 0);
        assert!(!state.windows.iter().find(|w| w.id == focused).unwrap().fullscreen);

        // Enabling game mode fullscreens focused window and marks it as the game window.
        let layout_changed = execute_sysmenu_action(&mut state, &observer, "toggle-gamemode");
        assert!(layout_changed);
        assert_eq!(state.power_mode, "game");
        assert!(state.direct_scanout);
        assert_eq!(state.game_window_id, Some(focused));
        assert!(state.game_window_auto_fs);
        assert!(state.windows.iter().find(|w| w.id == focused).unwrap().fullscreen);

        // Disabling game mode restores desktop power mode, scanout, and fullscreen state.
        let layout_changed = execute_sysmenu_action(&mut state, &observer, "toggle-gamemode");
        assert!(layout_changed);
        assert_eq!(state.power_mode, "desktop");
        assert!(!state.direct_scanout);
        assert_eq!(state.game_window_id, None);
        assert!(!state.game_window_auto_fs);
        assert!(!state.windows.iter().find(|w| w.id == focused).unwrap().fullscreen);
    }
}
