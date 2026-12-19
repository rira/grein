use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Borders, Paragraph};
use ratatui::Frame;

use crate::app::control_tower::{ArmedProtectedApproval, ControlTowerState};
use crate::app::tower_rows::{
    format_compact_tokens, TowerFilter, TowerHitRow, TowerPermissionMode, TowerPhaseTone,
    TowerRow, TowerScope, TowerSnapshot,
};
use crate::app::AppState;
use crate::stage_views::StageViewId;
use crate::theme::ThemePalette;

use super::chrome::{display_width, truncate_line_spans_to_width, truncate_single_line};
use super::group_pane::push_diff_stat_spans;
use super::layout::{contrast_fg_for_bg, rounded_block_styled, theme_text_style, themed_border_style};
use super::profile_modal::badge_tone_color;

const TOWER_KEY_LEGEND: &str =
    "↑/↓ select · Enter jump · t trace · d diff · p pin · x cancel · f filter · g scope · r refresh · Esc back";

pub struct TowerPaneRenderResult {
    pub scroll_y: usize,
    pub max_scroll: usize,
    pub inner_rect: Option<Rect>,
    pub hit_map: Vec<TowerHitRow>,
}

pub(crate) struct TowerViewInput<'a> {
    pub scope_label: &'a str,
    pub filter: TowerFilter,
    pub selected_row: usize,
    pub armed_protected_approval: Option<&'a ArmedProtectedApproval>,
    pub scroll_y: usize,
    pub ensure_selected_visible: bool,
    pub borders: Borders,
    pub pane_focused: bool,
    pub slot_badge: Option<&'a str>,
}

struct ColumnLayout {
    thread_w: usize,
    phase_w: usize,
    sub_w: Option<usize>,
    diff_w: Option<usize>,
    burn_w: Option<usize>,
    action_w: Option<usize>,
}

impl ColumnLayout {
    fn for_width(width: usize) -> Self {
        let show_action = width >= 96;
        let show_burn = width >= 80;
        let show_sub = width >= 66;
        let show_diff = width >= 52;

        let sub_w = show_sub.then_some(5usize);
        let diff_w = show_diff.then_some(12usize);
        let burn_w = show_burn.then_some(7usize);
        let action_w = show_action.then_some(13usize);

        let phase_w = if width >= 80 {
            22
        } else if width >= 52 {
            18
        } else {
            (width / 2).clamp(10, 16)
        };

        let opt_cols = 1usize
            + usize::from(show_sub)
            + usize::from(show_diff)
            + usize::from(show_burn)
            + usize::from(show_action);
        let fixed = 2usize
            + phase_w
            + sub_w.unwrap_or(0)
            + diff_w.unwrap_or(0)
            + burn_w.unwrap_or(0)
            + action_w.unwrap_or(0)
            + opt_cols * 2;
        let thread_w = width.saturating_sub(fixed).max(8);

        Self {
            thread_w,
            phase_w,
            sub_w,
            diff_w,
            burn_w,
            action_w,
        }
    }
}

fn selection_row_style(theme: &ThemePalette) -> Style {
    let sel_bg = theme.selection_bg;
    if sel_bg == Color::Reset {
        return Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD);
    }
    let sel_fg = if theme.selection_fg != Color::Reset && theme.selection_fg != sel_bg {
        theme.selection_fg
    } else {
        contrast_fg_for_bg(sel_bg, theme)
    };
    Style::default().bg(sel_bg).fg(sel_fg)
}

fn phase_tone_color(tone: TowerPhaseTone, theme: &ThemePalette) -> Color {
    match tone {
        TowerPhaseTone::Attention | TowerPhaseTone::Queued => theme.warning,
        TowerPhaseTone::Error => theme.error,
        TowerPhaseTone::Active => theme.accent,
        TowerPhaseTone::Idle => theme.muted,
    }
}

fn permission_mode_label(mode: TowerPermissionMode) -> &'static str {
    match mode {
        TowerPermissionMode::AllowOnce => "allow_once",
        TowerPermissionMode::AllowSession => "allow_session",
        TowerPermissionMode::AllowThread => "allow_thread",
        TowerPermissionMode::Deny => "deny",
    }
}

fn filter_pill_label(filter: TowerFilter) -> &'static str {
    match filter {
        TowerFilter::All => "[Filter: All]",
        TowerFilter::Attention => "[Filter: Attention]",
        TowerFilter::Active => "[Filter: Active]",
    }
}

fn pad_text(text: &str, width: usize) -> String {
    let clipped = truncate_single_line(text, width);
    let pad = width.saturating_sub(display_width(&clipped));
    if pad == 0 {
        clipped
    } else {
        format!("{clipped}{}", " ".repeat(pad))
    }
}

fn push_padded_spans(
    out: &mut Vec<Span<'static>>,
    spans: Vec<Span<'static>>,
    target_w: usize,
    pad_style: Style,
) {
    let used: usize = spans.iter().map(|s| display_width(&s.content)).sum();
    if used <= target_w {
        out.extend(spans);
        let pad = target_w - used;
        if pad > 0 {
            out.push(Span::styled(" ".repeat(pad), pad_style));
        }
    } else {
        let fitted = super::chrome::truncate_spans_to_width(spans, target_w);
        let fitted_w: usize = fitted.iter().map(|s| display_width(&s.content)).sum();
        out.extend(fitted);
        let pad = target_w.saturating_sub(fitted_w);
        if pad > 0 {
            out.push(Span::styled(" ".repeat(pad), pad_style));
        }
    }
}

fn format_summary_line(
    snapshot: &TowerSnapshot,
    scope_label: Option<&str>,
    filter: Option<TowerFilter>,
    width: usize,
    theme: &ThemePalette,
) -> Line<'static> {
    let muted = Style::default().fg(theme.muted);
    let attn_style = if snapshot.attention_count > 0 {
        Style::default()
            .fg(theme.warning)
            .add_modifier(Modifier::BOLD)
    } else {
        muted
    };
    let active_style = if snapshot.active_count > 0 {
        Style::default()
            .fg(theme.accent)
            .add_modifier(Modifier::BOLD)
    } else {
        muted
    };

    let mut spans = vec![
        Span::raw(" "),
        Span::styled(format!("⚠ {} attention", snapshot.attention_count), attn_style),
        Span::styled(" · ", muted),
        Span::styled(format!("● {} active", snapshot.active_count), active_style),
        Span::styled(" · ", muted),
        Span::styled(format!("{} idle", snapshot.idle_count), muted),
    ];
    if width >= 56 {
        let sub_style = if snapshot.subagent_count > 0 {
            Style::default().fg(theme.accent)
        } else {
            muted
        };
        spans.push(Span::styled(" · ", muted));
        spans.push(Span::styled(format!("◈ {} sub", snapshot.subagent_count), sub_style));
        spans.push(Span::styled(" · ", muted));
        spans.push(Span::styled(format!("{} queued", snapshot.queued_count), muted));
    }
    if let Some(scope) = scope_label {
        if width >= 72 {
            spans.push(Span::styled("  │  ", muted));
            spans.push(Span::styled(scope.to_string(), theme_text_style(theme)));
        }
    }
    if let Some(f) = filter {
        if width >= 46 {
            spans.push(Span::raw("  "));
            spans.push(Span::styled(
                filter_pill_label(f),
                Style::default()
                    .fg(theme.accent_secondary)
                    .add_modifier(Modifier::BOLD),
            ));
        }
    }
    truncate_line_spans_to_width(Line::from(spans), width)
}

fn format_column_header_line(cols: &ColumnLayout, width: usize, theme: &ThemePalette) -> Line<'static> {
    let hdr = Style::default().fg(theme.muted).add_modifier(Modifier::BOLD);
    let mut spans = vec![
        Span::styled("  ", hdr),
        Span::styled(pad_text("Thread / Branch", cols.thread_w), hdr),
        Span::styled("  ", hdr),
        Span::styled(pad_text("Phase", cols.phase_w), hdr),
    ];
    if let Some(sub_w) = cols.sub_w {
        spans.push(Span::styled("  ", hdr));
        spans.push(Span::styled(pad_text("Sub", sub_w), hdr));
    }
    if let Some(diff_w) = cols.diff_w {
        spans.push(Span::styled("  ", hdr));
        spans.push(Span::styled(pad_text("Diff", diff_w), hdr));
    }
    if let Some(burn_w) = cols.burn_w {
        spans.push(Span::styled("  ", hdr));
        spans.push(Span::styled(pad_text("Burn", burn_w), hdr));
    }
    if let Some(action_w) = cols.action_w {
        spans.push(Span::styled("  ", hdr));
        spans.push(Span::styled(pad_text("Action", action_w), hdr));
    }
    truncate_line_spans_to_width(Line::from(spans), width)
}

fn format_action_cell(row: &TowerRow, theme: &ThemePalette) -> (String, Style) {
    if row.pending_permission.is_some() {
        (
            "y/a/n approve".to_string(),
            Style::default()
                .fg(theme.warning)
                .add_modifier(Modifier::BOLD),
        )
    } else if row.phase_tone == TowerPhaseTone::Error {
        (
            "inspect err".to_string(),
            Style::default()
                .fg(theme.error)
                .add_modifier(Modifier::BOLD),
        )
    } else if row.queued_turns > 0 {
        (
            format!("{} queued", row.queued_turns),
            Style::default().fg(theme.warning),
        )
    } else if row.is_active {
        ("active".to_string(), Style::default().fg(theme.accent))
    } else {
        ("Enter jump".to_string(), Style::default().fg(theme.muted))
    }
}

fn format_tower_row_line(
    row: &TowerRow,
    cols: &ColumnLayout,
    selected: bool,
    width: usize,
    theme: &ThemePalette,
) -> Line<'static> {
    let sel_style = selection_row_style(theme);
    let muted = if selected {
        sel_style
    } else {
        Style::default().fg(theme.muted)
    };
    let text_style = if selected {
        sel_style.add_modifier(Modifier::BOLD)
    } else if row.is_active {
        theme_text_style(theme).add_modifier(Modifier::BOLD)
    } else {
        theme_text_style(theme)
    };
    let base_pad = if selected { sel_style } else { Style::default() };

    let gutter = if selected { "▸ " } else { "  " };
    let gutter_style = if selected {
        sel_style.add_modifier(Modifier::BOLD)
    } else if row.has_unread {
        Style::default()
            .fg(theme.accent)
            .add_modifier(Modifier::BOLD)
    } else {
        muted
    };

    let mut thread_spans = Vec::new();
    if row.is_pinned {
        thread_spans.push(Span::styled(
            "📌 ",
            if selected {
                sel_style
            } else {
                Style::default().fg(theme.accent_secondary)
            },
        ));
    }
    if row.is_active {
        thread_spans.push(Span::styled(
            "● ",
            if selected {
                sel_style
            } else {
                Style::default().fg(theme.accent)
            },
        ));
    }
    if let Some(ref badge) = row.profile_badge {
        let b_color = badge_tone_color(row.profile_badge_tone.as_deref(), theme);
        let b_style = if selected {
            sel_style.add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(b_color).add_modifier(Modifier::BOLD)
        };
        thread_spans.push(Span::styled(format!("[{badge}] "), b_style));
    }
    if row.is_terminal {
        thread_spans.push(Span::styled(
            ">_ ",
            if selected {
                sel_style
            } else {
                Style::default().fg(theme.accent)
            },
        ));
    }
    thread_spans.push(Span::styled(row.title.clone(), text_style));
    if let Some(ref branch) = row.branch {
        thread_spans.push(Span::styled(format!(" ⎇ {branch}"), muted));
    }

    let mut spans = vec![Span::styled(gutter, gutter_style)];
    push_padded_spans(&mut spans, thread_spans, cols.thread_w, base_pad);
    spans.push(Span::styled("  ", base_pad));

    let p_color = phase_tone_color(row.phase_tone, theme);
    let phase_style = if selected {
        sel_style.add_modifier(Modifier::BOLD)
    } else if matches!(row.phase_tone, TowerPhaseTone::Attention | TowerPhaseTone::Error) {
        Style::default().fg(p_color).add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(p_color)
    };
    spans.push(Span::styled(pad_text(&row.phase_label, cols.phase_w), phase_style));

    if let Some(sub_w) = cols.sub_w {
        spans.push(Span::styled("  ", base_pad));
        let (sub_text, sub_style) = if row.active_subagents > 0 {
            (
                format!("◈ {}", row.active_subagents),
                if selected {
                    sel_style
                } else {
                    Style::default().fg(theme.accent)
                },
            )
        } else {
            ("-".to_string(), muted)
        };
        spans.push(Span::styled(pad_text(&sub_text, sub_w), sub_style));
    }

    if let Some(diff_w) = cols.diff_w {
        spans.push(Span::styled("  ", base_pad));
        let mut diff_spans = Vec::new();
        if row.diff_added > 0 || row.diff_deleted > 0 {
            if selected {
                diff_spans.push(Span::styled(
                    format!("+{} -{}", row.diff_added, row.diff_deleted),
                    sel_style,
                ));
            } else {
                push_diff_stat_spans(
                    &mut diff_spans,
                    "",
                    row.diff_added,
                    row.diff_deleted,
                    None,
                    false,
                    theme,
                );
            }
        } else if row.diff_dirty > 0 {
            diff_spans.push(Span::styled(
                format!("*{} dirty", row.diff_dirty),
                if selected {
                    sel_style
                } else {
                    Style::default().fg(theme.dirty)
                },
            ));
        } else {
            diff_spans.push(Span::styled("-", muted));
        }
        push_padded_spans(&mut spans, diff_spans, diff_w, base_pad);
    }

    if let Some(burn_w) = cols.burn_w {
        spans.push(Span::styled("  ", base_pad));
        let burn_text = format_compact_tokens(row.billed_tokens);
        spans.push(Span::styled(pad_text(&burn_text, burn_w), muted));
    }

    if let Some(action_w) = cols.action_w {
        spans.push(Span::styled("  ", base_pad));
        let (action_text, action_style) = format_action_cell(row, theme);
        let style = if selected { sel_style } else { action_style };
        spans.push(Span::styled(pad_text(&action_text, action_w), style));
    }

    let mut line = truncate_line_spans_to_width(Line::from(spans), width);
    if selected {
        line = line.style(sel_style);
        let pad = width.saturating_sub(line.width());
        if pad > 0 {
            line.spans.push(Span::styled(" ".repeat(pad), sel_style));
        }
    }
    line
}

fn format_header_title(
    scope_label: &str,
    filter: TowerFilter,
    slot_badge: Option<&str>,
    max_width: usize,
    theme: &ThemePalette,
) -> (Line<'static>, Option<Line<'static>>) {
    let accent_bold = Style::default().fg(theme.accent).add_modifier(Modifier::BOLD);
    let bold_text = theme_text_style(theme).add_modifier(Modifier::BOLD);
    let muted = Style::default().fg(theme.muted);
    let desc = StageViewId::ControlTower.descriptor();

    let mut left_spans = vec![Span::raw(" ")];
    if let Some(slot) = slot_badge.map(str::trim).filter(|s| !s.is_empty()) {
        left_spans.push(Span::styled(format!("{slot} · "), accent_bold));
    } else {
        left_spans.push(Span::styled("Stage · ", accent_bold));
    }
    left_spans.push(Span::styled("◈ Control Tower", bold_text));
    left_spans.push(Span::styled(format!(" · {scope_label} "), muted));
    let left_line = Line::from(left_spans);

    let right_line = Line::from(vec![
        Span::styled(
            format!(" {} ", filter_pill_label(filter)),
            Style::default()
                .fg(theme.accent_secondary)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            desc.badge,
            Style::default()
                .fg(theme.pill_manage_fg)
                .bg(theme.pill_manage_bg)
                .add_modifier(Modifier::BOLD),
        ),
    ]);

    if left_line.width() + right_line.width() + 2 <= max_width {
        (left_line, Some(right_line))
    } else {
        let compact = truncate_single_line(&format!("◈ Control Tower · {scope_label}"), max_width.saturating_sub(2));
        (
            Line::from(vec![Span::raw(" "), Span::styled(compact, bold_text), Span::raw(" ")]),
            None,
        )
    }
}

fn render_bottom_strip(
    f: &mut Frame,
    area: Rect,
    selected_row: Option<&TowerRow>,
    armed: Option<&ArmedProtectedApproval>,
    theme: &ThemePalette,
) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let width = area.width as usize;
    let muted = Style::default().fg(theme.muted);

    if let Some(row) = selected_row {
        if let Some(ref perm) = row.pending_permission {
            let mut preview_spans = vec![Span::raw(" ")];
            if let Some(ref badge) = row.profile_badge {
                let badge_color = badge_tone_color(row.profile_badge_tone.as_deref(), theme);
                let mut badge_style = Style::default()
                    .fg(badge_color)
                    .add_modifier(Modifier::BOLD);
                if row.profile_prompt_on_enter {
                    badge_style = badge_style.bg(theme.selection_bg);
                }
                preview_spans.push(Span::styled(format!("[{badge}] "), badge_style));
            }
            let tool = perm
                .tool_name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("tool");
            preview_spans.push(Span::styled(
                tool.to_string(),
                Style::default()
                    .fg(theme.warning)
                    .add_modifier(Modifier::BOLD),
            ));
            let used_w: usize = preview_spans.iter().map(|s| display_width(&s.content)).sum();
            let cmd_budget = width.saturating_sub(used_w + 3);
            if cmd_budget > 0 && !perm.command_preview.trim().is_empty() {
                preview_spans.push(Span::styled(" · ", muted));
                preview_spans.push(Span::styled(
                    truncate_single_line(&perm.command_preview, cmd_budget),
                    theme_text_style(theme),
                ));
            }
            let line1 = truncate_line_spans_to_width(Line::from(preview_spans), width);

            let matching_armed = armed.filter(|a| a.request_id == perm.request_id && a.thread_id == row.thread_id);
            let line2 = if let Some(armed_state) = matching_armed {
                let badge = armed_state
                    .profile_badge
                    .as_deref()
                    .or(row.profile_badge.as_deref())
                    .unwrap_or("PROTECTED");
                let armed_tool = armed_state
                    .tool_name
                    .as_deref()
                    .unwrap_or(tool);
                let warn_msg = format!(
                    " Confirm [{badge}] {} on {armed_tool}? Press same key again to execute · Esc cancel",
                    permission_mode_label(armed_state.mode)
                );
                let badge_color = badge_tone_color(row.profile_badge_tone.as_deref(), theme);
                let warn_style = Style::default()
                    .fg(contrast_fg_for_bg(badge_color, theme))
                    .bg(badge_color)
                    .add_modifier(Modifier::BOLD);
                Line::from(Span::styled(truncate_single_line(&warn_msg, width), warn_style))
            } else {
                Line::from(Span::styled(
                    truncate_single_line(" y allow once · a allow session · n deny · Enter jump", width),
                    Style::default()
                        .fg(theme.accent)
                        .add_modifier(Modifier::BOLD),
                ))
            };

            let lines = if area.height >= 2 {
                vec![line1, line2]
            } else {
                vec![line2]
            };
            f.render_widget(Paragraph::new(lines), area);
            return;
        }
    }

    let legend = truncate_single_line(&format!(" {TOWER_KEY_LEGEND}"), width);
    f.render_widget(Paragraph::new(Line::from(Span::styled(legend, muted))), area);
}

pub fn render_group_fleet_lines(
    snapshot: &TowerSnapshot,
    width: usize,
    theme: &ThemePalette,
) -> Vec<Line<'static>> {
    if snapshot.rows.is_empty() {
        return vec![Line::from(Span::styled(
            "   (empty folder)",
            Style::default().fg(theme.muted),
        ))];
    }
    let cols = ColumnLayout::for_width(width.max(20));
    let mut lines = Vec::with_capacity(snapshot.rows.len() + 3);
    lines.push(format_summary_line(snapshot, None, None, width.max(20), theme));
    lines.push(format_column_header_line(&cols, width.max(20), theme));
    for row in &snapshot.rows {
        lines.push(format_tower_row_line(row, &cols, false, width.max(20), theme));
    }
    lines
}

#[allow(clippy::too_many_arguments)]
pub fn render_control_tower_pane(
    f: &mut Frame,
    area: Rect,
    state: &AppState,
    theme: &ThemePalette,
    tower: &ControlTowerState,
    borders: Borders,
    pane_focused: bool,
    slot_badge: Option<&str>,
    home_dir: Option<&str>,
) -> TowerPaneRenderResult {
    let snapshot = state.build_current_tower_snapshot(&tower.scope, tower.filter);
    let scope_label = match &tower.scope {
        TowerScope::Workspace => "Workspace".to_string(),
        TowerScope::Group(gid) => {
            let raw = state
                .thread_store
                .threads
                .iter()
                .find(|t| t.id == *gid)
                .map(|t| t.title.as_str())
                .unwrap_or("Group");
            format!("Group: {}", state.display_title_for_with_home(gid, raw, home_dir))
        }
    };
    render_control_tower_with_snapshot(
        f,
        area,
        &snapshot,
        &TowerViewInput {
            scope_label: &scope_label,
            filter: tower.filter,
            selected_row: tower.selected_row,
            armed_protected_approval: tower.armed_protected_approval.as_ref(),
            scroll_y: tower.scroll_y,
            ensure_selected_visible: tower.ensure_selected_visible,
            borders,
            pane_focused,
            slot_badge,
        },
        theme,
    )
}

pub(crate) fn render_control_tower_with_snapshot(
    f: &mut Frame,
    area: Rect,
    snapshot: &TowerSnapshot,
    input: &TowerViewInput<'_>,
    theme: &ThemePalette,
) -> TowerPaneRenderResult {
    if area.width == 0 || area.height == 0 {
        return TowerPaneRenderResult {
            scroll_y: 0,
            max_scroll: 0,
            inner_rect: None,
            hit_map: Vec::new(),
        };
    }

    let (title, right_badge) = format_header_title(
        input.scope_label,
        input.filter,
        input.slot_badge,
        area.width.saturating_sub(2) as usize,
        theme,
    );
    let mut block = rounded_block_styled(
        theme,
        input.borders,
        themed_border_style(theme, input.pane_focused),
    )
    .title(title);
    if let Some(badge) = right_badge {
        block = block.title_top(badge.right_aligned());
    }

    let inner = block.inner(area);
    if inner.width == 0 || inner.height == 0 {
        f.render_widget(block, area);
        return TowerPaneRenderResult {
            scroll_y: 0,
            max_scroll: 0,
            inner_rect: None,
            hit_map: Vec::new(),
        };
    }

    let selected_idx = (!snapshot.rows.is_empty())
        .then(|| input.selected_row.min(snapshot.rows.len() - 1));
    let selected_row = selected_idx.and_then(|idx| snapshot.rows.get(idx));
    let has_pending_perm = selected_row.is_some_and(|r| r.pending_permission.is_some());

    let show_summary = inner.height >= 4;
    let show_col_header = inner.height >= 6;
    let bottom_h: u16 = if inner.height >= 5 {
        if has_pending_perm && inner.height >= 6 {
            2
        } else {
            1
        }
    } else {
        0
    };
    let top_h: u16 = u16::from(show_summary) + u16::from(show_col_header);

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(top_h),
            Constraint::Min(1),
            Constraint::Length(bottom_h),
        ])
        .split(inner);
    let top_area = chunks[0];
    let table_area = chunks[1];
    let bottom_area = chunks[2];

    let viewport_h = table_area.height as usize;
    let max_scroll = snapshot.rows.len().saturating_sub(viewport_h);
    let mut scroll_y = input.scroll_y.min(max_scroll);
    if input.ensure_selected_visible && viewport_h > 0 {
        if let Some(sel) = selected_idx {
            if sel >= scroll_y.saturating_add(viewport_h) {
                scroll_y = sel.saturating_add(1).saturating_sub(viewport_h);
            }
            if sel < scroll_y {
                scroll_y = sel;
            }
            scroll_y = scroll_y.min(max_scroll);
        }
    }

    if area.width >= 30 && area.height >= 4 {
        let footer_text = if max_scroll > 0 {
            format!(" scroll {}/{} · Esc back ", scroll_y, max_scroll)
        } else {
            " Esc back ".to_string()
        };
        block = block.title_bottom(
            Line::from(Span::styled(footer_text, Style::default().fg(theme.muted)))
                .right_aligned(),
        );
    }
    f.render_widget(block, area);

    let width = inner.width as usize;
    let cols = ColumnLayout::for_width(width);

    if top_area.height > 0 {
        let mut top_lines = Vec::with_capacity(2);
        if show_summary {
            top_lines.push(format_summary_line(
                snapshot,
                Some(input.scope_label),
                Some(input.filter),
                width,
                theme,
            ));
        }
        if show_col_header {
            top_lines.push(format_column_header_line(&cols, width, theme));
        }
        f.render_widget(Paragraph::new(top_lines), top_area);
    }

    let mut hit_map = Vec::new();
    if snapshot.rows.is_empty() {
        let empty_msg = match input.filter {
            TowerFilter::All => "  No threads in current scope.",
            TowerFilter::Attention => "  No threads require attention.",
            TowerFilter::Active => "  No active threads running.",
        };
        f.render_widget(
            Paragraph::new(vec![
                Line::raw(""),
                Line::from(Span::styled(empty_msg, Style::default().fg(theme.muted))),
            ]),
            table_area,
        );
    } else {
        let start = scroll_y.min(snapshot.rows.len());
        let end = start.saturating_add(viewport_h).min(snapshot.rows.len());
        let mut table_lines = Vec::with_capacity(end.saturating_sub(start));
        for (offset, row) in snapshot.rows[start..end].iter().enumerate() {
            let abs_idx = start + offset;
            let is_selected = selected_idx == Some(abs_idx);
            table_lines.push(format_tower_row_line(row, &cols, is_selected, width, theme));
            hit_map.push(TowerHitRow {
                screen_y: table_area.y + offset as u16,
                thread_id: row.thread_id.clone(),
            });
        }
        f.render_widget(Paragraph::new(table_lines), table_area);
    }

    if bottom_area.height > 0 {
        render_bottom_strip(
            f,
            bottom_area,
            selected_row,
            input.armed_protected_approval,
            theme,
        );
    }

    TowerPaneRenderResult {
        scroll_y,
        max_scroll,
        inner_rect: Some(inner),
        hit_map,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tower_rows::TowerPendingPermissionPreview;
    use crate::theme::ThemePreset;
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    fn sample_row(id: &str, title: &str, tone: TowerPhaseTone, phase_label: &str) -> TowerRow {
        TowerRow {
            thread_id: id.to_string(),
            title: title.to_string(),
            branch: Some("feat/tower".to_string()),
            provider: Some("claude".to_string()),
            model: Some("sonnet".to_string()),
            is_terminal: false,
            profile_badge: None,
            profile_badge_tone: None,
            profile_prompt_on_enter: false,
            urgency_rank: 2,
            phase_label: phase_label.to_string(),
            phase_tone: tone,
            active_subagents: 0,
            queued_turns: 0,
            queue_paused: false,
            diff_added: 0,
            diff_deleted: 0,
            diff_dirty: 0,
            billed_tokens: 0,
            context_used: None,
            context_window: None,
            pending_permission: None,
            is_pinned: false,
            is_active: false,
            has_unread: false,
        }
    }

    fn render_buffer_text(width: u16, height: u16, snapshot: &TowerSnapshot, input: &TowerViewInput<'_>) -> (String, TowerPaneRenderResult) {
        let theme = ThemePalette::from_preset(ThemePreset::TokyoNight);
        let mut term = Terminal::new(TestBackend::new(width, height)).unwrap();
        let mut result = TowerPaneRenderResult {
            scroll_y: 0,
            max_scroll: 0,
            inner_rect: None,
            hit_map: Vec::new(),
        };
        term.draw(|f| {
            result = render_control_tower_with_snapshot(f, f.area(), snapshot, input, &theme);
        })
        .unwrap();
        let buf = term.backend().buffer();
        let mut out = String::new();
        for y in 0..buf.area.height {
            for x in 0..buf.area.width {
                out.push_str(buf[(x, y)].symbol());
            }
            out.push('\n');
        }
        (out, result)
    }

    #[test]
    fn renders_summary_columns_and_bottom_preview_strip_for_permission() {
        let mut r1 = sample_row("t1", "Deploy Check", TowerPhaseTone::Attention, "⚠ approve: bash");
        r1.profile_badge = Some("PROD-RW".to_string());
        r1.profile_badge_tone = Some("error".to_string());
        r1.profile_prompt_on_enter = true;
        r1.active_subagents = 2;
        r1.diff_added = 14;
        r1.diff_deleted = 3;
        r1.billed_tokens = 11_800;
        r1.pending_permission = Some(TowerPendingPermissionPreview {
            request_id: "req-1".to_string(),
            tool_name: Some("bash".to_string()),
            command_preview: "kubectl\napply\t-f deploy.yaml".to_string(),
            option_count: 3,
        });
        let r2 = sample_row("t2", "日本語ブランチ", TowerPhaseTone::Idle, "idle");

        let snap = TowerSnapshot {
            rows: vec![r1, r2],
            attention_count: 1,
            active_count: 0,
            idle_count: 1,
            subagent_count: 2,
            queued_count: 0,
            total_threads: 2,
        };
        let input = TowerViewInput {
            scope_label: "Workspace",
            filter: TowerFilter::All,
            selected_row: 0,
            armed_protected_approval: None,
            scroll_y: 0,
            ensure_selected_visible: true,
            borders: Borders::ALL,
            pane_focused: true,
            slot_badge: None,
        };

        let (out, res) = render_buffer_text(112, 14, &snap, &input);
        assert!(out.contains("TOWER · LIVE"), "{out}");
        assert!(out.contains("⚠ 1 attention"), "{out}");
        assert!(out.contains("+14 -3"), "{out}");
        assert!(out.contains("11.8k"), "{out}");
        assert!(out.contains("[PROD-RW]"), "{out}");
        assert!(out.contains("kubectl apply -f deploy.yaml"), "{out}");
        assert!(out.contains("y allow once · a allow session · n deny · Enter jump"), "{out}");
        assert!(!out.contains('\u{2716}'));
        assert_eq!(res.hit_map.len(), 2);
        assert_eq!(res.hit_map[0].thread_id, "t1");
        assert_eq!(res.hit_map[1].thread_id, "t2");
        assert_eq!(res.hit_map[1].screen_y, res.hit_map[0].screen_y + 1);

        let armed = ArmedProtectedApproval {
            request_id: "req-1".to_string(),
            thread_id: "t1".to_string(),
            mode: TowerPermissionMode::AllowSession,
            profile_badge: Some("PROD-RW".to_string()),
            tool_name: Some("bash".to_string()),
        };
        let armed_input = TowerViewInput {
            armed_protected_approval: Some(&armed),
            ..input
        };
        let (armed_out, _) = render_buffer_text(112, 14, &snap, &armed_input);
        assert!(
            armed_out.contains("Confirm [PROD-RW] allow_session on bash? Press same key again to execute · Esc cancel"),
            "{armed_out}"
        );
    }

    #[test]
    fn clamps_scroll_to_keep_selected_row_visible_and_renders_narrow_widths_safely() {
        let rows: Vec<TowerRow> = (0..10)
            .map(|i| sample_row(&format!("t-{i}"), &format!("日本語スレッド-{i}"), TowerPhaseTone::Active, "thinking"))
            .collect();
        let snap = TowerSnapshot {
            rows,
            attention_count: 0,
            active_count: 10,
            idle_count: 0,
            subagent_count: 0,
            queued_count: 0,
            total_threads: 10,
        };
        let input = TowerViewInput {
            scope_label: "Workspace",
            filter: TowerFilter::Active,
            selected_row: 8,
            armed_protected_approval: None,
            scroll_y: 0,
            ensure_selected_visible: true,
            borders: Borders::ALL,
            pane_focused: true,
            slot_badge: Some("Stage"),
        };

        let (out, res) = render_buffer_text(42, 10, &snap, &input);
        assert!(res.scroll_y > 0, "expected scroll_y to track row 8, got {}", res.scroll_y);
        assert!(res.hit_map.iter().any(|h| h.thread_id == "t-8"), "{:?}", res.hit_map);
        assert!(out.contains("日本語"), "{out}");
        assert!(!out.contains('\u{2716}'));
    }

    #[test]
    fn render_group_fleet_lines_formats_empty_and_populated_snapshots() {
        let theme = ThemePalette::from_preset(ThemePreset::TokyoNight);
        let empty = render_group_fleet_lines(&TowerSnapshot::default(), 80, &theme);
        assert_eq!(empty.len(), 1);

        let mut row = sample_row("a1", "Sub-agent Worker", TowerPhaseTone::Active, "tool: read");
        row.diff_added = 5;
        row.diff_deleted = 1;
        row.billed_tokens = 2_400;
        let snap = TowerSnapshot {
            rows: vec![row],
            attention_count: 0,
            active_count: 1,
            idle_count: 0,
            subagent_count: 0,
            queued_count: 0,
            total_threads: 1,
        };
        let lines = render_group_fleet_lines(&snap, 90, &theme);
        assert_eq!(lines.len(), 3);
        let plain: String = lines[2].spans.iter().map(|s| s.content.as_ref()).collect();
        assert!(plain.contains("Sub-agent Worker"), "{plain}");
        assert!(plain.contains("+5 -1"), "{plain}");
        assert!(plain.contains("2.4k"), "{plain}");
    }
}
