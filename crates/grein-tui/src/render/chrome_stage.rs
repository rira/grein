use crate::app::{AppState, SidebarView};
use crate::keymap::{BindableAction, KeymapPreset};
use crate::stage_views::StageViewId;
use crate::theme::ThemePalette;
use ratatui::style::{Color, Style};

use super::chrome::display_width;
use super::help_modal::format_chord_os_aware;

#[derive(Clone)]
pub(super) struct RightTelemetrySegment {
    pub(super) text: String,
    pub(super) compact: Option<String>,
    pub(super) style: Style,
    pub(super) priority: u8,
}

pub(super) fn right_segments_width(segments: &[RightTelemetrySegment]) -> usize {
    if segments.is_empty() {
        return 0;
    }
    segments
        .iter()
        .map(|s| display_width(&s.text))
        .sum::<usize>()
        + segments.len().saturating_sub(1) * 3
}

fn pair_hint_segment(a: Option<String>, b: Option<String>, suffix: &str) -> Option<String> {
    match (a, b) {
        (Some(x), Some(y)) => Some(format!("{x}/{y} {suffix}")),
        (Some(x), None) | (None, Some(x)) => Some(format!("{x} {suffix}")),
        (None, None) => None,
    }
}

fn join_hint_segments(segments: Vec<Option<String>>) -> String {
    segments
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" · ")
}

fn busy_target_cue(state: &AppState, thread_id: &str) -> Option<String> {
    let preview = state.active_turn_preview(thread_id, 24);
    if state.split.is_split() {
        let title = state.display_title_for(thread_id, thread_id);
        match preview {
            Some(p) => Some(format!("[{title}] \"{p}\"")),
            None => Some(format!("[{title}]")),
        }
    } else {
        preview.map(|p| format!("\"{p}\""))
    }
}

fn format_write_status_hints(
    state: &AppState,
    active_is_terminal: bool,
    terminal_exited: bool,
    is_busy: bool,
) -> String {
    let km = &state.ui_prefs.keymap;
    let first_chord = |action: BindableAction| -> Option<String> {
        km.chords_for(action)
            .first()
            .map(|c| format_chord_os_aware(c, km.preset))
    };
    let manage_key =
        first_chord(BindableAction::EnterManageMode).unwrap_or_else(|| "Ctrl+G".to_string());
    let help_segment = match first_chord(BindableAction::Help) {
        Some(h) => format!("{h} help"),
        None => "/:help".to_string(),
    };
    if state.ui_prefs.chrome_visibility.compact_hints {
        if active_is_terminal {
            if terminal_exited {
                return format!("exited · Enter restart · {manage_key} manage");
            }
            return format!("{manage_key} manage");
        }
        if is_busy {
            return join_hint_segments(vec![
                Some("Esc cancel".to_string()),
                Some(format!("{manage_key} manage")),
                Some("Ctrl+C cancel".to_string()),
                busy_target_cue(state, state.active_thread_id()),
            ]);
        }
        return format!("{manage_key} manage · {help_segment}");
    }
    let palette_segment = match first_chord(BindableAction::CommandPalette) {
        Some(p) => format!("{p} palette"),
        None => format!("{manage_key} : palette"),
    };
    let zoom_segment = match first_chord(BindableAction::ToggleZoom) {
        Some(z) => format!("{z} sidebar"),
        None => format!("{manage_key} z sidebar"),
    };
    let scroll_up_key = first_chord(BindableAction::ScrollUp);
    let scroll_down_key = first_chord(BindableAction::ScrollDown);
    let prev_sib_key = first_chord(BindableAction::PrevSibling);
    let next_sib_key = first_chord(BindableAction::NextSibling);
    let tree_segment = if [
        BindableAction::TreeUp,
        BindableAction::TreeDown,
        BindableAction::TreeParent,
        BindableAction::TreeChild,
    ]
    .into_iter()
    .all(|a| km.is_default_chords(a))
    {
        Some("Shift+↑/↓/←/→".to_string())
    } else {
        let custom: Vec<String> = [
            first_chord(BindableAction::TreeUp),
            first_chord(BindableAction::TreeDown),
            first_chord(BindableAction::TreeParent),
            first_chord(BindableAction::TreeChild),
        ]
        .into_iter()
        .flatten()
        .collect();
        (!custom.is_empty()).then(|| custom.join("/"))
    };

    if active_is_terminal {
        if terminal_exited {
            return format!("exited · Enter restart · Esc/{manage_key} manage");
        }
        return join_hint_segments(vec![
            Some(format!("{manage_key} manage")),
            Some(palette_segment),
            Some(zoom_segment),
            pair_hint_segment(scroll_up_key, scroll_down_key, "scroll"),
            Some(format!("{manage_key} 1..9 root")),
        ]);
    }

    if is_busy {
        return join_hint_segments(vec![
            Some("Esc cancel".to_string()),
            Some(format!("{manage_key} manage")),
            Some(zoom_segment),
            Some("Ctrl+C cancel".to_string()),
            busy_target_cue(state, state.active_thread_id()),
        ]);
    }

    let scroll_segment = pair_hint_segment(scroll_up_key, scroll_down_key, "scroll")
        .or_else(|| Some("PgUp/PgDn scroll".to_string()));
    let nav_segment = pair_hint_segment(prev_sib_key, next_sib_key, "sibling").or(tree_segment);

    join_hint_segments(vec![
        Some(format!("{manage_key} manage")),
        Some(palette_segment),
        Some(zoom_segment),
        scroll_segment,
        nav_segment,
        Some(help_segment),
    ])
}

pub(super) fn active_selection_hint(preset: KeymapPreset) -> &'static str {
    match preset {
        KeymapPreset::MacOs => "Selection active · Cmd+C / Right-click copy · Esc clear",
        KeymapPreset::Standard => "Selection active · Ctrl+Shift+C / Right-click copy · Esc clear",
    }
}

pub(super) fn compact_manage_chord_label(state: &AppState) -> String {
    let km = &state.ui_prefs.keymap;
    let Some(chord) = km.chords_for(BindableAction::EnterManageMode).first() else {
        return "C-g".to_string();
    };
    let full = format_chord_os_aware(chord, km.preset);
    if full == "Ctrl+G" {
        "C-g".to_string()
    } else if let Some(rest) = full.strip_prefix("Ctrl+") {
        format!("C-{}", rest.to_ascii_lowercase())
    } else {
        full
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn resolve_status_mode_pill(
    state: &AppState,
    theme: &ThemePalette,
    tree_focused: bool,
    inspecting_subagent: bool,
    inspecting_trace: bool,
    active_stage_view: Option<StageViewId>,
    active_is_group: bool,
    active_is_terminal: bool,
) -> (&'static str, Color, Color) {
    if tree_focused {
        match state.worktree_panel.sidebar_view {
            SidebarView::Grein => {
                if active_is_group {
                    (
                        " MANAGE · GROUP ",
                        theme.pill_manage_bg,
                        theme.pill_manage_fg,
                    )
                } else {
                    (
                        " MANAGE · GREIN ",
                        theme.pill_manage_bg,
                        theme.pill_manage_fg,
                    )
                }
            }
            SidebarView::Worktrees => (
                " MANAGE · WORKTREES ",
                theme.pill_manage_bg,
                theme.pill_manage_fg,
            ),
        }
    } else if inspecting_subagent {
        (
            " INSPECT · SUBAGENT ",
            theme.pill_manage_bg,
            theme.pill_manage_fg,
        )
    } else if inspecting_trace {
        (
            " INSPECT · TRACE ",
            theme.pill_manage_bg,
            theme.pill_manage_fg,
        )
    } else if let Some(view) = active_stage_view {
        (
            view.descriptor().badge,
            theme.pill_manage_bg,
            theme.pill_manage_fg,
        )
    } else if active_is_group {
        (" GROUP ", theme.pill_manage_bg, theme.pill_manage_fg)
    } else if active_is_terminal {
        (" WRITE · SHELL ", theme.pill_write_bg, theme.pill_write_fg)
    } else {
        (" WRITE · AGENT ", theme.pill_write_bg, theme.pill_write_fg)
    }
}

pub(super) fn build_split_telemetry_segment(
    state: &AppState,
    tree_focused: bool,
    theme: &ThemePalette,
    bar_bg: Color,
) -> RightTelemetrySegment {
    let split_badge = if state
        .split
        .is_four_grid_stage_demounted(state.is_stage_preview_active())
    {
        if matches!(state.split.stage_slot_id().index(), 0 | 2) {
            "split 1+2"
        } else {
            "split 2+1"
        }
    } else {
        match state.split.layout {
            crate::split::SplitLayout::Single => "split 1",
            crate::split::SplitLayout::TwoEqual => "split 2",
            crate::split::SplitLayout::ThreeLeftOneRightTwo => "split 1+2",
            crate::split::SplitLayout::ThreeLeftTwoRightOne => "split 2+1",
            crate::split::SplitLayout::FourGrid => "split 2×2",
        }
    };
    let slot_focus_tag =
        (!tree_focused).then(
            || match state.split.slot_target(state.split.focused_pane.index()) {
                Some(crate::split::SlotTarget::Stage) => "Stage".to_string(),
                Some(crate::split::SlotTarget::Pinned(tid)) => match state.split.pin_index(&tid) {
                    Some(idx) => format!("#{}", idx + 1),
                    None => state.split.focused_pane.short_label().to_string(),
                },
                None => state.split.focused_pane.short_label().to_string(),
            },
        );
    let (text, compact) = match slot_focus_tag {
        Some(tag) => (
            format!("{split_badge} · {tag}"),
            Some(split_badge.to_string()),
        ),
        None => (split_badge.to_string(), None),
    };
    RightTelemetrySegment {
        text,
        compact,
        style: Style::default().fg(theme.accent).bg(bar_bg),
        priority: 2,
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn resolve_status_left_hint(
    state: &AppState,
    tree_focused: bool,
    inspecting_subagent: bool,
    inspecting_trace: bool,
    active_stage_view: Option<StageViewId>,
    active_is_terminal: bool,
    active_id: &str,
    is_busy: bool,
) -> String {
    if tree_focused {
        match state.worktree_panel.sidebar_view {
            SidebarView::Grein => {
                "[↵]write [a]gent [f]ork [s]hell [p]in [w]pane [r]ename [d]el [z]oom  : cmd  ? help"
                    .to_string()
            }
            SidebarView::Worktrees => {
                "[↵]attach [n]ew [s]hell [r]efresh [d]el [z]oom  / filter  p/: cmd  ? help"
                    .to_string()
            }
        }
    } else if inspecting_subagent {
        let manage_key = state
            .ui_prefs
            .keymap
            .chords_for(BindableAction::EnterManageMode)
            .first()
            .map(|c| format_chord_os_aware(c, state.ui_prefs.keymap.preset))
            .unwrap_or_else(|| "Ctrl+G".to_string());
        format!("Esc back · PgUp/PgDn scroll · End follow · {manage_key} manage")
    } else if inspecting_trace {
        let manage_key = state
            .ui_prefs
            .keymap
            .chords_for(BindableAction::EnterManageMode)
            .first()
            .map(|c| format_chord_os_aware(c, state.ui_prefs.keymap.preset))
            .unwrap_or_else(|| "Ctrl+G".to_string());
        format!("Esc back · ↑/↓ span · ←/→ fold · Enter detail · f fork · s snaps · e export · {manage_key} manage")
    } else if let Some(view) = active_stage_view {
        view.descriptor().footer_hint.to_string()
    } else {
        format_write_status_hints(
            state,
            active_is_terminal,
            state.terminal_exit_code(active_id).is_some(),
            is_busy,
        )
    }
}
