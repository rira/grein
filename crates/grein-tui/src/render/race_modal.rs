use ratatui::layout::{Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph};
use ratatui::Frame;

use crate::app::{AppState, RaceLaunchModalState, RaceSlotDraft};
use crate::engine_port::AgentProviderInfo;
use crate::theme::ThemePalette;

use super::chrome::{display_width, truncate_line_spans_to_width, truncate_single_line};
use super::composer::layout_composer_visual_rows_styled;
use super::layout::{contrast_fg_for_bg, rounded_block, theme_text_style};
use super::quick_switcher_modal::centered_modal_rect;

fn provider_info_for<'a>(
    providers: &'a [AgentProviderInfo],
    provider_id: &str,
) -> Option<&'a AgentProviderInfo> {
    providers
        .iter()
        .find(|p| p.id.eq_ignore_ascii_case(provider_id))
}

fn format_slot_line(
    idx: usize,
    slot: &RaceSlotDraft,
    selected: bool,
    providers: &[AgentProviderInfo],
    width: usize,
    theme: &ThemePalette,
) -> Line<'static> {
    let info = provider_info_for(providers, &slot.provider_id);
    let provider_label = info
        .map(|p| p.display_name.as_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| {
            if slot.provider_id.trim().is_empty() {
                "default"
            } else {
                slot.provider_id.as_str()
            }
        });
    let available = info.is_none_or(|p| p.available);

    let bg = if selected {
        theme.selection_bg
    } else {
        Color::Reset
    };
    let fg = if selected {
        if theme.selection_fg != Color::Reset && theme.selection_fg != bg {
            theme.selection_fg
        } else {
            contrast_fg_for_bg(bg, theme)
        }
    } else {
        theme.text
    };
    let with_bg = |s: Style| if selected { s.bg(bg) } else { s };

    let marker = if selected {
        Span::styled(
            "▌ ",
            with_bg(
                Style::default()
                    .fg(theme.selection_bar)
                    .add_modifier(Modifier::BOLD),
            ),
        )
    } else {
        Span::raw("  ")
    };

    let slot_tag = format!("Slot #{} ", idx + 1);
    let dot = if available { "● " } else { "○ " };
    let dot_color = if available {
        theme.success
    } else {
        theme.warning
    };

    let mut meta_parts = Vec::new();
    if let Some(model) = slot
        .model_override
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        meta_parts.push(model.to_string());
    }
    if let Some(effort) = slot
        .effort_override
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        meta_parts.push(effort.to_string());
    }
    if !available {
        meta_parts.push("unavailable".to_string());
    }

    let slot_style = with_bg(
        Style::default()
            .fg(if selected { fg } else { theme.accent })
            .add_modifier(Modifier::BOLD),
    );
    let name_style = with_bg(if selected {
        Style::default().fg(fg).add_modifier(Modifier::BOLD)
    } else {
        theme_text_style(theme).add_modifier(Modifier::BOLD)
    });
    let muted_style = with_bg(Style::default().fg(if selected { fg } else { theme.muted }));

    let mut spans = vec![
        marker,
        Span::styled(slot_tag, slot_style),
        Span::styled(dot, with_bg(Style::default().fg(dot_color))),
        Span::styled(provider_label.to_string(), name_style),
    ];
    if !meta_parts.is_empty() {
        spans.push(Span::styled(
            format!(" · {}", meta_parts.join(" · ")),
            muted_style,
        ));
    }
    if selected {
        let hint = "  ◀ ▶";
        let used: usize = spans.iter().map(|s| display_width(&s.content)).sum();
        let hint_w = display_width(hint);
        if width > used + hint_w + 1 {
            spans.push(Span::styled(
                " ".repeat(width - used - hint_w),
                with_bg(Style::default()),
            ));
            spans.push(Span::styled(hint, muted_style));
        } else if width > used {
            spans.push(Span::styled(
                " ".repeat(width - used),
                with_bg(Style::default()),
            ));
        }
    }
    truncate_line_spans_to_width(Line::from(spans), width)
}

pub(super) fn render_race_launch_modal(
    f: &mut Frame,
    area: Rect,
    modal: &RaceLaunchModalState,
    state: &AppState,
    theme: &ThemePalette,
) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let popup_width = area.width.saturating_sub(6).clamp(36, 82).min(area.width);
    let slot_rows = modal.slots.len().clamp(1, 3) as u16;
    let prompt_box_h: u16 = if area.height >= 18 { 6 } else { 4 };
    let desired_h = 2 + 1 + 1 + slot_rows + 1 + prompt_box_h + 1;
    let popup_height = desired_h.min(area.height.max(1));
    let popup_area = centered_modal_rect(area, popup_width, popup_height);

    f.render_widget(Clear, popup_area);
    let block = rounded_block(theme, true).title(" ◈ Fork & Race ");
    let inner = block.inner(popup_area);
    f.render_widget(block, popup_area);

    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let width = inner.width as usize;
    let muted = Style::default().fg(theme.muted);
    let accent_bold = Style::default()
        .fg(theme.accent)
        .add_modifier(Modifier::BOLD);

    let parent_label = if modal.parent_title.trim().is_empty() {
        modal.parent_thread_id.as_str()
    } else {
        modal.parent_title.trim()
    };
    let slot_action_hint = match modal.slots.len() {
        0..=2 => "[+ Add Slot]",
        _ => "[- Remove Slot]",
    };
    let mut header_spans = vec![
        Span::styled(" Parent: ", muted),
        Span::styled(
            truncate_single_line(parent_label, width.saturating_sub(26).max(8)),
            theme_text_style(theme).add_modifier(Modifier::BOLD),
        ),
    ];
    let used_hdr: usize = header_spans.iter().map(|s| display_width(&s.content)).sum();
    let hint_w = display_width(slot_action_hint) + 1;
    if width > used_hdr + hint_w + 2 {
        header_spans.push(Span::raw(" ".repeat(width - used_hdr - hint_w)));
        header_spans.push(Span::styled(
            format!("{slot_action_hint} "),
            Style::default().fg(theme.accent_secondary),
        ));
    }
    f.render_widget(
        Paragraph::new(truncate_line_spans_to_width(
            Line::from(header_spans),
            width,
        )),
        Rect::new(inner.x, inner.y, inner.width, 1),
    );

    let footer_rows = u16::from(inner.height >= 2);
    let mut cur_y = inner.y + 1;
    let avail_bottom = inner.y + inner.height - footer_rows;

    if cur_y < avail_bottom && inner.height >= 6 {
        let label = Line::from(Span::styled(
            truncate_single_line(" Racers (2–3 parallel isolated branches):", width),
            muted,
        ));
        f.render_widget(
            Paragraph::new(label),
            Rect::new(inner.x, cur_y, inner.width, 1),
        );
        cur_y += 1;
    }

    let providers = &state.ui_prefs.agent_providers;
    let max_slots_h = avail_bottom
        .saturating_sub(cur_y)
        .min(modal.slots.len() as u16);
    for (idx, slot) in modal.slots.iter().take(max_slots_h as usize).enumerate() {
        let line = format_slot_line(idx, slot, modal.focus_row == idx, providers, width, theme);
        f.render_widget(
            Paragraph::new(line),
            Rect::new(inner.x, cur_y, inner.width, 1),
        );
        cur_y += 1;
    }

    let prompt_focused = modal.focus_row >= modal.slots.len();
    let rem_h = avail_bottom.saturating_sub(cur_y);
    if rem_h >= 1 {
        let prompt_label = if prompt_focused {
            Line::from(vec![
                Span::styled("▌ ", Style::default().fg(theme.selection_bar)),
                Span::styled("Prompt:", accent_bold),
            ])
        } else {
            Line::from(Span::styled("  Prompt:", muted))
        };
        if rem_h >= 3 {
            let box_rect = Rect::new(inner.x, cur_y, inner.width, rem_h);
            let prompt_block = rounded_block(theme, prompt_focused).title(prompt_label);
            let prompt_inner = prompt_block.inner(box_rect);
            f.render_widget(prompt_block, box_rect);

            if prompt_inner.width > 0 && prompt_inner.height > 0 {
                if modal.prompt.is_empty() {
                    let placeholder = truncate_single_line(
                        "Enter shared prompt for all racers...",
                        prompt_inner.width as usize,
                    );
                    f.render_widget(
                        Paragraph::new(Line::from(Span::styled(placeholder, muted))),
                        prompt_inner,
                    );
                    if prompt_focused {
                        f.set_cursor_position(Position::new(prompt_inner.x, prompt_inner.y));
                    }
                } else {
                    let visual = layout_composer_visual_rows_styled(
                        &modal.prompt,
                        modal.cursor,
                        Some(prompt_inner.width as usize),
                        Some(theme),
                    );
                    let view_h = prompt_inner.height;
                    let scroll_y = if visual.cursor_row >= view_h {
                        visual.cursor_row + 1 - view_h
                    } else {
                        0
                    };
                    f.render_widget(
                        Paragraph::new(visual.lines).scroll((scroll_y, 0)),
                        prompt_inner,
                    );
                    if prompt_focused {
                        let cx = (prompt_inner.x
                            + visual.cursor_col.min(prompt_inner.width.saturating_sub(1)))
                        .min(area.x + area.width - 1);
                        let cy = (prompt_inner.y
                            + visual
                                .cursor_row
                                .saturating_sub(scroll_y)
                                .min(prompt_inner.height.saturating_sub(1)))
                        .min(area.y + area.height - 1);
                        f.set_cursor_position(Position::new(cx, cy));
                    }
                }
            }
        } else {
            f.render_widget(
                Paragraph::new(prompt_label),
                Rect::new(inner.x, cur_y, inner.width, 1),
            );
        }
    }

    if footer_rows == 1 {
        let footer_text = truncate_single_line(
            " ↑↓ Focus · ←→ Provider · +/- Slots · Enter Launch · Esc Cancel",
            width,
        );
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(footer_text, muted))),
            Rect::new(inner.x, inner.y + inner.height - 1, inner.width, 1),
        );
    }
}
