use crate::markdown::{char_display_width, str_display_width};
use crate::theme::ThemePalette;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::Frame;

#[cfg(test)]
pub(crate) use super::composer_layout::style_composer_markdown;
pub(crate) use super::composer_layout::{
    layout_composer_visual_rows, layout_composer_visual_rows_styled, ComposerVisualLayout,
    ComposerVisualRow,
};

pub(crate) const COMPOSER_PROMPT_GUTTER_WIDTH: u16 = 2;
const COMPOSER_PROMPT_GLYPH: &str = "ᛇ ";

pub(crate) fn composer_gutter_width(inner_width: u16) -> u16 {
    if inner_width < 4 {
        0
    } else {
        COMPOSER_PROMPT_GUTTER_WIDTH
    }
}

pub(crate) fn composer_text_width(composer_area_width: u16) -> u16 {
    let inner_width = composer_area_width.saturating_sub(2);
    inner_width.saturating_sub(composer_gutter_width(inner_width))
}

pub(super) fn render_composer_prompt_gutter(
    f: &mut Frame,
    area: Rect,
    focused: bool,
    theme: &ThemePalette,
) {
    if area.width < COMPOSER_PROMPT_GUTTER_WIDTH || area.height == 0 {
        return;
    }
    let mut style = if focused {
        Style::default()
            .fg(theme.accent)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(theme.muted)
    };
    if theme.panel_bg != Color::Reset {
        style = style.bg(theme.panel_bg);
    }
    f.render_widget(
        ratatui::widgets::Paragraph::new(Line::from(Span::styled(COMPOSER_PROMPT_GLYPH, style))),
        Rect::new(area.x, area.y, COMPOSER_PROMPT_GUTTER_WIDTH, 1),
    );
}

pub(super) fn clip_to_display_width(text: &str, max_width: usize) -> String {
    let mut out = String::new();
    let mut used = 0usize;
    for ch in text.chars() {
        if ch == '\n' || ch == '\r' {
            break;
        }
        let cw = char_display_width(ch);
        if used + cw > max_width {
            break;
        }
        out.push(ch);
        used += cw;
    }
    out
}

pub(super) fn render_composer_ghost_suffix(
    f: &mut Frame,
    inner_area: Rect,
    cursor_col: u16,
    visible_row: u16,
    ghost: &str,
    theme: &ThemePalette,
) {
    if inner_area.width == 0
        || inner_area.height == 0
        || cursor_col >= inner_area.width
        || visible_row >= inner_area.height
    {
        return;
    }
    let remaining = (inner_area.width - cursor_col) as usize;
    let clipped = clip_to_display_width(ghost, remaining);
    if clipped.is_empty() {
        return;
    }
    let mut style = Style::default()
        .fg(theme.ghost_text)
        .add_modifier(Modifier::ITALIC);
    if theme.panel_bg != Color::Reset {
        style = style.bg(theme.panel_bg);
    }
    let x = inner_area.x + cursor_col;
    let y = inner_area.y + visible_row;
    f.buffer_mut().set_stringn(x, y, &clipped, remaining, style);
}

pub(crate) fn short_image_mime_label(mime_type: &str) -> String {
    let lower = mime_type.trim().to_ascii_lowercase();
    match lower.as_str() {
        "image/png" => "PNG".to_string(),
        "image/jpeg" | "image/jpg" => "JPEG".to_string(),
        "image/webp" => "WEBP".to_string(),
        "image/gif" => "GIF".to_string(),
        _ => lower
            .strip_prefix("image/")
            .unwrap_or(&lower)
            .split(['+', ';'])
            .next()
            .unwrap_or("IMG")
            .trim()
            .to_ascii_uppercase(),
    }
}

pub(crate) fn attachment_decoded_size_kb(att: &grein_core::ImageAttachment) -> usize {
    let raw = att
        .data_base64
        .split_once(";base64,")
        .map_or(att.data_base64.as_str(), |(_, b)| b)
        .trim();
    if raw.is_empty() {
        return 0;
    }
    let padding = raw.bytes().rev().take(2).filter(|&b| b == b'=').count();
    let decoded = (raw.len() * 3 / 4).saturating_sub(padding);
    if decoded == 0 {
        0
    } else {
        decoded.div_ceil(1024).max(1)
    }
}

pub(crate) fn format_attachment_chip(
    index_one_based: usize,
    att: &grein_core::ImageAttachment,
) -> String {
    let mime = short_image_mime_label(&att.mime_type);
    let kb = attachment_decoded_size_kb(att);
    format!("[img {index_one_based} · {mime} · {kb}KB]")
}

pub(crate) fn build_attachment_chips_line(
    attachments: &[grein_core::ImageAttachment],
    max_width: usize,
    theme: &ThemePalette,
) -> Option<Line<'static>> {
    if attachments.is_empty() || max_width == 0 {
        return None;
    }
    let mut chip_style = Style::default()
        .fg(theme.accent)
        .add_modifier(Modifier::BOLD);
    if theme.selection_bg != Color::Reset {
        chip_style = chip_style.bg(theme.selection_bg);
    }
    let sep_style = if theme.panel_bg != Color::Reset {
        Style::default().fg(theme.muted).bg(theme.panel_bg)
    } else {
        Style::default().fg(theme.muted)
    };

    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut used = 0usize;
    let total = attachments.len();

    for (idx, att) in attachments.iter().enumerate() {
        let chip = format_attachment_chip(idx + 1, att);
        let chip_w: usize = chip.chars().map(char_display_width).sum();
        let sep_w = usize::from(!spans.is_empty()) * 2;
        if used + sep_w + chip_w <= max_width {
            if !spans.is_empty() {
                spans.push(Span::styled("  ", sep_style));
                used += 2;
            }
            spans.push(Span::styled(chip, chip_style));
            used += chip_w;
        } else {
            let remaining = total - idx;
            let overflow = format!("+{remaining}");
            let overflow_w: usize = overflow.chars().map(char_display_width).sum();
            let overflow_sep = usize::from(!spans.is_empty());
            if used + overflow_sep + overflow_w <= max_width {
                if !spans.is_empty() {
                    spans.push(Span::styled(" ", sep_style));
                }
                spans.push(Span::styled(overflow, sep_style));
            } else if spans.is_empty() {
                let clipped = clip_to_display_width(&chip, max_width);
                if !clipped.is_empty() {
                    spans.push(Span::styled(clipped, chip_style));
                }
            }
            break;
        }
    }

    (!spans.is_empty()).then(|| Line::from(spans))
}

pub(crate) fn render_composer_attachment_chips(
    f: &mut Frame,
    inner_area: Rect,
    attachments: &[grein_core::ImageAttachment],
    theme: &ThemePalette,
) -> u16 {
    if inner_area.width == 0 || inner_area.height == 0 || attachments.is_empty() {
        return 0;
    }
    let Some(line) = build_attachment_chips_line(attachments, inner_area.width as usize, theme)
    else {
        return 0;
    };
    let row_area = Rect::new(inner_area.x, inner_area.y, inner_area.width, 1);
    f.render_widget(ratatui::widgets::Paragraph::new(line), row_area);
    1
}

pub(super) struct ComposerPaneRenderOutput {
    pub(super) scroll_y: u16,
    pub(super) inner: Option<Rect>,
    pub(super) popup_area: Option<Rect>,
}

pub(super) fn render_composer_pane(
    f: &mut Frame,
    composer_area: Rect,
    state: &crate::app::AppState,
    theme: &ThemePalette,
    thread_id: &str,
    composer_focused: bool,
    composer_layout: ComposerVisualLayout,
) -> ComposerPaneRenderOutput {
    let visual_line_count = composer_layout.lines.len().max(1) as u16;
    let composer_inner_width = composer_area.width.saturating_sub(2);
    let active_completion = state.composer.composer_completion.as_ref().filter(|ac| {
        composer_focused
            && !state.has_active_modal()
            && !state.is_control_tower_visible()
            && !state.interaction.transcript_search.editing
            && !state.worktree_panel.worktree_autocomplete_open
            && state.composer.composer_autocomplete_enabled
            && ac.active().is_some()
    });
    let active_ghost = active_completion
        .and_then(|ac| ac.active())
        .map(|s| s.insert_suffix.as_str());
    let mut composer_block = super::layout::rounded_block(theme, composer_focused);
    let completion_hint = active_completion.map(|ac| {
        let counter = format!("{}/{}", ac.selected_idx + 1, ac.matches.len());
        let accept_key = state
            .ui_prefs
            .keymap
            .display_for(crate::keymap::BindableAction::AcceptCompletion);
        if composer_inner_width >= 34 {
            format!(" {accept_key} accept · {counter} ")
        } else {
            format!(" {counter} ")
        }
    });
    let is_editing_queued = state
        .composer
        .editing_queued
        .as_ref()
        .is_some_and(|e| e.thread_id == thread_id);
    let visible_completion_hint = completion_hint
        .as_deref()
        .filter(|h| composer_inner_width as usize >= str_display_width(h));
    if let Some(edit) = state
        .composer
        .editing_queued
        .as_ref()
        .filter(|e| e.thread_id == thread_id)
    {
        let pos = state
            .thread_store
            .thread_queued_turns
            .get(thread_id)
            .and_then(|q| q.iter().position(|i| i.queue_id == edit.queue_id))
            .map_or(1, |i| i + 1);
        let full = format!(" ✎ Editing queued [{pos}] — Enter save · Esc cancel ");
        let short = format!(" ✎ [{pos}] ");
        let label = if composer_inner_width as usize >= str_display_width(&full) {
            full
        } else {
            format!(" ✎ Editing [{pos}] ")
        };
        let reserve = visible_completion_hint.map_or(0, |h| str_display_width(h) + 1);
        let budget = (composer_inner_width as usize).saturating_sub(reserve);
        let style = Style::default()
            .fg(theme.accent)
            .add_modifier(Modifier::BOLD);
        if budget >= str_display_width(&label) {
            composer_block =
                composer_block.title_top(Line::from(Span::styled(label, style)).left_aligned());
        } else if budget >= str_display_width(&short) {
            composer_block =
                composer_block.title_top(Line::from(Span::styled(short, style)).left_aligned());
        }
    } else if state.composer.input_buffer.trim_start().starts_with('!') && composer_area.width >= 14
    {
        let reserve = visible_completion_hint.map_or(0, |h| str_display_width(h) + 1);
        if (composer_inner_width as usize).saturating_sub(reserve) >= 9 {
            composer_block = composer_block.title_top(
                Line::from(Span::styled(
                    " ! shell ",
                    Style::default()
                        .fg(theme.warning)
                        .add_modifier(Modifier::BOLD),
                ))
                .left_aligned(),
            );
        }
    }
    if let Some(hint) = completion_hint {
        if composer_inner_width as usize >= str_display_width(&hint) {
            composer_block = composer_block.title_top(
                Line::from(Span::styled(hint, Style::default().fg(theme.muted))).right_aligned(),
            );
        }
    } else if !is_editing_queued
        && state.is_thread_busy_or_permission(thread_id)
        && composer_inner_width >= 18
    {
        let busy_hint = if composer_inner_width >= 48 && state.is_thread_busy(thread_id) {
            " Enter queue · Ctrl+Enter steer · Ctrl+C cancel "
        } else if composer_inner_width >= 32 {
            " Enter queue · Ctrl+Enter steer "
        } else {
            " Ctrl+Enter steer "
        };
        let right_hint_w = if composer_inner_width as usize >= str_display_width(busy_hint) {
            composer_block = composer_block.title_top(
                Line::from(Span::styled(busy_hint, Style::default().fg(theme.muted)))
                    .right_aligned(),
            );
            str_display_width(busy_hint)
        } else {
            0
        };
        if !state.composer.input_buffer.trim_start().starts_with('!')
            && !state
                .composer
                .editing_queued
                .as_ref()
                .is_some_and(|e| e.thread_id == thread_id)
        {
            let left_budget = (composer_inner_width as usize).saturating_sub(right_hint_w + 1);
            if left_budget >= 14 {
                if let Some(cancel_preview) = state.thread_store.cancelling_threads.get(thread_id) {
                    let prefix = " ⊘ Cancelling \"";
                    let inner_max = left_budget.saturating_sub(str_display_width(prefix) + 2);
                    if inner_max >= 3 {
                        let clipped = crate::app::truncate_preview_text(cancel_preview, inner_max);
                        composer_block = composer_block.title_top(
                            Line::from(Span::styled(
                                format!("{prefix}{clipped}\" "),
                                Style::default().fg(theme.warning),
                            ))
                            .left_aligned(),
                        );
                    }
                } else if let Some(preview) =
                    state.active_turn_preview(thread_id, left_budget.saturating_sub(6).min(28))
                {
                    composer_block = composer_block.title_top(
                        Line::from(vec![
                            Span::styled(" ● ", Style::default().fg(theme.accent)),
                            Span::styled(
                                format!("\"{preview}\" "),
                                Style::default().fg(theme.muted),
                            ),
                        ])
                        .left_aligned(),
                    );
                }
            }
        }
    }
    if let Some(footer_line) = super::pane_telemetry::format_agent_footer_line(
        state,
        thread_id,
        composer_area.width,
        theme,
    ) {
        composer_block = composer_block.title_bottom(footer_line.right_aligned());
    }

    let c_inner = composer_block.inner(composer_area);
    let composer_inner = (c_inner.width > 0 && c_inner.height > 0).then_some(c_inner);
    f.render_widget(composer_block, composer_area);

    let chips_row_height = if let Some(inner) = composer_inner {
        if !state.composer.pending_attachments.is_empty() && inner.height >= 2 {
            let chips_area = Rect::new(inner.x, inner.y, inner.width, 1);
            render_composer_attachment_chips(
                f,
                chips_area,
                &state.composer.pending_attachments,
                theme,
            )
        } else {
            0
        }
    } else {
        0
    };

    let inner_height = c_inner.height.saturating_sub(chips_row_height).max(1);
    let mut composer_scroll_y = state
        .composer
        .composer_scroll_y
        .min(visual_line_count.saturating_sub(inner_height));
    if composer_layout.cursor_row < composer_scroll_y {
        composer_scroll_y = composer_layout.cursor_row;
    } else if composer_layout.cursor_row >= composer_scroll_y + inner_height {
        composer_scroll_y = composer_layout.cursor_row + 1 - inner_height;
    }

    if let Some(inner) = composer_inner {
        let content_y = inner.y + chips_row_height;
        let content_h = inner.height.saturating_sub(chips_row_height);
        let gutter_w = composer_gutter_width(inner.width);
        if gutter_w > 0 && composer_scroll_y == 0 && content_h > 0 {
            render_composer_prompt_gutter(
                f,
                Rect::new(inner.x, content_y, gutter_w, 1),
                composer_focused,
                theme,
            );
        }
        let text_area = Rect::new(
            inner.x + gutter_w,
            content_y,
            inner.width.saturating_sub(gutter_w),
            content_h,
        );
        if state.composer.input_buffer.is_empty()
            && state.composer.pending_attachments.is_empty()
            && text_area.width >= 12
            && text_area.height > 0
        {
            let placeholder = if text_area.width >= 24 {
                "Message agent... (/:)"
            } else {
                "Message..."
            };
            let placeholder_line = Line::from(Span::styled(
                placeholder,
                Style::default()
                    .fg(theme.muted)
                    .add_modifier(Modifier::ITALIC),
            ));
            f.render_widget(
                ratatui::widgets::Paragraph::new(placeholder_line),
                text_area,
            );
        } else {
            f.render_widget(
                ratatui::widgets::Paragraph::new(composer_layout.lines)
                    .scroll((composer_scroll_y, 0)),
                text_area,
            );
        }

        if composer_focused
            && !state.has_active_modal()
            && !state.is_control_tower_visible()
            && !state.interaction.transcript_search.editing
            && text_area.width > 0
            && text_area.height > 0
        {
            let visible_row = composer_layout.cursor_row.saturating_sub(composer_scroll_y);
            if let Some(ghost) = active_ghost {
                if composer_layout.cursor_row >= composer_scroll_y && visible_row < text_area.height
                {
                    render_composer_ghost_suffix(
                        f,
                        text_area,
                        composer_layout.cursor_col,
                        visible_row,
                        ghost,
                        theme,
                    );
                }
            }
            let cursor_x = text_area.x
                + composer_layout
                    .cursor_col
                    .min(text_area.width.saturating_sub(1));
            let cursor_y = text_area.y + visible_row.min(text_area.height.saturating_sub(1));
            f.set_cursor_position(ratatui::layout::Position::new(cursor_x, cursor_y));
        }
    }

    let popup_area = if composer_focused
        && state.worktree_panel.worktree_autocomplete_open
        && !state.has_active_modal()
        && !state.is_control_tower_visible()
    {
        super::modals::render_worktree_autocomplete_popup(f, composer_area, state, theme)
    } else if composer_focused
        && !state.has_active_modal()
        && !state.is_control_tower_visible()
        && !state.interaction.transcript_search.editing
    {
        super::slash_popup::render_slash_popup(f, composer_area, state, theme)
    } else {
        None
    };

    ComposerPaneRenderOutput {
        scroll_y: composer_scroll_y,
        inner: composer_inner,
        popup_area,
    }
}
