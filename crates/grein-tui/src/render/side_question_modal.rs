use ratatui::layout::{Position, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph};
use ratatui::Frame;

use crate::app::{AppState, SideQuestionModal};
use crate::markdown::render_markdown_lines_with_width_and_theme;
use crate::theme::ThemePalette;

use super::chrome::truncate_single_line;
use super::layout::{rounded_block, theme_text_style};
use super::palette_modal::visible_input_window;
use super::quick_switcher_modal::centered_modal_rect;

const SPINNER_FRAMES: &[&str] = &["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

pub(crate) fn side_question_popup_area(area: Rect) -> Option<Rect> {
    if area.width < 12 || area.height < 6 {
        return None;
    }
    let width = ((area.width as u32 * 4 / 5) as u16)
        .clamp(48, 104)
        .min(area.width.saturating_sub(2).max(12));
    let height = ((area.height as u32 * 3 / 4) as u16)
        .clamp(12, 34)
        .min(area.height.saturating_sub(2).max(6));
    Some(centered_modal_rect(area, width, height))
}

fn build_side_question_body_lines(
    modal: &SideQuestionModal,
    body_width: usize,
    tick_count: u64,
    theme: &ThemePalette,
) -> Vec<Line<'static>> {
    let mut lines: Vec<Line<'static>> = Vec::new();
    let q_style = Style::default()
        .fg(theme.accent)
        .add_modifier(Modifier::BOLD);
    let muted_style = Style::default().fg(theme.muted);
    let err_style = Style::default()
        .fg(theme.error)
        .add_modifier(Modifier::BOLD);

    if modal.exchanges.is_empty() {
        lines.push(Line::from(Span::styled(
            "Ask a read-only question below (does not modify the active thread).",
            muted_style,
        )));
        return lines;
    }

    for (idx, ex) in modal.exchanges.iter().enumerate() {
        if idx > 0 {
            lines.push(Line::default());
        }
        let prompt_line = format!("› {}", ex.question);
        lines.push(Line::from(Span::styled(
            truncate_single_line(&prompt_line, body_width),
            q_style,
        )));
        lines.push(Line::default());

        if !ex.answer.trim().is_empty() {
            lines.extend(render_markdown_lines_with_width_and_theme(
                &ex.answer,
                body_width.max(8),
                theme,
            ));
        } else if let Some(ref err) = ex.error {
            lines.push(Line::from(Span::styled(format!("Error: {err}"), err_style)));
        } else if modal.streaming && idx + 1 == modal.exchanges.len() {
            let spinner = SPINNER_FRAMES[(tick_count as usize) % SPINNER_FRAMES.len()];
            let label = if !ex.thought.trim().is_empty() {
                format!("{spinner} Thinking…")
            } else {
                format!("{spinner} Waiting for response…")
            };
            lines.push(Line::from(Span::styled(label, muted_style)));
        }

        if let Some(ref err) = ex.error {
            if !ex.answer.trim().is_empty() {
                lines.push(Line::default());
                lines.push(Line::from(Span::styled(format!("Error: {err}"), err_style)));
            }
        }
    }

    lines
}

fn side_question_body_height(inner_h: u16) -> u16 {
    let footer_rows = u16::from(inner_h >= 2);
    let input_rows = u16::from(inner_h >= 3);
    inner_h.saturating_sub(footer_rows + input_rows)
}

pub(crate) fn side_question_max_scroll(
    area: Rect,
    modal: &SideQuestionModal,
    theme: &ThemePalette,
) -> u16 {
    let Some(popup) = side_question_popup_area(area) else {
        return 0;
    };
    let inner_w = popup.width.saturating_sub(2) as usize;
    let inner_h = popup.height.saturating_sub(2);
    let body_h = side_question_body_height(inner_h) as usize;
    if inner_w == 0 || body_h == 0 {
        return 0;
    }
    let total = build_side_question_body_lines(modal, inner_w, 0, theme).len();
    total.saturating_sub(body_h).min(u16::MAX as usize) as u16
}

pub(super) fn render_side_question_modal(
    f: &mut Frame,
    area: Rect,
    modal: &SideQuestionModal,
    state: &AppState,
    theme: &ThemePalette,
) {
    let Some(popup_area) = side_question_popup_area(area) else {
        return;
    };
    f.render_widget(Clear, popup_area);

    let status_badge = if modal.streaming {
        let spinner = SPINNER_FRAMES[(state.tick_count as usize) % SPINNER_FRAMES.len()];
        format!("{spinner} streaming")
    } else if modal.exchanges.is_empty() {
        "ready".to_string()
    } else {
        "done".to_string()
    };
    let title = format!(" {} · {} ", modal.mode_badge(), status_badge);
    let block = rounded_block(theme, true).title(title);
    let inner = block.inner(popup_area);
    f.render_widget(block, popup_area);

    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let footer_rows = u16::from(inner.height >= 2);
    let input_rows = u16::from(inner.height >= 3);
    let body_h = side_question_body_height(inner.height);

    let body_lines =
        build_side_question_body_lines(modal, inner.width as usize, state.tick_count, theme);
    let max_scroll = body_lines.len().saturating_sub(body_h as usize) as u16;
    let scroll_y = if modal.auto_follow {
        max_scroll
    } else {
        modal.scroll_offset.min(max_scroll)
    };

    if body_h > 0 {
        let body_area = Rect::new(inner.x, inner.y, inner.width, body_h);
        let para = Paragraph::new(body_lines)
            .style(theme_text_style(theme))
            .scroll((scroll_y, 0));
        f.render_widget(para, body_area);
    }

    if input_rows > 0 {
        let input_y = inner.y + body_h;
        let input_area = Rect::new(inner.x, input_y, inner.width, 1);
        let prefix = if modal.exchanges.is_empty() {
            "Ask: "
        } else {
            "Follow-up: "
        };
        let prefix_chars = prefix.chars().count();
        let avail_w = (inner.width as usize).saturating_sub(prefix_chars);
        let placeholder = if modal.streaming {
            "Waiting for response…"
        } else {
            "Type question and press Enter…"
        };
        if modal.input.buffer.is_empty() {
            let line = Line::from(vec![
                Span::styled(
                    prefix,
                    Style::default()
                        .fg(theme.accent)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    truncate_single_line(placeholder, avail_w),
                    Style::default().fg(theme.muted),
                ),
            ]);
            f.render_widget(Paragraph::new(line), input_area);
            if !modal.streaming {
                let cursor_x = (inner.x + prefix_chars as u16).min(area.x + area.width - 1);
                f.set_cursor_position(Position::new(cursor_x, input_y));
            }
        } else {
            let (visible, cursor_col) =
                visible_input_window(&modal.input.buffer, modal.input.cursor, avail_w);
            let line = Line::from(vec![
                Span::styled(
                    prefix,
                    Style::default()
                        .fg(theme.accent)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(visible, theme_text_style(theme)),
            ]);
            f.render_widget(Paragraph::new(line), input_area);
            if !modal.streaming {
                let cursor_x =
                    (inner.x + prefix_chars as u16 + cursor_col).min(area.x + area.width - 1);
                f.set_cursor_position(Position::new(cursor_x, input_y));
            }
        }
    }

    if footer_rows > 0 {
        let footer_y = inner.y + body_h + input_rows;
        let footer_area = Rect::new(inner.x, footer_y, inner.width, 1);
        let hint = "Enter send · PgUp/PgDn scroll · Ctrl+Y copy · Esc close";
        let footer = Paragraph::new(Line::from(Span::styled(
            truncate_single_line(hint, inner.width as usize),
            Style::default().fg(theme.muted),
        )));
        f.render_widget(footer, footer_area);
    }
}
