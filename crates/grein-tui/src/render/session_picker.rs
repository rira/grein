use ratatui::layout::{Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph};
use ratatui::Frame;

use crate::app::{shorten_terminal_cwd_with_home, AppState, SessionPickerModal};
use crate::engine_port::AgentSessionSummary;
use crate::theme::ThemePalette;

use super::agent_picker::palette_window_bounds;
use super::chrome::{truncate_single_line, SPINNER_FRAMES};
use super::layout::rounded_block;
use super::palette_modal::visible_input_window;

fn session_title(session: &AgentSessionSummary) -> &str {
    session
        .title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("(untitled)")
}

pub(super) fn format_session_row(
    session: &AgentSessionSummary,
    is_sel: bool,
    width: usize,
    theme: &ThemePalette,
    home_dir: Option<&str>,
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

    let title = session_title(session);
    let cwd_short = session
        .cwd
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|cwd| shorten_terminal_cwd_with_home(cwd, home_dir));
    let short_id: String = session.session_id.chars().take(8).collect();
    let right_meta = match (
        session
            .updated_at
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty()),
        short_id.is_empty(),
    ) {
        (Some(ts), false) => format!("{ts} · {short_id}"),
        (Some(ts), true) => ts.to_string(),
        (None, false) => short_id,
        (None, true) => String::new(),
    };

    let right_w = if right_meta.is_empty() {
        0
    } else {
        super::chrome::display_width(&right_meta) + 1
    };

    let title_style = with_bg(
        Style::default()
            .fg(if is_sel {
                theme.selection_fg
            } else {
                theme.text
            })
            .add_modifier(Modifier::BOLD),
    );
    let muted_style = with_bg(Style::default().fg(theme.muted));

    let max_left = if right_w > 0 && width > right_w + 16 {
        width.saturating_sub(right_w + 1)
    } else {
        width
    };
    let avail_left = max_left.saturating_sub(2);
    let title_budget = if cwd_short.is_some() {
        (avail_left * 3 / 5).max(12).min(avail_left)
    } else {
        avail_left
    };
    let title_text = truncate_single_line(title, title_budget);
    let mut used = 2 + super::chrome::display_width(&title_text);
    let mut spans = vec![marker, Span::styled(title_text, title_style)];

    if let Some(cwd) = cwd_short {
        let sep = " · ";
        let sep_w = super::chrome::display_width(sep);
        if used + sep_w + 3 < max_left {
            let cwd_budget = max_left - used - sep_w;
            let cwd_text = truncate_single_line(&cwd, cwd_budget);
            used += sep_w + super::chrome::display_width(&cwd_text);
            spans.push(Span::styled(sep, muted_style));
            spans.push(Span::styled(cwd_text, muted_style));
        }
    }

    if right_w > 0 && width > used + right_w {
        let gap = width.saturating_sub(used + right_w).max(1);
        spans.push(Span::styled(" ".repeat(gap), with_bg(Style::default())));
        spans.push(Span::styled(format!("{right_meta} "), muted_style));
    } else if is_sel && width > used {
        let gap = width - used;
        spans.push(Span::styled(" ".repeat(gap), with_bg(Style::default())));
    }

    Line::from(spans)
}

pub(super) fn render_session_picker_modal(
    f: &mut Frame,
    area: Rect,
    modal: &SessionPickerModal,
    state: &AppState,
    theme: &ThemePalette,
    home_dir: Option<&str>,
) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let filtered = modal.filtered_sessions();

    let desired_rows = if modal.loading || modal.error.is_some() || !modal.supported {
        3usize
    } else {
        filtered.len().clamp(1, 12)
    };
    let content_rows = 2 + desired_rows + 1;
    let popup_width = area.width.saturating_sub(6).clamp(40, 92).min(area.width);
    let popup_height = (content_rows as u16 + 2)
        .min(area.height.saturating_sub(2).max(8))
        .min(area.height.max(1));
    let popup_x = area.x + area.width.saturating_sub(popup_width) / 2;
    let popup_y = area.y + area.height.saturating_sub(popup_height) / 2;
    let popup_area = Rect::new(popup_x, popup_y, popup_width, popup_height);

    let title = match modal
        .provider_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(provider) => format!(" Resume Session ({provider}) "),
        None => " Resume Session ".to_string(),
    };

    f.render_widget(Clear, popup_area);
    let block = rounded_block(theme, true).title(title);
    let inner = block.inner(popup_area);
    f.render_widget(block, popup_area);

    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let input_rect = Rect::new(inner.x, inner.y, inner.width, 1);
    let input_bg = if theme.status_bar_bg != Color::Reset {
        theme.status_bar_bg
    } else {
        theme.selection_bg
    };
    let max_input_w = inner.width.saturating_sub(3) as usize;
    let (visible_query, cursor_col) = if modal.query.is_empty() {
        ("", 0)
    } else {
        visible_input_window(&modal.query, modal.cursor, max_input_w.max(1))
    };
    let input_line = if modal.query.is_empty() {
        let placeholder = truncate_single_line(
            "Filter by title, dir, id, or date...",
            inner.width.saturating_sub(4) as usize,
        );
        Line::from(vec![
            Span::styled(
                "/ ",
                Style::default()
                    .fg(theme.accent)
                    .bg(input_bg)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                placeholder,
                Style::default().fg(theme.muted).bg(input_bg),
            ),
        ])
    } else {
        Line::from(vec![
            Span::styled(
                "/ ",
                Style::default()
                    .fg(theme.accent)
                    .bg(input_bg)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                visible_query.to_string(),
                Style::default().fg(theme.text).bg(input_bg),
            ),
        ])
    };
    f.render_widget(
        Paragraph::new(input_line).style(Style::default().bg(input_bg)),
        input_rect,
    );
    f.set_cursor_position(Position::new(
        input_rect.x + (2 + cursor_col).min(inner.width.saturating_sub(1)),
        input_rect.y,
    ));

    if inner.height >= 2 {
        let scope_style = if modal.only_this_dir {
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default()
                .fg(theme.warning)
                .add_modifier(Modifier::BOLD)
        };
        let scope_pill = if modal.only_this_dir {
            "[this dir]"
        } else {
            "[all dirs]"
        };
        let toggle_hint = if modal.only_this_dir {
            "Tab/Ctrl+A: all dirs"
        } else {
            "Tab/Ctrl+A: this dir"
        };
        let mut scope_spans = vec![
            Span::styled(" Scope: ", Style::default().fg(theme.muted)),
            Span::styled(scope_pill, scope_style),
        ];
        if modal.only_this_dir {
            if let Some(ref cwd) = modal.active_cwd {
                let short_cwd = shorten_terminal_cwd_with_home(cwd, home_dir);
                scope_spans.push(Span::styled(
                    format!(" {}", truncate_single_line(&short_cwd, 24)),
                    Style::default().fg(theme.muted),
                ));
            }
        }
        let count_text = if modal.loading {
            String::new()
        } else {
            format!(" · {}/{} ", filtered.len(), modal.sessions.len())
        };
        scope_spans.push(Span::styled(
            format!(" ({toggle_hint}){count_text}"),
            Style::default().fg(theme.muted),
        ));
        f.render_widget(
            Paragraph::new(Line::from(scope_spans)),
            Rect::new(inner.x, inner.y + 1, inner.width, 1),
        );
    }

    let footer_rows = u16::from(inner.height >= 3);
    let header_rows = 2u16.min(inner.height);
    let list_h = inner.height.saturating_sub(header_rows + footer_rows) as usize;
    if list_h > 0 {
        let list_y = inner.y + header_rows;
        if modal.loading {
            let spin = SPINNER_FRAMES[(state.tick_count as usize) % SPINNER_FRAMES.len()];
            let msg = Line::from(vec![
                Span::styled(
                    format!(" {spin} "),
                    Style::default()
                        .fg(theme.accent)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled("Loading agent sessions...", Style::default().fg(theme.muted)),
            ]);
            f.render_widget(Paragraph::new(msg), Rect::new(inner.x, list_y, inner.width, 1));
        } else if modal.stale_daemon {
            let row0 = truncate_single_line(
                " Running grein daemon is outdated and does not support /resume.",
                inner.width as usize,
            );
            f.render_widget(
                Paragraph::new(Line::from(Span::styled(
                    row0,
                    Style::default().fg(theme.error),
                ))),
                Rect::new(inner.x, list_y, inner.width, 1),
            );
            if list_h >= 2 {
                let hint = if state.attached_to_daemon {
                    " Press R (or Ctrl+R) to restart daemon & reconnect, or run /:reload --server."
                } else {
                    " Restart the grein daemon and retry."
                };
                let row1 = truncate_single_line(hint, inner.width as usize);
                f.render_widget(
                    Paragraph::new(Line::from(Span::styled(
                        row1,
                        Style::default().fg(theme.warning),
                    ))),
                    Rect::new(inner.x, list_y + 1, inner.width, 1),
                );
            }
        } else if let Some(ref err) = modal.error {
            let msg = truncate_single_line(
                &format!(" Failed to load sessions: {err}"),
                inner.width as usize,
            );
            f.render_widget(
                Paragraph::new(Line::from(Span::styled(
                    msg,
                    Style::default().fg(theme.error),
                ))),
                Rect::new(inner.x, list_y, inner.width, 1),
            );
        } else if !modal.supported {
            let provider = modal
                .provider_id
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or("This agent provider");
            let msg = truncate_single_line(
                &format!(" {provider} does not support listing/resuming sessions."),
                inner.width as usize,
            );
            f.render_widget(
                Paragraph::new(Line::from(Span::styled(
                    msg,
                    Style::default().fg(theme.warning),
                ))),
                Rect::new(inner.x, list_y, inner.width, 1),
            );
        } else if filtered.is_empty() {
            let empty_msg = if modal.sessions.is_empty() {
                " No previous sessions found.".to_string()
            } else if modal.only_this_dir && modal.query.trim().is_empty() {
                " No sessions in this dir — press Tab or Ctrl+A for [all dirs].".to_string()
            } else {
                format!(" No sessions matching '{}'.", modal.query.trim())
            };
            f.render_widget(
                Paragraph::new(Line::from(Span::styled(
                    truncate_single_line(&empty_msg, inner.width as usize),
                    Style::default().fg(theme.muted),
                ))),
                Rect::new(inner.x, list_y, inner.width, 1),
            );
        } else {
            let (win_start, sel_idx) =
                palette_window_bounds(filtered.len(), modal.selected_idx, list_h);
            for (row_i, (abs_i, session)) in filtered
                .iter()
                .enumerate()
                .skip(win_start)
                .take(list_h)
                .enumerate()
            {
                let is_sel = abs_i == sel_idx;
                let row_rect = Rect::new(inner.x, list_y + row_i as u16, inner.width, 1);
                let line = format_session_row(session, is_sel, inner.width as usize, theme, home_dir);
                let mut p = Paragraph::new(line);
                if is_sel {
                    p = p.style(Style::default().bg(theme.selection_bg));
                }
                f.render_widget(p, row_rect);
            }
        }
    }

    if footer_rows == 1 {
        let footer_text = if modal.stale_daemon && state.attached_to_daemon {
            " R / Ctrl+R Restart daemon · Esc Close"
        } else {
            " ↑/↓/PgUp/PgDn Select · Enter Resume · Tab/Ctrl+A Scope · Esc Close"
        };
        let footer = truncate_single_line(footer_text, inner.width as usize);
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(
                footer,
                Style::default().fg(theme.muted),
            ))),
            Rect::new(inner.x, inner.y + inner.height - 1, inner.width, 1),
        );
    }
}
