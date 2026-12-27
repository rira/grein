use ratatui::layout::{Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph};
use ratatui::Frame;

use crate::app::{is_sidebar_stepper_row, settings_modal_row_specs, settings_modal_rows, AppState};
use crate::theme::{
    color_category_for_index, color_token_visual_row, ordered_color_fields, rgb_to_xterm256,
    ColorCategory, SettingsModalTab, ThemePalette, ThemePickerModal, ThemePreset,
};

use super::layout::{rounded_block, theme_text_style};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SettingsModalHitMap {
    pub popup_area: Rect,
    pub prev_tab_rect: Rect,
    pub next_tab_rect: Rect,
    pub tab_rects: [(SettingsModalTab, Rect); 3],
    pub list_area: Rect,
    pub scroll_offset: usize,
    pub item_count: usize,
}

fn compute_list_scroll(selected: usize, total: usize, height: usize) -> usize {
    if height == 0 || total <= height {
        0
    } else {
        let max_s = total - height;
        if selected >= height {
            (selected + 1 - height).min(max_s)
        } else {
            0
        }
    }
}

fn build_tab_bar(
    active_tab: SettingsModalTab,
    bar_area: Rect,
    theme: &ThemePalette,
) -> (Line<'static>, Rect, [(SettingsModalTab, Rect); 3], Rect) {
    let compact = bar_area.width < 40;
    let mut spans = Vec::new();
    let mut cursor_x = bar_area.x;

    if !compact {
        spans.push(Span::raw(" "));
        cursor_x = cursor_x.saturating_add(1);
    }

    let prev_tab_rect = Rect::new(cursor_x, bar_area.y, 1, 1).intersection(bar_area);
    spans.push(Span::styled(
        "◀",
        Style::default()
            .fg(theme.accent)
            .add_modifier(Modifier::BOLD),
    ));
    cursor_x = cursor_x.saturating_add(1);

    let gap = if compact { " " } else { "  " };
    let gap_w = gap.len() as u16;
    spans.push(Span::raw(gap));
    cursor_x = cursor_x.saturating_add(gap_w);

    let mut tab_rects = [
        (SettingsModalTab::Themes, Rect::default()),
        (SettingsModalTab::Colors, Rect::default()),
        (SettingsModalTab::Settings, Rect::default()),
    ];

    let tabs = SettingsModalTab::all();
    for (idx, &tab) in tabs.iter().enumerate() {
        let is_active = tab == active_tab;
        let label = if compact {
            if is_active {
                format!("[{}]", tab.label())
            } else {
                tab.label().to_string()
            }
        } else if is_active {
            format!("[ {} ]", tab.label())
        } else {
            format!(" {} ", tab.label())
        };
        let label_w = super::chrome::display_width(&label) as u16;
        let rect = Rect::new(cursor_x, bar_area.y, label_w, 1).intersection(bar_area);
        tab_rects[idx] = (tab, rect);

        let style = if is_active {
            Style::default()
                .fg(theme.selection_fg)
                .bg(theme.selection_bg)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(theme.muted)
        };
        spans.push(Span::styled(label, style));
        cursor_x = cursor_x.saturating_add(label_w);

        if idx + 1 < tabs.len() {
            spans.push(Span::raw(gap));
            cursor_x = cursor_x.saturating_add(gap_w);
        }
    }

    spans.push(Span::raw(gap));
    cursor_x = cursor_x.saturating_add(gap_w);

    let next_tab_rect = Rect::new(cursor_x, bar_area.y, 1, 1).intersection(bar_area);
    spans.push(Span::styled(
        "▶",
        Style::default()
            .fg(theme.accent)
            .add_modifier(Modifier::BOLD),
    ));

    (Line::from(spans), prev_tab_rect, tab_rects, next_tab_rect)
}

fn build_theme_lines(
    picker: &ThemePickerModal,
    theme: &ThemePalette,
    width: usize,
    truecolor: bool,
) -> Vec<Line<'static>> {
    let presets = ThemePreset::all();
    let mut lines = Vec::with_capacity(presets.len());
    for (idx, preset) in presets.iter().enumerate() {
        let is_selected = idx == picker.selected_idx;
        let is_original = *preset == picker.original_preset;
        let suffix = if is_original { " (saved)" } else { "" };
        let preset_palette = ThemePalette::from_preset(*preset).adapt_for_color_support(truecolor);
        let swatch = preset_palette.swatch_colors();
        let tone_label = preset.tone().label();
        let name = preset.display_name();

        let used_w =
            2 + 10 + super::chrome::display_width(name) + super::chrome::display_width(suffix);
        let right_w = super::chrome::display_width(tone_label) + 1;
        let gap = width.saturating_sub(used_w + right_w).max(1);

        let mut spans = Vec::with_capacity(11);
        if is_selected {
            let bg = theme.selection_bg;
            spans.push(Span::styled(
                "▌ ",
                Style::default().fg(theme.selection_bar).bg(bg),
            ));
            for (dot_i, color) in swatch.into_iter().enumerate() {
                let sym = if dot_i + 1 < swatch.len() {
                    "● "
                } else {
                    "●"
                };
                spans.push(Span::styled(sym, Style::default().fg(color).bg(bg)));
            }
            spans.push(Span::styled(" ", Style::default().bg(bg)));
            spans.push(Span::styled(
                format!("{name}{suffix}"),
                Style::default()
                    .fg(theme.selection_fg)
                    .bg(bg)
                    .add_modifier(Modifier::BOLD),
            ));
            spans.push(Span::styled(" ".repeat(gap), Style::default().bg(bg)));
            spans.push(Span::styled(
                format!("{tone_label} "),
                Style::default().fg(theme.muted).bg(bg),
            ));
        } else {
            spans.push(Span::raw("  "));
            for (dot_i, color) in swatch.into_iter().enumerate() {
                let sym = if dot_i + 1 < swatch.len() {
                    "● "
                } else {
                    "●"
                };
                spans.push(Span::styled(sym, Style::default().fg(color)));
            }
            spans.push(Span::raw(" "));
            spans.push(Span::styled(name, theme_text_style(theme)));
            if !suffix.is_empty() {
                spans.push(Span::styled(suffix, Style::default().fg(theme.muted)));
            }
            spans.push(Span::raw(" ".repeat(gap)));
            spans.push(Span::styled(
                format!("{tone_label} "),
                Style::default().fg(theme.muted),
            ));
        }
        lines.push(Line::from(spans));
    }
    lines
}

fn build_color_lines(
    picker: &ThemePickerModal,
    state: &AppState,
    theme: &ThemePalette,
    width: usize,
    truecolor: bool,
) -> Vec<Line<'static>> {
    let fields = ordered_color_fields();
    let selected = picker.color_selected.min(fields.len().saturating_sub(1));
    let mut lines = Vec::with_capacity(fields.len() + 5);
    let mut prev_cat: Option<ColorCategory> = None;

    for (idx, &(token, desc)) in fields.iter().enumerate() {
        if let Some(cat) = color_category_for_index(idx) {
            if prev_cat != Some(cat) {
                lines.push(Line::from(Span::styled(
                    format!(" ▸ {}", cat.label()),
                    Style::default()
                        .fg(theme.accent_secondary)
                        .add_modifier(Modifier::BOLD),
                )));
                prev_cat = Some(cat);
            }
        }
        let is_selected = idx == selected;
        let raw_color = theme.color_for_field(token).unwrap_or(Color::Reset);
        let color = if truecolor {
            raw_color
        } else if let Color::Rgb(r, g, b) = raw_color {
            Color::Indexed(rgb_to_xterm256(r, g, b))
        } else {
            raw_color
        };
        let override_val = state.ui_prefs.theme_overrides.get(token);
        let is_custom = override_val.is_some();
        let val_label = override_val
            .cloned()
            .unwrap_or_else(|| ThemePalette::format_color(color));
        let custom_tag = if is_custom { " *" } else { "" };

        // Prefix: "▌ " or "  " (2) + "[██] " (5)
        let left_w = 2 + 5 + super::chrome::display_width(desc);
        let right_w =
            super::chrome::display_width(&val_label) + super::chrome::display_width(custom_tag) + 1;
        let gap = width.saturating_sub(left_w + right_w).max(1);

        let swatch_sym = if color == Color::Reset {
            "░░"
        } else {
            "██"
        };
        let swatch_fg = if color == Color::Reset {
            theme.muted
        } else {
            color
        };

        if is_selected {
            let bg = theme.selection_bg;
            let frame_style = Style::default().fg(theme.muted).bg(bg);
            let mut spans = vec![
                Span::styled("▌ ", Style::default().fg(theme.selection_bar).bg(bg)),
                Span::styled("[", frame_style),
                Span::styled(swatch_sym, Style::default().fg(swatch_fg).bg(bg)),
                Span::styled("] ", frame_style),
                Span::styled(
                    desc.to_string(),
                    Style::default()
                        .fg(theme.selection_fg)
                        .bg(bg)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(" ".repeat(gap), Style::default().bg(bg)),
                Span::styled(
                    val_label,
                    Style::default()
                        .fg(if is_custom { theme.accent } else { theme.muted })
                        .bg(bg),
                ),
            ];
            if !custom_tag.is_empty() {
                spans.push(Span::styled(
                    custom_tag,
                    Style::default()
                        .fg(theme.accent_secondary)
                        .bg(bg)
                        .add_modifier(Modifier::BOLD),
                ));
            }
            spans.push(Span::styled(" ", Style::default().bg(bg)));
            lines.push(Line::from(spans));
        } else {
            let frame_style = Style::default().fg(theme.muted);
            let mut spans = vec![
                Span::raw("  "),
                Span::styled("[", frame_style),
                Span::styled(swatch_sym, Style::default().fg(swatch_fg)),
                Span::styled("] ", frame_style),
                Span::styled(desc.to_string(), theme_text_style(theme)),
                Span::raw(" ".repeat(gap)),
                Span::styled(
                    val_label,
                    Style::default().fg(if is_custom { theme.accent } else { theme.muted }),
                ),
            ];
            if !custom_tag.is_empty() {
                spans.push(Span::styled(
                    custom_tag,
                    Style::default()
                        .fg(theme.accent_secondary)
                        .add_modifier(Modifier::BOLD),
                ));
            }
            spans.push(Span::raw(" "));
            lines.push(Line::from(spans));
        }
    }
    lines
}

fn build_settings_lines(
    picker: &ThemePickerModal,
    state: &AppState,
    theme: &ThemePalette,
    width: usize,
) -> Vec<Line<'static>> {
    let rows = settings_modal_rows(state);
    let selected = picker.settings_selected.min(rows.len().saturating_sub(1));
    let mut lines = Vec::with_capacity(rows.len());

    for (idx, (label, value)) in rows.into_iter().enumerate() {
        let is_selected = idx == selected;
        if let Some((checked, tag)) = value
            .strip_prefix("[x]")
            .map(|rest| (true, rest.trim_start_matches(':')))
            .or_else(|| {
                value
                    .strip_prefix("[ ]")
                    .map(|rest| (false, rest.trim_start_matches(':')))
            })
        {
            let box_str = if checked { "[x] " } else { "[ ] " };
            let box_color = if checked { theme.success } else { theme.muted };
            let left_w =
                2 + super::chrome::display_width(box_str) + super::chrome::display_width(label);
            let right_w = if tag.is_empty() {
                0
            } else {
                super::chrome::display_width(tag) + 1
            };
            let gap = width.saturating_sub(left_w + right_w).max(1);
            if is_selected {
                let bg = theme.selection_bg;
                let mut spans = vec![
                    Span::styled("▌ ", Style::default().fg(theme.selection_bar).bg(bg)),
                    Span::styled(
                        box_str,
                        Style::default()
                            .fg(box_color)
                            .bg(bg)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        label.to_string(),
                        Style::default()
                            .fg(theme.selection_fg)
                            .bg(bg)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(" ".repeat(gap), Style::default().bg(bg)),
                ];
                if !tag.is_empty() {
                    spans.push(Span::styled(
                        format!("{tag} "),
                        Style::default().fg(theme.muted).bg(bg),
                    ));
                }
                lines.push(Line::from(spans));
            } else {
                let mut spans = vec![
                    Span::raw("  "),
                    Span::styled(
                        box_str,
                        Style::default().fg(box_color).add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(label.to_string(), theme_text_style(theme)),
                    Span::raw(" ".repeat(gap)),
                ];
                if !tag.is_empty() {
                    spans.push(Span::styled(
                        format!("{tag} "),
                        Style::default().fg(theme.muted),
                    ));
                }
                lines.push(Line::from(spans));
            }
            continue;
        }

        let pill = format!("[ {value} ]");
        let pill_color = if value == "Auto-approve all" {
            theme.warning
        } else {
            theme.accent
        };
        let left_w = 2 + super::chrome::display_width(label);
        let right_w = super::chrome::display_width(&pill) + 1;
        let gap = width.saturating_sub(left_w + right_w).max(1);

        if is_selected {
            let bg = theme.selection_bg;
            lines.push(Line::from(vec![
                Span::styled("▌ ", Style::default().fg(theme.selection_bar).bg(bg)),
                Span::styled(
                    label.to_string(),
                    Style::default()
                        .fg(theme.selection_fg)
                        .bg(bg)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(" ".repeat(gap), Style::default().bg(bg)),
                Span::styled(
                    pill,
                    Style::default()
                        .fg(pill_color)
                        .bg(bg)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(" ", Style::default().bg(bg)),
            ]));
        } else {
            lines.push(Line::from(vec![
                Span::raw("  "),
                Span::styled(label.to_string(), theme_text_style(theme)),
                Span::raw(" ".repeat(gap)),
                Span::styled(pill, Style::default().fg(pill_color)),
                Span::raw(" "),
            ]));
        }
    }
    lines
}

#[cfg(test)]
pub(super) fn render_settings_modal(
    f: &mut Frame,
    area: Rect,
    picker: &ThemePickerModal,
    state: &AppState,
    theme: &ThemePalette,
) -> Option<SettingsModalHitMap> {
    render_settings_modal_with_color_support(f, area, picker, state, theme, true)
}

pub(super) fn render_settings_modal_with_color_support(
    f: &mut Frame,
    area: Rect,
    picker: &ThemePickerModal,
    state: &AppState,
    theme: &ThemePalette,
    truecolor: bool,
) -> Option<SettingsModalHitMap> {
    if area.width == 0 || area.height == 0 {
        return None;
    }
    let popup_width = area.width.saturating_sub(6).clamp(32, 72).min(area.width);
    let popup_height = 20u16
        .min(area.height.saturating_sub(2).max(7))
        .min(area.height.max(1));
    let popup_x = area.x + area.width.saturating_sub(popup_width) / 2;
    let popup_y = area.y + area.height.saturating_sub(popup_height) / 2;
    let popup_area = Rect::new(popup_x, popup_y, popup_width, popup_height);

    f.render_widget(Clear, popup_area);
    let mut block = rounded_block(theme, true).title(" Appearance & Settings ");
    if picker.active_tab == SettingsModalTab::Colors && popup_width >= 34 {
        let total = ordered_color_fields().len();
        let cur = picker.color_selected.min(total.saturating_sub(1)) + 1;
        block = block.title_top(
            Line::from(Span::styled(
                format!(" [{cur}/{total}] "),
                Style::default()
                    .fg(theme.accent)
                    .add_modifier(Modifier::BOLD),
            ))
            .right_aligned(),
        );
    }
    let inner = block.inner(popup_area);
    f.render_widget(block, popup_area);

    if inner.width == 0 || inner.height == 0 {
        return None;
    }

    let tab_bar_area = Rect::new(inner.x, inner.y, inner.width, 1);
    let (tab_line, prev_tab_rect, tab_rects, next_tab_rect) =
        build_tab_bar(picker.active_tab, tab_bar_area, theme);
    f.render_widget(Paragraph::new(tab_line), tab_bar_area);

    let footer_rows = u16::from(inner.height >= 2);
    let input_rows = u16::from(
        picker.active_tab == SettingsModalTab::Colors
            && picker.color_input.is_some()
            && inner.height >= 4,
    );
    let list_h = inner.height.saturating_sub(1 + footer_rows + input_rows) as usize;
    let list_area = Rect::new(inner.x, inner.y + 1, inner.width, list_h as u16);

    let (lines, selected, item_count) = match picker.active_tab {
        SettingsModalTab::Themes => {
            let lines = build_theme_lines(picker, theme, inner.width as usize, truecolor);
            let len = lines.len();
            (lines, picker.selected_idx.min(len.saturating_sub(1)), len)
        }
        SettingsModalTab::Colors => {
            let lines = build_color_lines(picker, state, theme, inner.width as usize, truecolor);
            let len = lines.len();
            let sel_token = picker
                .color_selected
                .min(ordered_color_fields().len().saturating_sub(1));
            let visual_sel = color_token_visual_row(sel_token).min(len.saturating_sub(1));
            (lines, visual_sel, len)
        }
        SettingsModalTab::Settings => {
            let lines = build_settings_lines(picker, state, theme, inner.width as usize);
            let len = lines.len();
            (
                lines,
                picker.settings_selected.min(len.saturating_sub(1)),
                len,
            )
        }
    };

    let scroll_offset = compute_list_scroll(selected, item_count, list_h);
    if list_h > 0 {
        f.render_widget(
            Paragraph::new(lines).scroll((scroll_offset as u16, 0)),
            list_area,
        );
    }

    if input_rows == 1 {
        if let Some(ref input_buf) = picker.color_input {
            let fields = ordered_color_fields();
            let token = fields
                .get(picker.color_selected)
                .map(|(k, _)| *k)
                .unwrap_or("color");
            let input_area = Rect::new(inner.x, inner.y + 1 + list_h as u16, inner.width, 1);
            let prefix = format!(" {token}: ");
            let input_line = Line::from(vec![
                Span::styled(
                    prefix.clone(),
                    Style::default()
                        .fg(theme.accent)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(input_buf.clone(), theme_text_style(theme)),
            ]);
            f.render_widget(Paragraph::new(input_line), input_area);
            let cursor_idx = crate::search::clamp_char_boundary(
                input_buf,
                state.interaction.settings_color_cursor,
            );
            let before_cursor = &input_buf[..cursor_idx];
            let cursor_offset = (super::chrome::display_width(&prefix)
                + super::chrome::display_width(before_cursor))
                as u16;
            let cursor_x = input_area.x + cursor_offset.min(input_area.width.saturating_sub(1));
            f.set_cursor_position(Position::new(cursor_x, input_area.y));
        }
    }

    if footer_rows == 1 {
        let footer_area = Rect::new(inner.x, inner.y + inner.height - 1, inner.width, 1);
        let footer_line = if let Some(ref err) = picker.color_error {
            Line::from(Span::styled(
                format!(" {err}"),
                Style::default()
                    .fg(theme.error)
                    .add_modifier(Modifier::BOLD),
            ))
        } else if picker.color_input.is_some() {
            Line::from(Span::styled(
                " Enter Apply ('default' resets) · Esc Cancel input",
                Style::default().fg(theme.muted),
            ))
        } else {
            let hint = match picker.active_tab {
                SettingsModalTab::Themes => " Tab Switch · ↑/↓ Preview · Enter Save · Esc/q Revert",
                SettingsModalTab::Colors => {
                    if inner.width >= 64 {
                        " Tab Switch · ←/→/Space Cycle · e Edit · r Reset · Enter Save · Esc Revert"
                    } else {
                        " ←/→ Cycle · e Edit · Enter Save · Esc Revert"
                    }
                }
                SettingsModalTab::Settings => {
                    let specs = settings_modal_row_specs(state);
                    let selected_idx = picker.settings_selected.min(specs.len().saturating_sub(1));
                    let on_stepper = specs
                        .get(selected_idx)
                        .is_some_and(|(id, _, _)| is_sidebar_stepper_row(*id));
                    if on_stepper {
                        if inner.width >= 70 {
                            " ←/→ ±1% · Shift+←/→ ±5% · Enter +5% · r Reset · Tab Tabs · Esc Close"
                        } else if inner.width >= 43 {
                            " ←/→ ±1% · Shift ±5% · r Reset · Esc Close"
                        } else {
                            " ←/→ ±1% · r Reset · Esc"
                        }
                    } else {
                        " Tab Switch · ↑/↓ Select · Enter/Space Toggle · Esc/q Close"
                    }
                }
            };
            Line::from(Span::styled(hint, Style::default().fg(theme.muted)))
        };
        f.render_widget(Paragraph::new(footer_line), footer_area);
    }

    Some(SettingsModalHitMap {
        popup_area,
        prev_tab_rect,
        next_tab_rect,
        tab_rects,
        list_area,
        scroll_offset,
        item_count,
    })
}
