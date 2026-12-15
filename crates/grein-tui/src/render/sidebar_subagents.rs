use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use crate::app::AppState;
use crate::engine_port::SubagentStatus;
use crate::theme::ThemePalette;

use super::chrome::display_width;
use super::layout::theme_text_style;
use super::sidebar::fit_row_spans_to_width;

pub(super) struct SubagentRowParams<'a> {
    pub parent_thread_id: &'a str,
    pub subagent_id: &'a str,
    pub role: &'a str,
    pub agent_type: &'a str,
    pub model: Option<&'a str>,
    pub activity: Option<&'a str>,
    pub status: SubagentStatus,
    pub prefix: &'a str,
    pub is_selected: bool,
    pub max_width: Option<usize>,
}

fn subagent_status_style(
    status: SubagentStatus,
    theme: &ThemePalette,
) -> (&'static str, ratatui::style::Color) {
    match status {
        SubagentStatus::Running => ("●", theme.accent),
        SubagentStatus::Completed => ("✓", theme.success),
        SubagentStatus::Failed => ("✗", theme.error),
    }
}

fn subagent_display_role<'a>(role: &'a str, agent_type: &'a str) -> &'a str {
    let trimmed_role = role.trim();
    if !trimmed_role.is_empty() {
        trimmed_role
    } else {
        let trimmed_type = agent_type.trim();
        if !trimmed_type.is_empty() {
            trimmed_type
        } else {
            "subagent"
        }
    }
}

pub(super) fn render_subagent_row(
    params: &SubagentRowParams<'_>,
    theme: &ThemePalette,
    state: &AppState,
) -> Line<'static> {
    let is_inspected = state
        .interaction
        .inspected_subagent
        .as_ref()
        .is_some_and(|(p, s)| p == params.parent_thread_id && s == params.subagent_id);
    let (status_glyph, status_color) = subagent_status_style(params.status, theme);
    let role_text = subagent_display_role(params.role, params.agent_type);
    let model_text = params.model.map(str::trim).filter(|s| !s.is_empty());
    let activity_text = params.activity.map(str::trim).filter(|s| !s.is_empty());

    let (head, role_style, muted_style) = if params.is_selected {
        let bg = theme.selection_bg;
        let sel_muted = Style::default().fg(theme.muted).bg(bg);
        let sel_role = Style::default()
            .fg(theme.selection_fg)
            .bg(bg)
            .add_modifier(Modifier::BOLD);
        let diamond_color = if params.status == SubagentStatus::Running || is_inspected {
            theme.accent
        } else {
            theme.muted
        };
        let head = vec![
            Span::styled("▌", Style::default().fg(theme.selection_bar).bg(bg)),
            Span::styled(params.prefix.to_string(), sel_muted),
            Span::styled("◈ ", Style::default().fg(diamond_color).bg(bg)),
            Span::styled(
                format!("{status_glyph} "),
                Style::default().fg(status_color).bg(bg),
            ),
        ];
        (head, sel_role, sel_muted)
    } else {
        let muted = Style::default().fg(theme.muted);
        let role_style = if is_inspected {
            Style::default()
                .fg(theme.user_accent)
                .add_modifier(Modifier::BOLD)
        } else if params.status == SubagentStatus::Running {
            theme_text_style(theme).add_modifier(Modifier::BOLD)
        } else {
            theme_text_style(theme)
        };
        let diamond_color = if params.status == SubagentStatus::Running || is_inspected {
            theme.accent
        } else {
            theme.muted
        };
        let head = vec![
            Span::raw(" "),
            Span::styled(params.prefix.to_string(), muted),
            Span::styled("◈ ", Style::default().fg(diamond_color)),
            Span::styled(format!("{status_glyph} "), Style::default().fg(status_color)),
        ];
        (head, role_style, muted)
    };

    let mut label = vec![Span::styled(role_text.to_string(), role_style)];
    if let Some(m) = model_text {
        label.push(Span::styled(format!(" · {m}"), muted_style));
    }
    if let Some(act) = activity_text {
        label.push(Span::styled(format!(" · {act}"), muted_style));
    }

    fit_row_spans_to_width(head, label, Vec::new(), params.max_width)
}

pub(super) fn push_subagent_row(
    lines: &mut Vec<Line<'static>>,
    selected_line_idx: &mut Option<usize>,
    selected_full_line: &mut Option<Line<'static>>,
    params: SubagentRowParams<'_>,
    theme: &ThemePalette,
    state: &AppState,
) {
    if params.is_selected {
        *selected_line_idx = Some(lines.len());
        if state.ui_prefs.sidebar_layout.overflow {
            let full_params = SubagentRowParams {
                max_width: None,
                ..params
            };
            *selected_full_line = Some(render_subagent_row(&full_params, theme, state));
        }
    }
    lines.push(render_subagent_row(&params, theme, state));
}

pub(super) fn subagent_group_label(
    parent_thread_id: &str,
    hidden_count: usize,
    is_older_overflow: bool,
    state: &AppState,
) -> (&'static str, String) {
    let arrow = if state
        .interaction
        .expanded_subagent_groups
        .contains(parent_thread_id)
    {
        "▾"
    } else {
        "▸"
    };
    let text = if is_older_overflow {
        format!("+{hidden_count} older")
    } else {
        format!("{hidden_count} completed")
    };
    (arrow, text)
}

pub(super) struct SubagentGroupRowParams<'a> {
    pub parent_thread_id: &'a str,
    pub hidden_count: usize,
    pub is_older_overflow: bool,
    pub prefix: &'a str,
    pub is_selected: bool,
    pub max_width: Option<usize>,
}

pub(super) fn render_subagent_group_row(
    params: &SubagentGroupRowParams<'_>,
    theme: &ThemePalette,
    state: &AppState,
) -> Line<'static> {
    let (arrow, text) = subagent_group_label(
        params.parent_thread_id,
        params.hidden_count,
        params.is_older_overflow,
        state,
    );

    let (head, label_style) = if params.is_selected {
        let bg = theme.selection_bg;
        let sel_muted = Style::default().fg(theme.muted).bg(bg);
        let sel_label = Style::default()
            .fg(theme.selection_fg)
            .bg(bg)
            .add_modifier(Modifier::BOLD);
        let head = vec![
            Span::styled("▌", Style::default().fg(theme.selection_bar).bg(bg)),
            Span::styled(params.prefix.to_string(), sel_muted),
            Span::styled(
                format!("{arrow} "),
                Style::default()
                    .fg(theme.accent)
                    .bg(bg)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled("◈ ", Style::default().fg(theme.accent).bg(bg)),
        ];
        (head, sel_label)
    } else {
        let muted = Style::default().fg(theme.muted);
        let head = vec![
            Span::raw(" "),
            Span::styled(params.prefix.to_string(), muted),
            Span::styled(format!("{arrow} "), Style::default().fg(theme.accent)),
            Span::styled("◈ ", muted),
        ];
        (head, muted)
    };

    fit_row_spans_to_width(
        head,
        vec![Span::styled(text, label_style)],
        Vec::new(),
        params.max_width,
    )
}

pub(super) fn push_subagent_group_row(
    lines: &mut Vec<Line<'static>>,
    selected_line_idx: &mut Option<usize>,
    selected_full_line: &mut Option<Line<'static>>,
    params: SubagentGroupRowParams<'_>,
    theme: &ThemePalette,
    state: &AppState,
) {
    if params.is_selected {
        *selected_line_idx = Some(lines.len());
        if state.ui_prefs.sidebar_layout.overflow {
            let full_params = SubagentGroupRowParams {
                max_width: None,
                ..params
            };
            *selected_full_line = Some(render_subagent_group_row(&full_params, theme, state));
        }
    }
    lines.push(render_subagent_group_row(&params, theme, state));
}

pub(super) fn subagent_row_width(
    prefix: &str,
    role: &str,
    agent_type: &str,
    model: Option<&str>,
    activity: Option<&str>,
) -> usize {
    let prefix_w = display_width(prefix);
    let role_w = display_width(subagent_display_role(role, agent_type));
    let model_w = model
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map_or(0, |m| 3 + display_width(m));
    let activity_w = activity
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map_or(0, |a| 3 + display_width(a).min(24));
    1 + prefix_w + 4 + role_w + model_w + activity_w + 2
}

pub(super) fn subagent_group_row_width(
    prefix: &str,
    parent_thread_id: &str,
    hidden_count: usize,
    is_older_overflow: bool,
    state: &AppState,
) -> usize {
    let (arrow, text) = subagent_group_label(
        parent_thread_id,
        hidden_count,
        is_older_overflow,
        state,
    );
    1 + display_width(prefix) + display_width(arrow) + 3 + display_width(&text) + 2
}
