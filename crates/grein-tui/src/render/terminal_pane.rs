use crate::app::{shorten_terminal_cwd_with_home, AppState, FocusedPane};
use crate::engine_port::{PtyCell, PtyColor};
use crate::selection::{apply_selection_highlight, SelectionPane};
use crate::split::SlotId;
use crate::theme::ThemePalette;
use ratatui::layout::{Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Borders, Paragraph};
use ratatui::Frame;

use super::layout::{
    right_pane_border_style_for_slot, right_pane_selection_colors, rounded_block_styled,
    theme_text_fg, theme_text_style,
};

fn map_pty_color(color: PtyColor, default_color: Color, truecolor: bool) -> Color {
    match color {
        PtyColor::Default => default_color,
        PtyColor::Indexed(idx) => Color::Indexed(idx),
        PtyColor::Rgb(r, g, b) => {
            if truecolor {
                Color::Rgb(r, g, b)
            } else {
                Color::Indexed(crate::theme::rgb_to_xterm256(r, g, b))
            }
        }
    }
}

fn pty_cell_style(cell: &PtyCell, theme: &ThemePalette, truecolor: bool) -> Style {
    let (default_fg, default_bg) = if theme.panel_bg != Color::Reset {
        (theme_text_fg(theme).unwrap_or(Color::Reset), theme.panel_bg)
    } else {
        (Color::Reset, Color::Reset)
    };
    let mut style = Style::default()
        .fg(map_pty_color(cell.fg, default_fg, truecolor))
        .bg(map_pty_color(cell.bg, default_bg, truecolor));
    if cell.bold {
        style = style.add_modifier(Modifier::BOLD);
    }
    if cell.italic {
        style = style.add_modifier(Modifier::ITALIC);
    }
    if cell.underline {
        style = style.add_modifier(Modifier::UNDERLINED);
    }
    if cell.inverse {
        style = style.add_modifier(Modifier::REVERSED);
    }
    style
}

#[allow(clippy::too_many_arguments, dead_code)]
pub(super) fn render_terminal_pane(
    f: &mut Frame,
    area: Rect,
    state: &AppState,
    theme: &ThemePalette,
    display_thread_id: &str,
    preview_title: Option<&str>,
    terminal_focused: bool,
    home_dir: Option<&str>,
) -> Option<Rect> {
    render_terminal_pane_with_color_support(
        f,
        area,
        state,
        theme,
        display_thread_id,
        preview_title,
        terminal_focused,
        true,
        home_dir,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_terminal_pane_with_color_support(
    f: &mut Frame,
    area: Rect,
    state: &AppState,
    theme: &ThemePalette,
    display_thread_id: &str,
    preview_title: Option<&str>,
    terminal_focused: bool,
    truecolor: bool,
    home_dir: Option<&str>,
) -> Option<Rect> {
    let borders = if state.ui_prefs.sidebar_hidden {
        Borders::TOP | Borders::BOTTOM
    } else {
        Borders::ALL
    };
    render_terminal_pane_opts_with_color_support(
        f,
        area,
        state,
        theme,
        display_thread_id,
        preview_title.is_some(),
        terminal_focused,
        borders,
        false,
        true,
        None,
        None,
        truecolor,
        home_dir,
    )
}

#[allow(clippy::too_many_arguments, dead_code)]
pub(super) fn render_terminal_pane_opts(
    f: &mut Frame,
    area: Rect,
    state: &AppState,
    theme: &ThemePalette,
    display_thread_id: &str,
    is_preview: bool,
    terminal_focused: bool,
    borders: Borders,
    is_pinned: bool,
    selection_active: bool,
    slot_id: Option<SlotId>,
    slot_badge: Option<&str>,
    home_dir: Option<&str>,
) -> Option<Rect> {
    let inferred_truecolor = if state.ui_prefs.theme_palette.has_rgb_colors() {
        theme.has_rgb_colors()
    } else {
        true
    };
    render_terminal_pane_opts_with_color_support(
        f,
        area,
        state,
        theme,
        display_thread_id,
        is_preview,
        terminal_focused,
        borders,
        is_pinned,
        selection_active,
        slot_id,
        slot_badge,
        inferred_truecolor,
        home_dir,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_terminal_pane_opts_with_color_support(
    f: &mut Frame,
    area: Rect,
    state: &AppState,
    theme: &ThemePalette,
    display_thread_id: &str,
    is_preview: bool,
    terminal_focused: bool,
    borders: Borders,
    is_pinned: bool,
    selection_active: bool,
    slot_id: Option<SlotId>,
    slot_badge: Option<&str>,
    truecolor: bool,
    home_dir: Option<&str>,
) -> Option<Rect> {
    if area.width == 0 || area.height == 0 {
        return None;
    }

    let raw_title = state
        .thread_store
        .threads
        .iter()
        .find(|t| t.id == display_thread_id)
        .map(|t| t.title.as_str())
        .unwrap_or("Terminal");
    let parts = state.display_parts_for_with_home(display_thread_id, raw_title, home_dir, false);
    let short_cwd = state
        .thread_store
        .pty_screens
        .get(display_thread_id)
        .and_then(|s| s.cwd.as_deref())
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            state
                .thread_store
                .thread_meta
                .get(display_thread_id)
                .and_then(|m| m.cwd.as_deref())
                .filter(|s| !s.trim().is_empty())
        })
        .map(|cwd| shorten_terminal_cwd_with_home(cwd, home_dir));

    let label = match (parts.custom_name.as_deref(), short_cwd.as_deref()) {
        (Some(name), Some(cwd)) => format!("[{name}] · {cwd}"),
        (Some(name), None) => format!("[{name}]"),
        (None, Some(cwd)) => cwd.to_string(),
        (None, None) => parts.auto_label,
    };
    let badge_prefix = if let Some(badge) = slot_badge {
        format!("{badge} · ")
    } else if is_pinned {
        "📌 ".to_string()
    } else {
        String::new()
    };
    let left_title = if is_preview {
        format!(" {badge_prefix}>_ {label} (Preview) ")
    } else {
        format!(" {badge_prefix}>_ {label} ")
    };
    let status_pill = match state.terminal_exit_code(display_thread_id) {
        Some(Some(0)) => Some((" ✓ exit 0 ".to_string(), theme.success)),
        Some(Some(c)) => Some((format!(" ✗ exit {c} "), theme.error)),
        Some(None) => Some((" ✓ exited ".to_string(), theme.muted)),
        None => None,
    };

    let term_border_style = right_pane_border_style_for_slot(
        state,
        theme,
        FocusedPane::Terminal,
        slot_id,
        terminal_focused,
    );
    let title_style = if terminal_focused {
        theme_text_style(theme).add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(theme.muted)
    };
    let mut block = rounded_block_styled(theme, borders, term_border_style)
        .title(Line::from(Span::styled(left_title, title_style)));
    if let Some((pill, status_color)) = status_pill {
        block = block.title_top(
            Line::from(Span::styled(
                pill,
                Style::default()
                    .fg(status_color)
                    .add_modifier(Modifier::BOLD),
            ))
            .right_aligned(),
        );
    }
    let footer_line = super::pane_telemetry::format_shell_footer_line(
        state,
        display_thread_id,
        area.width,
        theme,
    );
    let footer_used_w = footer_line
        .as_ref()
        .map_or(0u16, |line| (line.width() as u16).saturating_add(2));
    if let Some(line) = footer_line {
        block = block.title_bottom(line.right_aligned());
    }
    if state.terminal_exit_code(display_thread_id).is_some() && !is_preview {
        let avail_w = area.width.saturating_sub(footer_used_w);
        if let Some(hint_line) =
            super::pane_telemetry::format_exited_shell_hint_line(avail_w, theme)
        {
            block = block.title_bottom(hint_line.left_aligned());
        }
    }
    let inner = block.inner(area);
    f.render_widget(block, area);

    if inner.width == 0 || inner.height == 0 {
        return None;
    }

    let snap_opt = state
        .interaction
        .frozen_pty_snapshot
        .as_ref()
        .filter(|(tid, _)| tid == display_thread_id)
        .map(|(_, snap)| snap)
        .or_else(|| state.thread_store.pty_screens.get(display_thread_id));

    if let Some(snap) = snap_opt {
        let buf = f.buffer_mut();
        for r in 0..inner.height {
            let Some(row) = snap.cells.get(r as usize) else {
                break;
            };
            let y = inner.y + r;
            let mut skip_cols = 0usize;
            for c in 0..inner.width {
                if skip_cols > 0 {
                    skip_cols -= 1;
                    continue;
                }
                let Some(cell) = row.get(c as usize) else {
                    break;
                };
                if cell.is_wide_continuation {
                    continue;
                }
                let x = inner.x + c;
                let style = pty_cell_style(cell, theme, truecolor);
                let raw_sym = if cell.contents.is_empty() {
                    " "
                } else {
                    cell.contents.as_str()
                };
                let vt_width: usize = if row
                    .get(c as usize + 1)
                    .is_some_and(|n| n.is_wide_continuation)
                {
                    2
                } else {
                    1
                };
                let remaining = (inner.width - c) as usize;
                if vt_width == 2 {
                    if c as usize + 1 >= inner.width as usize || remaining < 2 {
                        buf[(x, y)].set_symbol(" ").set_style(style).set_skip(false);
                    } else {
                        let w = Span::raw(raw_sym).width();
                        if w == 2 {
                            buf[(x, y)]
                                .set_symbol(raw_sym)
                                .set_style(style)
                                .set_skip(false);
                            buf[(x + 1, y)]
                                .set_symbol(" ")
                                .set_style(style)
                                .set_skip(true);
                        } else if w == 1 {
                            buf[(x, y)]
                                .set_symbol(raw_sym)
                                .set_style(style)
                                .set_skip(false);
                            buf[(x + 1, y)]
                                .set_symbol(" ")
                                .set_style(style)
                                .set_skip(false);
                        } else {
                            buf[(x, y)].set_symbol(" ").set_style(style).set_skip(false);
                            buf[(x + 1, y)]
                                .set_symbol(" ")
                                .set_style(style)
                                .set_skip(false);
                        }
                        skip_cols = 1;
                    }
                } else {
                    let mut stripped_owned: Option<String> = None;
                    let mut w = Span::raw(raw_sym).width();
                    if w > 1 && raw_sym.contains('\u{fe0f}') {
                        let cleaned: String =
                            raw_sym.chars().filter(|&ch| ch != '\u{fe0f}').collect();
                        w = Span::raw(cleaned.as_str()).width();
                        stripped_owned = Some(cleaned);
                    }
                    let sym = stripped_owned.as_deref().unwrap_or(raw_sym);
                    if w == 0 || w > vt_width || w > remaining {
                        buf[(x, y)].set_symbol(" ").set_style(style).set_skip(false);
                    } else {
                        buf[(x, y)].set_symbol(sym).set_style(style).set_skip(false);
                    }
                }
            }
        }

        if selection_active {
            if let Some(ref sel) = state.interaction.pane_selection {
                if sel.pane == SelectionPane::Terminal && sel.matches_thread(display_thread_id) {
                    let (sel_bg, sel_fg) =
                        right_pane_selection_colors(state, theme, FocusedPane::Terminal);
                    apply_selection_highlight(buf, inner, 0, sel, sel_bg, sel_fg);
                }
            }
        }

        if terminal_focused
            && !is_preview
            && snap.scrollback_offset == 0
            && !snap.hide_cursor
            && !snap.exited
            && !state.has_active_modal()
            && !state.is_control_tower_visible()
            && !state.interaction.transcript_search.editing
        {
            let cursor_x = inner.x + snap.cursor_col.min(inner.width.saturating_sub(1));
            let cursor_y = inner.y + snap.cursor_row.min(inner.height.saturating_sub(1));
            f.set_cursor_position(Position::new(cursor_x, cursor_y));
        }
    } else {
        let msg = if state.terminal_exit_code(display_thread_id).is_some() {
            "Terminal process exited"
        } else {
            "Starting terminal..."
        };
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(
                msg,
                Style::default().fg(theme.muted),
            ))),
            inner,
        );
    }

    Some(inner)
}
