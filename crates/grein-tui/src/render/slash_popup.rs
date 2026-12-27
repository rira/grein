use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph};
use ratatui::Frame;

use crate::app::{AppState, SlashPopupCandidate};
use crate::theme::ThemePalette;
use crate::ui::tree::compute_tree_scroll_offset;

use super::chrome::truncate_single_line;
use super::layout::{rounded_block, theme_text_style};

#[cfg(test)]
pub(super) fn format_slash_popup_row(
    cand: &SlashPopupCandidate,
    is_sel: bool,
    width: usize,
    theme: &ThemePalette,
) -> Line<'static> {
    format_slash_popup_row_with_hint(cand, cand.arg_hint, is_sel, width, theme)
}

pub(super) fn format_slash_popup_row_with_hint(
    cand: &SlashPopupCandidate,
    arg_hint: &str,
    is_sel: bool,
    width: usize,
    theme: &ThemePalette,
) -> Line<'static> {
    let bg = if is_sel {
        theme.selection_bg
    } else {
        Color::Reset
    };
    let with_bg = |s: Style| if is_sel { s.bg(bg) } else { s };
    let marker = if is_sel {
        Span::styled("▌ ", with_bg(Style::default().fg(theme.selection_bar)))
    } else {
        Span::raw("  ")
    };
    let cmd_style = with_bg(
        if is_sel {
            Style::default().fg(theme.accent)
        } else {
            theme_text_style(theme)
        }
        .add_modifier(Modifier::BOLD),
    );
    let muted_style = with_bg(Style::default().fg(theme.muted));

    let cmd_text = truncate_single_line(&cand.command, width.saturating_sub(2));
    let mut used = 2 + super::chrome::display_width(&cmd_text);
    let mut spans = vec![marker, Span::styled(cmd_text, cmd_style)];

    let arg_w = super::chrome::display_width(arg_hint);
    if !arg_hint.is_empty() && width > used + arg_w + 6 {
        spans.push(Span::styled(format!(" {arg_hint}"), muted_style));
        used += 1 + arg_w;
    }

    if !cand.description.is_empty() && width > used + 4 {
        let sep = " — ";
        let sep_w = super::chrome::display_width(sep);
        let avail = width.saturating_sub(used + sep_w);
        if avail > 0 {
            let desc_text = truncate_single_line(&cand.description, avail);
            used += sep_w + super::chrome::display_width(&desc_text);
            spans.push(Span::styled(sep, muted_style));
            spans.push(Span::styled(desc_text, muted_style));
        }
    }

    if is_sel && width > used {
        spans.push(Span::styled(
            " ".repeat(width - used),
            with_bg(Style::default()),
        ));
    }

    Line::from(spans)
}

pub(super) fn render_slash_popup(
    f: &mut Frame,
    composer_area: Rect,
    state: &AppState,
    theme: &ThemePalette,
) -> Option<Rect> {
    if composer_area.y < 3 || composer_area.width < 20 {
        return None;
    }
    let candidates = state.slash_popup_candidates();
    if candidates.is_empty() {
        return None;
    }
    let max_visible = candidates.len().min(8);
    let popup_height = (max_visible as u16 + 2).min(composer_area.y);
    if popup_height < 3 {
        return None;
    }
    let popup_y = composer_area.y.saturating_sub(popup_height);
    let popup_area = Rect::new(composer_area.x, popup_y, composer_area.width, popup_height);

    let trimmed = state.composer.input_buffer.trim();
    let is_shell = trimmed.starts_with('!');
    let has_colon_guidance = !is_shell
        && !trimmed.starts_with("/:")
        && candidates.iter().any(|c| c.command.starts_with("/:"));
    let title = if is_shell {
        if popup_area.width >= 62 {
            " Shell (↑/↓ · Tab/→ complete · Enter apply & run · Esc hide) "
        } else if popup_area.width >= 54 {
            " Shell (↑/↓ · Tab/→ complete · Enter run · Esc hide) "
        } else {
            " Shell "
        }
    } else if has_colon_guidance {
        if popup_area.width >= 60 {
            " Grein command: use /:<cmd> (Tab accept · Enter send to agent) "
        } else {
            " Use /:<cmd> "
        }
    } else if popup_area.width >= 54 {
        " Commands (↑/↓ · Tab/→ complete · Enter run · Esc hide) "
    } else {
        " Commands "
    };

    f.render_widget(Clear, popup_area);
    let block = rounded_block(theme, true).title(title);
    let inner = block.inner(popup_area);
    f.render_widget(block, popup_area);

    if inner.width == 0 || inner.height == 0 {
        return Some(popup_area);
    }

    let selected = state.selected_slash_popup_index(candidates.len());
    let scroll = compute_tree_scroll_offset(0, Some(selected), candidates.len(), inner.height);
    let lines: Vec<Line<'static>> = candidates
        .iter()
        .enumerate()
        .map(|(idx, cand)| {
            let arg_hint = state.slash_popup_candidate_arg_hint(cand);
            format_slash_popup_row_with_hint(
                cand,
                arg_hint,
                idx == selected,
                inner.width as usize,
                theme,
            )
        })
        .collect();

    f.render_widget(Paragraph::new(lines).scroll((scroll, 0)), inner);
    Some(popup_area)
}
