use crate::app::{AppState, PendingProfileEnterConfirm, ProfilePickerModal, ThreadItem};
use crate::theme::ThemePalette;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Paragraph, Wrap};
use ratatui::Frame;

use super::layout::rounded_block;

pub(crate) fn badge_tone_color(tone: Option<&str>, theme: &ThemePalette) -> Color {
    match tone.map(str::trim).unwrap_or("info").to_ascii_lowercase().as_str() {
        "error" => theme.error,
        "warning" => theme.warning,
        "accent" => theme.user_accent,
        _ => theme.accent,
    }
}

pub(super) fn format_root_profile_badge(
    state: &AppState,
    thread: &ThreadItem,
) -> Option<(String, Color)> {
    if !state.is_depth_zero_thread(&thread.id) || !state.has_named_profiles() {
        return None;
    }
    let profile = state.effective_thread_profile(&thread.id);
    if profile == "default" {
        return None;
    }
    let (badge, tone, _) = state.profile_display_meta(&thread.id, &profile);
    Some((
        format!("[{badge}]"),
        badge_tone_color(tone.as_deref(), &state.theme_palette),
    ))
}

pub(super) fn status_bar_profile_badge(
    state: &AppState,
    theme: &ThemePalette,
) -> Option<(String, Color)> {
    if !state.has_named_profiles() {
        return None;
    }
    let active_id = state.active_thread_id();
    let profile = state.effective_thread_profile(active_id);
    if profile == "default" {
        return None;
    }
    let (badge, tone, _) = state.profile_display_meta(active_id, &profile);
    Some((format!(" {badge} "), badge_tone_color(tone.as_deref(), theme)))
}

pub(super) fn status_bar_prefix_extra_width(state: &AppState) -> u16 {
    let sandbox_w = if state.sandbox_mode || state.services.sandbox_mode {
        " SANDBOX ".chars().count() as u16 + 1
    } else {
        0
    };
    let profile_w = status_bar_profile_badge(state, &state.theme_palette)
        .map_or(0, |(pill, _)| pill.chars().count() as u16 + 1);
    sandbox_w + profile_w
}

pub(super) fn render_profile_enter_confirm_modal(
    f: &mut Frame,
    area: Rect,
    pending: &PendingProfileEnterConfirm,
    theme: &ThemePalette,
) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let badge_color = badge_tone_color(pending.badge_tone.as_deref(), theme);
    let popup_width = area.width.saturating_sub(8).clamp(32, 62).min(area.width);
    let lines = vec![
        Line::raw(""),
        Line::from(vec![
            Span::styled(
                "Enter ",
                Style::default()
                    .fg(theme.text)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!("[{}]", pending.badge),
                Style::default()
                    .fg(badge_color)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                "?",
                Style::default()
                    .fg(theme.text)
                    .add_modifier(Modifier::BOLD),
            ),
        ]),
        Line::from(Span::styled(
            format!(
                "Profile '{}' requires confirmation before entering.",
                pending.target_profile
            ),
            Style::default().fg(theme.muted),
        )),
        Line::raw(""),
        Line::from(Span::styled(
            "[y] Enter · [n] Cancel",
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
        )),
    ];
    let popup_height = (lines.len() as u16 + 3).max(8).min(area.height.max(1));
    let popup_x = area.x + area.width.saturating_sub(popup_width) / 2;
    let popup_y = area.y + area.height.saturating_sub(popup_height) / 2;
    let popup_area = Rect::new(popup_x, popup_y, popup_width, popup_height);

    f.render_widget(Clear, popup_area);
    let mut block = Block::default()
        .title(" Confirm Profile Switch ")
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(
            Style::default()
                .fg(badge_color)
                .add_modifier(Modifier::BOLD),
        );
    if theme.panel_bg != Color::Reset {
        block = block.style(Style::default().bg(theme.panel_bg).fg(theme.text));
    }
    f.render_widget(
        Paragraph::new(lines).block(block).wrap(Wrap { trim: false }),
        popup_area,
    );
}

pub(super) fn render_profile_picker_modal(
    f: &mut Frame,
    area: Rect,
    picker: &ProfilePickerModal,
    state: &AppState,
) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let theme = &state.theme_palette;
    let profiles = &picker.profiles;
    let selected_idx = picker.selected_idx.min(profiles.len().saturating_sub(1));
    let selected_profile = profiles.get(selected_idx);
    let show_desc = selected_profile
        .and_then(|p| p.description.as_deref())
        .map(str::trim)
        .is_some_and(|d| !d.is_empty());

    let popup_width = area.width.saturating_sub(6).clamp(38, 78).min(area.width);
    let item_rows = profiles.len().max(1);
    let content_rows = 1 + item_rows + usize::from(show_desc) + 1;
    let popup_height = (content_rows as u16 + 2)
        .min(area.height.saturating_sub(2).max(7))
        .min(area.height.max(1));
    let popup_x = area.x + area.width.saturating_sub(popup_width) / 2;
    let popup_y = area.y + area.height.saturating_sub(popup_height) / 2;
    let popup_area = Rect::new(popup_x, popup_y, popup_width, popup_height);

    f.render_widget(Clear, popup_area);
    let block = rounded_block(theme, true).title(" Select Profile ");
    let inner = block.inner(popup_area);
    f.render_widget(block, popup_area);

    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let active_prof = state.effective_thread_profile(&state.active_thread_id);
    let header = Line::from(vec![
        Span::styled(" Active: ", Style::default().fg(theme.muted)),
        Span::styled(
            active_prof.clone(),
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(" · Default: ", Style::default().fg(theme.muted)),
        Span::styled(picker.default_profile.clone(), Style::default().fg(theme.text)),
    ]);

    let lines: Vec<Line<'static>> = if profiles.is_empty() {
        vec![Line::from(Span::styled(
            "  No profiles configured",
            Style::default().fg(theme.muted),
        ))]
    } else {
        profiles
            .iter()
            .enumerate()
            .map(|(idx, prof)| {
                let is_selected = idx == selected_idx;
                let is_active = prof.name.eq_ignore_ascii_case(&active_prof);
                let is_default =
                    prof.is_default || prof.name.eq_ignore_ascii_case(&picker.default_profile);
                let suffix = match (is_active, is_default) {
                    (true, true) => " (active, default)",
                    (true, false) => " (active)",
                    (false, true) => " (default)",
                    (false, false) => "",
                };
                let badge_raw = prof
                    .badge
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .unwrap_or_else(|| prof.name.to_ascii_uppercase());
                let badge_label = format!("[{badge_raw}] ");
                let badge_color = badge_tone_color(Some(prof.badge_tone.as_str()), theme);
                let backend = if prof.backend.trim().is_empty() {
                    "host"
                } else {
                    prof.backend.as_str()
                };
                let guard = if prof.prompt_on_enter { " · guard" } else { "" };
                let open_tag = if state.find_existing_root_for_profile(&prof.name).is_some() {
                    " · open"
                } else {
                    ""
                };
                let right_meta = format!("{backend} · {} mcp{open_tag}{guard}", prof.mcp_count);

                let used_w = 2
                    + badge_label.chars().count()
                    + prof.name.chars().count()
                    + suffix.chars().count();
                let right_w = right_meta.chars().count() + 1;
                let gap = (inner.width as usize).saturating_sub(used_w + right_w).max(1);

                if is_selected {
                    let bg = theme.selection_bg;
                    Line::from(vec![
                        Span::styled("▌ ", Style::default().fg(theme.selection_bar).bg(bg)),
                        Span::styled(
                            badge_label,
                            Style::default()
                                .fg(badge_color)
                                .bg(bg)
                                .add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(
                            format!("{}{}", prof.name, suffix),
                            Style::default()
                                .fg(theme.selection_fg)
                                .bg(bg)
                                .add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(" ".repeat(gap), Style::default().bg(bg)),
                        Span::styled(
                            format!("{right_meta} "),
                            Style::default().fg(theme.muted).bg(bg),
                        ),
                    ])
                } else {
                    let mut spans = vec![
                        Span::raw("  "),
                        Span::styled(
                            badge_label,
                            Style::default()
                                .fg(badge_color)
                                .add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(prof.name.clone(), Style::default().fg(theme.text)),
                    ];
                    if !suffix.is_empty() {
                        spans.push(Span::styled(suffix, Style::default().fg(theme.muted)));
                    }
                    spans.push(Span::raw(" ".repeat(gap)));
                    spans.push(Span::styled(
                        format!("{right_meta} "),
                        Style::default().fg(theme.muted),
                    ));
                    Line::from(spans)
                }
            })
            .collect()
    };

    f.render_widget(
        Paragraph::new(header),
        Rect::new(inner.x, inner.y, inner.width, 1),
    );

    let footer_rows = u16::from(inner.height >= 2);
    let desc_rows = u16::from(show_desc && inner.height >= 4);
    let list_h = inner.height.saturating_sub(1 + footer_rows + desc_rows) as usize;
    if list_h > 0 {
        let scroll_y = if lines.len() <= list_h {
            0
        } else {
            let max_s = lines.len() - list_h;
            if selected_idx >= list_h {
                (selected_idx + 1 - list_h).min(max_s) as u16
            } else {
                0
            }
        };
        f.render_widget(
            Paragraph::new(lines).scroll((scroll_y, 0)),
            Rect::new(inner.x, inner.y + 1, inner.width, list_h as u16),
        );
    }

    if desc_rows == 1 {
        if let Some(desc) = selected_profile
            .and_then(|p| p.description.as_deref())
            .map(str::trim)
        {
            let desc_line = Line::from(Span::styled(
                format!(" {desc}"),
                Style::default().fg(theme.muted),
            ));
            f.render_widget(
                Paragraph::new(desc_line),
                Rect::new(inner.x, inner.y + inner.height - 2, inner.width, 1),
            );
        }
    }

    if footer_rows == 1 {
        let footer = Line::from(Span::styled(
            " ↑/↓/j/k Select · Enter Switch/New · n New root · Esc/q Close",
            Style::default().fg(theme.muted),
        ));
        f.render_widget(
            Paragraph::new(footer),
            Rect::new(inner.x, inner.y + inner.height - 1, inner.width, 1),
        );
    }
}
