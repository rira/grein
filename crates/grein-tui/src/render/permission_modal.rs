use std::borrow::Cow;

use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph};
use ratatui::Frame;

use super::layout::{centered_popup_rect, rounded_popup_block, theme_text_style};

use crate::app::{AppState, PendingPermission};
use crate::theme::ThemePalette;

const FOOTER_HINTS: &str = "[y] Allow once · [a] Always · [t] Thread · [n] Deny · [Esc] Defer";

fn humanize_permission_kind(kind: &str) -> Cow<'_, str> {
    let trimmed = kind.trim();
    match trimmed.to_ascii_lowercase().as_str() {
        "allow_once" => Cow::Borrowed("Allow once"),
        "allow_always" => Cow::Borrowed("Allow always"),
        "allow_thread" => Cow::Borrowed("Allow in thread"),
        "allow_session" => Cow::Borrowed("Allow in session"),
        "reject_once" => Cow::Borrowed("Deny once"),
        "reject_always" => Cow::Borrowed("Deny always"),
        "deny" => Cow::Borrowed("Deny"),
        _ => Cow::Borrowed(trimmed),
    }
}

fn build_context_header_line(
    perm: &PendingPermission,
    state: &AppState,
    theme: &ThemePalette,
) -> Option<Line<'static>> {
    let stored = state.modals.permission_meta(&perm.request_id);
    let tid = perm
        .thread_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let thread_title = stored
        .and_then(|m| m.thread_title.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| {
            tid.filter(|id| {
                state.thread_store.threads.iter().any(|t| t.id == *id)
                    || state.thread_store.thread_meta.contains_key(*id)
            })
            .map(|id| state.display_title_for(id, id))
        });
    let profile_name = stored
        .and_then(|m| m.profile_name.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| {
            tid.and_then(|id| state.thread_store.thread_meta.get(id))
                .and_then(|m| m.profile_id.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        });
    let branch_name = stored
        .and_then(|m| m.branch_name.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| {
            tid.and_then(|id| state.thread_store.thread_meta.get(id))
                .and_then(|m| m.git_branch.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        });

    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut push_part = |label: &'static str, value: String| {
        if !spans.is_empty() {
            spans.push(Span::styled(" · ", Style::default().fg(theme.muted)));
        }
        spans.push(Span::styled(label, Style::default().fg(theme.muted)));
        spans.push(Span::styled(value, theme_text_style(theme)));
    };
    if let Some(title) = thread_title {
        push_part("Thread: ", title);
    }
    if let Some(profile) = profile_name {
        push_part("Profile: ", profile);
    }
    if let Some(branch) = branch_name {
        push_part("Branch: ", branch);
    }
    (!spans.is_empty()).then(|| Line::from(spans))
}

fn strip_duplicate_tool_prefix<'a>(description: &'a str, tool: &str) -> &'a str {
    let trimmed = description.trim_start();
    if tool.is_empty() || trimmed.len() < tool.len() || !trimmed.is_char_boundary(tool.len()) {
        return description;
    }
    let (head, after) = trimmed.split_at(tool.len());
    if !head.eq_ignore_ascii_case(tool) {
        return description;
    }
    if after.is_empty() {
        return "";
    }
    if let Some(rest) = after.strip_prefix(':') {
        let rest = rest.trim_start_matches([' ', '\t']);
        return rest
            .strip_prefix("\r\n")
            .or_else(|| rest.strip_prefix('\n'))
            .unwrap_or(rest);
    }
    if after.starts_with([' ', '\t']) {
        return after.trim_start_matches([' ', '\t']);
    }
    if let Some(rest) = after
        .strip_prefix("\r\n")
        .or_else(|| after.strip_prefix('\n'))
    {
        return rest;
    }
    description
}

fn build_wrapped_description(
    description: &str,
    tool_name: Option<&str>,
    inner_width: usize,
    theme: &ThemePalette,
) -> Vec<Line<'static>> {
    let effective = match tool_name {
        Some(tool) => strip_duplicate_tool_prefix(description, tool),
        None => description,
    };
    if effective.trim().is_empty() {
        return if tool_name.is_some() {
            Vec::new()
        } else {
            vec![Line::raw("")]
        };
    }
    let desc_lines: Vec<Line<'static>> = effective
        .lines()
        .map(|line| Line::from(Span::styled(line.to_string(), theme_text_style(theme))))
        .collect();
    if desc_lines.is_empty() {
        return Vec::new();
    }
    crate::markdown::wrap_styled_lines_plain_with_meta(desc_lines, inner_width).0
}

fn build_visible_option_lines(
    perm: &PendingPermission,
    opts_h: usize,
    theme: &ThemePalette,
) -> Vec<Line<'static>> {
    if opts_h == 0 || perm.options.is_empty() {
        return Vec::new();
    }
    let selected = perm.selected_idx.min(perm.options.len() - 1);
    let start = if selected >= opts_h {
        (selected + 1 - opts_h).min(perm.options.len() - opts_h)
    } else {
        0
    };
    let end = (start + opts_h).min(perm.options.len());
    perm.options[start..end]
        .iter()
        .enumerate()
        .map(|(rel_idx, opt)| {
            let idx = start + rel_idx;
            let num = idx + 1;
            let is_selected = idx == selected;
            let label = if opt.name.trim().is_empty() {
                opt.option_id.as_str()
            } else {
                opt.name.as_str()
            };
            let kind_suffix = if opt.kind.trim().is_empty() {
                String::new()
            } else {
                let human = humanize_permission_kind(&opt.kind);
                if label.eq_ignore_ascii_case(&human) {
                    String::new()
                } else {
                    format!(" ({human})")
                }
            };
            if is_selected {
                let bg = theme.selection_bg;
                Line::from(vec![
                    Span::styled("▌ ", Style::default().fg(theme.selection_bar).bg(bg)),
                    Span::styled(
                        format!("{num}. {label}"),
                        Style::default()
                            .fg(theme.selection_fg)
                            .bg(bg)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(kind_suffix, Style::default().fg(theme.muted).bg(bg)),
                ])
            } else {
                Line::from(vec![
                    Span::raw("  "),
                    Span::styled(format!("{num}. {label}"), theme_text_style(theme)),
                    Span::styled(kind_suffix, Style::default().fg(theme.muted)),
                ])
            }
        })
        .collect()
}

fn scroll_indicator(
    scroll_y: u16,
    desc_h: usize,
    total_rows: usize,
    max_scroll: u16,
    inner_width: usize,
) -> Option<String> {
    if max_scroll == 0 {
        return None;
    }
    let range = if desc_h == 0 {
        format!("0/{total_rows}")
    } else {
        let first = (scroll_y as usize).saturating_add(1).min(total_rows);
        let last = (scroll_y as usize).saturating_add(desc_h).min(total_rows);
        format!("{first}-{last}/{total_rows}")
    };
    [
        format!(" {range} · PgUp/PgDn/wheel "),
        format!(" {range} · PgUp/Dn "),
        format!(" {range} "),
    ]
    .into_iter()
    .find(|candidate| candidate.chars().count() <= inner_width)
}

pub(super) fn render_permission_modal(
    f: &mut Frame,
    area: Rect,
    perm: &PendingPermission,
    state: &AppState,
    queued_after_active: usize,
    scroll_offset: u16,
    theme: &ThemePalette,
) -> (u16, u16) {
    if area.width == 0 || area.height == 0 {
        return (0, 0);
    }

    let popup_width = area.width.saturating_sub(6).clamp(24, 80).min(area.width);
    let inner_width = popup_width.saturating_sub(2).max(1) as usize;
    let max_popup_height = area.height.saturating_sub(4).max(7).min(area.height.max(1));

    let total = 1 + queued_after_active;
    let title = if total > 1 {
        format!(" Permission Required (1/{total}) ")
    } else {
        " Permission Required ".to_string()
    };

    let tool_name = perm
        .tool_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let mut header_lines: Vec<Line<'static>> = Vec::new();
    if let Some(ctx_line) = build_context_header_line(perm, state, theme) {
        header_lines.push(ctx_line);
    }
    if let Some(tool) = tool_name {
        header_lines.push(Line::from(vec![
            Span::styled(
                "Tool: ",
                Style::default()
                    .fg(theme.muted)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                tool.to_string(),
                Style::default()
                    .fg(theme.warning)
                    .add_modifier(Modifier::BOLD),
            ),
        ]));
    }

    let wrapped_desc = build_wrapped_description(&perm.description, tool_name, inner_width, theme);
    let footer_raw = vec![Line::from(Span::styled(
        FOOTER_HINTS,
        Style::default()
            .fg(theme.accent)
            .add_modifier(Modifier::BOLD),
    ))];
    let footer_lines =
        crate::markdown::wrap_styled_lines_plain_with_meta(footer_raw, inner_width).0;
    let footer_h = footer_lines.len().max(1);

    let header_h = header_lines.len();
    let desc_total_rows = wrapped_desc.len();
    let options_count = perm.options.len();
    let sep_opt_ideal = usize::from(options_count > 0 && (header_h > 0 || desc_total_rows > 0));
    let sep_footer_ideal = usize::from(header_h > 0 || desc_total_rows > 0 || options_count > 0);
    let ideal_inner_h =
        header_h + desc_total_rows + sep_opt_ideal + options_count + sep_footer_ideal + footer_h;

    let popup_height = ((ideal_inner_h + 2) as u16).max(5).min(max_popup_height);
    let popup_area = centered_popup_rect(area, popup_width, popup_height);

    let mut popup_block = rounded_popup_block(theme, title, theme.warning);

    let inner = popup_block.inner(popup_area);
    if inner.width == 0 || inner.height == 0 {
        f.render_widget(Clear, popup_area);
        f.render_widget(popup_block, popup_area);
        return (0, 0);
    }

    let avail = inner.height as usize;
    let actual_footer_h = footer_h.min(avail);
    let mut rem = avail - actual_footer_h;

    let actual_header_h = if header_h > 0 && (options_count == 0 || rem > header_h) {
        header_h.min(rem)
    } else if header_h > 0 && rem > 1 {
        1
    } else {
        0
    };
    rem -= actual_header_h;

    let opts_h = options_count.min(rem);
    rem -= opts_h;

    let want_sep_opt = opts_h > 0 && (actual_header_h > 0 || desc_total_rows > 0);
    let want_sep_footer = actual_header_h > 0 || opts_h > 0 || desc_total_rows > 0;
    let mut sep_footer_h = 0usize;
    if desc_total_rows > 0 {
        if rem > 1 && want_sep_opt {
            rem -= 1;
        }
        if rem > 1 && want_sep_footer {
            sep_footer_h = 1;
            rem -= 1;
        }
    } else {
        if rem > 0 && want_sep_opt {
            rem -= 1;
        }
        if rem > 0 && want_sep_footer {
            sep_footer_h = 1;
            rem -= 1;
        }
    }
    let desc_h = desc_total_rows.min(rem);

    let max_scroll = desc_total_rows
        .saturating_sub(desc_h)
        .min(u16::MAX as usize) as u16;
    let scroll_y = scroll_offset.min(max_scroll);

    if let Some(indicator) =
        scroll_indicator(scroll_y, desc_h, desc_total_rows, max_scroll, inner_width)
    {
        popup_block = popup_block.title_bottom(
            Line::from(Span::styled(indicator, Style::default().fg(theme.muted))).right_aligned(),
        );
    }

    f.render_widget(Clear, popup_area);
    f.render_widget(popup_block, popup_area);

    if actual_header_h > 0 {
        let visible_headers: Vec<Line<'static>> =
            header_lines.into_iter().take(actual_header_h).collect();
        f.render_widget(
            Paragraph::new(visible_headers),
            Rect::new(inner.x, inner.y, inner.width, actual_header_h as u16),
        );
    }

    if desc_h > 0 {
        let desc_y = inner.y + actual_header_h as u16;
        f.render_widget(
            Paragraph::new(wrapped_desc).scroll((scroll_y, 0)),
            Rect::new(inner.x, desc_y, inner.width, desc_h as u16),
        );
    }

    let footer_y = inner.y + inner.height - actual_footer_h as u16;
    if opts_h > 0 {
        let opts_y = footer_y - sep_footer_h as u16 - opts_h as u16;
        let option_lines = build_visible_option_lines(perm, opts_h, theme);
        f.render_widget(
            Paragraph::new(option_lines),
            Rect::new(inner.x, opts_y, inner.width, opts_h as u16),
        );
    }

    if actual_footer_h > 0 {
        f.render_widget(
            Paragraph::new(footer_lines),
            Rect::new(inner.x, footer_y, inner.width, actual_footer_h as u16),
        );
    }

    (scroll_y, max_scroll)
}
