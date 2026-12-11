use ratatui::layout::{Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph};
use ratatui::Frame;

use crate::app::{
    AgentPickerModal, AppState, ConfigPickerModal, ProfilePickerModal, QuickSwitcherKind,
    QuickSwitcherMatch, QuickSwitcherModal, SessionPickerModal, UnreadBadge,
};
use crate::fuzzy::{FuzzyMatcher, UnicodeDpFuzzyMatcher};
use crate::split::PinSlotPickerModal;
use crate::theme::ThemePalette;

use super::agent_picker::palette_window_bounds;
use super::chrome::{truncate_single_line, TextDisplayMetrics, UnicodeTextDisplayMetrics};
use super::help_modal::highlight_spans;
use super::layout::rounded_block;
use super::palette_modal::visible_input_window;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModalListGeometry {
    pub popup_area: Rect,
    pub inner_area: Rect,
    pub list_area: Rect,
    pub scroll_offset: usize,
    pub item_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PinModalGeometry {
    pub popup_area: Rect,
    pub card_rects: Vec<Rect>,
}

pub(crate) fn centered_modal_rect(area: Rect, width: u16, height: u16) -> Rect {
    let x = area.x + area.width.saturating_sub(width) / 2;
    let y = area.y + area.height.saturating_sub(height) / 2;
    Rect::new(x, y, width, height)
}

fn inset_border_rect(rect: Rect) -> Rect {
    if rect.width <= 2 || rect.height <= 2 {
        Rect::default()
    } else {
        Rect::new(rect.x + 1, rect.y + 1, rect.width - 2, rect.height - 2)
    }
}

pub(crate) fn compute_modal_scroll_offset(
    selected: usize,
    total: usize,
    visible_rows: usize,
) -> usize {
    if visible_rows == 0 || total <= visible_rows {
        0
    } else {
        let max_s = total - visible_rows;
        if selected >= visible_rows {
            (selected + 1 - visible_rows).min(max_s)
        } else {
            0
        }
    }
}

pub(crate) fn palette_modal_geometry(
    area: Rect,
    state: &AppState,
) -> Option<(ModalListGeometry, bool)> {
    if area.width == 0 || area.height == 0 {
        return None;
    }
    let entries = state.palette_entries();
    let arg_cands = state.palette_arg_candidates();
    let raw_count = arg_cands
        .as_ref()
        .map_or(entries.len(), |(_, _, _, cands)| cands.len());
    let sizing_count = raw_count.max(1);
    let header_extra = usize::from(arg_cands.is_some() && !entries.is_empty());
    let desired_list = sizing_count.min(12) + header_extra;
    let content_rows = 1 + desired_list + 1;

    let popup_width = area.width.saturating_sub(6).clamp(38, 86).min(area.width);
    let popup_height = (content_rows as u16 + 2)
        .min(area.height.saturating_sub(2).max(7))
        .min(area.height.max(1));
    let popup_area = centered_modal_rect(area, popup_width, popup_height);
    let inner_area = inset_border_rect(popup_area);
    let footer_rows = u16::from(inner_area.height >= 2);
    let list_area_h = inner_area.height.saturating_sub(1 + footer_rows) as usize;
    let match_idx = state.modals.palette().map_or(0, |p| p.match_idx);

    let (list_area, scroll_offset) = if arg_cands.is_some() {
        let offset_y = u16::from(list_area_h >= 2 && !entries.is_empty());
        let cand_h = list_area_h.saturating_sub(offset_y as usize);
        let (win_start, _) = palette_window_bounds(raw_count, match_idx, cand_h);
        let rect = if inner_area.width > 0 && cand_h > 0 {
            Rect::new(
                inner_area.x,
                inner_area.y + 1 + offset_y,
                inner_area.width,
                cand_h as u16,
            )
        } else {
            Rect::default()
        };
        (rect, win_start)
    } else {
        let (win_start, _) = palette_window_bounds(raw_count, match_idx, list_area_h);
        let rect = if inner_area.width > 0 && list_area_h > 0 {
            Rect::new(
                inner_area.x,
                inner_area.y + 1,
                inner_area.width,
                list_area_h as u16,
            )
        } else {
            Rect::default()
        };
        (rect, win_start)
    };

    Some((
        ModalListGeometry {
            popup_area,
            inner_area,
            list_area,
            scroll_offset,
            item_count: raw_count,
        },
        arg_cands.is_some(),
    ))
}

pub(crate) fn profile_picker_geometry(
    area: Rect,
    picker: &ProfilePickerModal,
) -> Option<ModalListGeometry> {
    if area.width == 0 || area.height == 0 {
        return None;
    }
    let profiles = &picker.profiles;
    let selected_idx = picker.selected_idx.min(profiles.len().saturating_sub(1));
    let show_desc = profiles
        .get(selected_idx)
        .and_then(|p| p.description.as_deref())
        .map(str::trim)
        .is_some_and(|d| !d.is_empty());

    let popup_width = area.width.saturating_sub(6).clamp(38, 78).min(area.width);
    let content_rows = 1 + profiles.len().max(1) + usize::from(show_desc) + 1;
    let popup_height = (content_rows as u16 + 2)
        .min(area.height.saturating_sub(2).max(7))
        .min(area.height.max(1));
    let popup_area = centered_modal_rect(area, popup_width, popup_height);
    let inner_area = inset_border_rect(popup_area);
    let footer_rows = u16::from(inner_area.height >= 2);
    let desc_rows = u16::from(show_desc && inner_area.height >= 4);
    let list_h = inner_area
        .height
        .saturating_sub(1 + footer_rows + desc_rows) as usize;
    let scroll_offset = compute_modal_scroll_offset(selected_idx, profiles.len(), list_h);
    let list_area = if inner_area.width > 0 && list_h > 0 {
        Rect::new(inner_area.x, inner_area.y + 1, inner_area.width, list_h as u16)
    } else {
        Rect::default()
    };

    Some(ModalListGeometry {
        popup_area,
        inner_area,
        list_area,
        scroll_offset,
        item_count: profiles.len(),
    })
}

pub(crate) fn agent_picker_geometry(
    area: Rect,
    picker: &AgentPickerModal,
    state: &AppState,
) -> Option<ModalListGeometry> {
    if area.width == 0 || area.height == 0 {
        return None;
    }
    let providers = &state.ui_prefs.agent_providers;
    let selected_idx = picker.selected_idx.min(providers.len().saturating_sub(1));
    let show_hint = providers.get(selected_idx).is_some_and(|p| !p.available);

    let popup_width = area.width.saturating_sub(6).clamp(36, 76).min(area.width);
    let content_rows = 1 + providers.len().max(1) + usize::from(show_hint) + 1 + 1;
    let popup_height = (content_rows as u16 + 2)
        .min(area.height.saturating_sub(2).max(7))
        .min(area.height.max(1));
    let popup_area = centered_modal_rect(area, popup_width, popup_height);
    let inner_area = inset_border_rect(popup_area);
    let footer_rows = u16::from(inner_area.height >= 2);
    let hint_rows = u16::from(show_hint && inner_area.height >= 4);
    let list_h = inner_area
        .height
        .saturating_sub(1 + footer_rows + hint_rows) as usize;
    let scroll_offset = compute_modal_scroll_offset(selected_idx, providers.len(), list_h);
    let list_area = if inner_area.width > 0 && list_h > 0 {
        Rect::new(inner_area.x, inner_area.y + 1, inner_area.width, list_h as u16)
    } else {
        Rect::default()
    };

    Some(ModalListGeometry {
        popup_area,
        inner_area,
        list_area,
        scroll_offset,
        item_count: providers.len(),
    })
}

pub(crate) fn config_picker_geometry(
    area: Rect,
    picker: &ConfigPickerModal,
) -> Option<(ModalListGeometry, Rect)> {
    if area.width == 0 || area.height == 0 {
        return None;
    }
    let popup_width = area.width.saturating_sub(6).clamp(32, 74).min(area.width);
    let content_rows = picker.options.len() + 3;
    let popup_height = (content_rows as u16 + 2)
        .min(area.height.saturating_sub(2).max(7))
        .min(area.height.max(1));
    let popup_area = centered_modal_rect(area, popup_width, popup_height);
    let inner_area = inset_border_rect(popup_area);
    let opt_height = inner_area.height.saturating_sub(2) as usize;
    let scroll_offset =
        compute_modal_scroll_offset(picker.selected_index, picker.options.len(), opt_height);
    let scope_rect = if inner_area.width > 0 && inner_area.height > 0 {
        Rect::new(inner_area.x, inner_area.y, inner_area.width, 1)
    } else {
        Rect::default()
    };
    let list_area = if inner_area.width > 0 && opt_height > 0 {
        Rect::new(
            inner_area.x,
            inner_area.y + 1,
            inner_area.width,
            opt_height as u16,
        )
    } else {
        Rect::default()
    };

    Some((
        ModalListGeometry {
            popup_area,
            inner_area,
            list_area,
            scroll_offset,
            item_count: picker.options.len(),
        },
        scope_rect,
    ))
}

pub(crate) fn session_picker_geometry(
    area: Rect,
    modal: &SessionPickerModal,
) -> Option<(ModalListGeometry, Rect)> {
    if area.width == 0 || area.height == 0 {
        return None;
    }
    let filtered_len = modal.filtered_sessions().len();
    let desired_rows = if modal.loading || modal.error.is_some() || !modal.supported {
        3usize
    } else {
        filtered_len.clamp(1, 12)
    };
    let content_rows = 2 + desired_rows + 1;
    let popup_width = area.width.saturating_sub(6).clamp(40, 92).min(area.width);
    let popup_height = (content_rows as u16 + 2)
        .min(area.height.saturating_sub(2).max(8))
        .min(area.height.max(1));
    let popup_area = centered_modal_rect(area, popup_width, popup_height);
    let inner_area = inset_border_rect(popup_area);
    let scope_rect = if inner_area.width > 0 && inner_area.height >= 2 {
        Rect::new(inner_area.x, inner_area.y + 1, inner_area.width, 1)
    } else {
        Rect::default()
    };
    let footer_rows = u16::from(inner_area.height >= 3);
    let header_rows = 2u16.min(inner_area.height);
    let list_h = inner_area.height.saturating_sub(header_rows + footer_rows) as usize;
    let clickable_count = if modal.loading || modal.error.is_some() || !modal.supported {
        0
    } else {
        filtered_len
    };
    let (scroll_offset, _) = palette_window_bounds(clickable_count, modal.selected_idx, list_h);
    let list_area = if inner_area.width > 0 && list_h > 0 {
        Rect::new(
            inner_area.x,
            inner_area.y + header_rows,
            inner_area.width,
            list_h as u16,
        )
    } else {
        Rect::default()
    };

    Some((
        ModalListGeometry {
            popup_area,
            inner_area,
            list_area,
            scroll_offset,
            item_count: clickable_count,
        },
        scope_rect,
    ))
}

pub(crate) fn quick_switcher_geometry(
    area: Rect,
    modal: &QuickSwitcherModal,
) -> Option<ModalListGeometry> {
    if area.width == 0 || area.height == 0 {
        return None;
    }
    let matched_count = modal.filtered_matches().len();
    let desired_list = matched_count.clamp(12, 18);
    let content_rows = 1 + desired_list + 1;
    let popup_width = area.width.saturating_sub(6).clamp(40, 84).min(area.width);
    let popup_height = (content_rows as u16 + 2)
        .min(area.height.saturating_sub(2).max(7))
        .min(area.height.max(1));
    let popup_area = centered_modal_rect(area, popup_width, popup_height);
    let inner_area = inset_border_rect(popup_area);
    let footer_rows = u16::from(inner_area.height >= 2);
    let list_h = inner_area.height.saturating_sub(1 + footer_rows) as usize;
    let (scroll_offset, _) = palette_window_bounds(matched_count, modal.selected_idx, list_h);
    let list_area = if inner_area.width > 0 && list_h > 0 {
        Rect::new(inner_area.x, inner_area.y + 1, inner_area.width, list_h as u16)
    } else {
        Rect::default()
    };

    Some(ModalListGeometry {
        popup_area,
        inner_area,
        list_area,
        scroll_offset,
        item_count: matched_count,
    })
}

pub(crate) fn help_modal_popup_area(area: Rect, state: &AppState) -> Option<Rect> {
    if area.width == 0 || area.height == 0 {
        return None;
    }
    let help_state = state.modals.help();
    let query = help_state.map_or("", |h| h.filter_input.buffer.as_str());
    let help_filter_active = help_state.is_some_and(|h| h.filter_active);
    let entries = super::help_modal::build_help_entries(state);
    let tokens: Vec<&str> = query.split_whitespace().collect();
    let matcher = UnicodeDpFuzzyMatcher;

    let mut raw_body: Vec<Line<'static>> = Vec::new();
    let mut current_section: Option<&'static str> = None;
    for entry in &entries {
        let matches = tokens.is_empty()
            || tokens.iter().all(|tok| {
                matcher.match_text(&entry.keys, tok).is_some()
                    || matcher.match_text(&entry.description, tok).is_some()
                    || matcher.match_text(entry.section, tok).is_some()
                    || matcher.match_text(entry.keywords, tok).is_some()
            });
        if !matches {
            continue;
        }
        if current_section != Some(entry.section) {
            current_section = Some(entry.section);
            raw_body.push(Line::raw(format!(" {}", entry.section)));
        }
        let key_chars = entry.keys.chars().count();
        let pad = 28usize.saturating_sub(key_chars) + 1;
        raw_body.push(Line::raw(format!(
            " {}{}{}",
            entry.keys,
            " ".repeat(pad),
            entry.description
        )));
    }
    if raw_body.is_empty() {
        raw_body.push(Line::raw(format!(" No bindings matching '{}'", query.trim())));
    }

    let filter_bar_h = u16::from(help_filter_active || !query.is_empty());
    let popup_width = area.width.saturating_sub(6).clamp(30, 84).min(area.width);
    let inner_width = popup_width.saturating_sub(2) as usize;
    let wrapped_body = crate::markdown::wrap_styled_lines(raw_body, inner_width);
    let popup_height = (wrapped_body.len() as u16 + 3 + filter_bar_h).min(area.height.max(1));
    Some(centered_modal_rect(area, popup_width, popup_height))
}

pub(crate) fn pin_slot_picker_geometry(
    area: Rect,
    modal: &PinSlotPickerModal,
) -> Option<PinModalGeometry> {
    super::pin_modal::pin_slot_picker_layout(area, modal).map(|(geom, _)| geom)
}

pub(crate) fn settings_modal_popup_area(area: Rect) -> Option<Rect> {
    if area.width == 0 || area.height == 0 {
        return None;
    }
    let popup_width = area.width.saturating_sub(6).clamp(32, 72).min(area.width);
    let popup_height = 20u16
        .min(area.height.saturating_sub(2).max(7))
        .min(area.height.max(1));
    Some(centered_modal_rect(area, popup_width, popup_height))
}

fn truncate_chars_with_positions(
    text: &str,
    max_width: usize,
    positions: &[usize],
) -> (String, Vec<usize>) {
    let metrics = UnicodeTextDisplayMetrics;
    if max_width == 0 {
        return (String::new(), Vec::new());
    }
    if metrics.display_width(text) <= max_width {
        return (text.to_string(), positions.to_vec());
    }
    if max_width == 1 {
        let (prefix, _) = metrics.truncate_to_width(text, 1);
        let kept_chars = prefix.chars().count();
        let filtered = positions.iter().copied().filter(|&p| p < kept_chars).collect();
        return (prefix.to_string(), filtered);
    }
    let (prefix, _) = metrics.truncate_to_width(text, max_width - 1);
    let kept_chars = prefix.chars().count();
    let mut out = String::with_capacity(prefix.len() + '…'.len_utf8());
    out.push_str(prefix);
    out.push('…');
    let filtered = positions.iter().copied().filter(|&p| p < kept_chars).collect();
    (out, filtered)
}

fn kind_glyph_and_color(
    kind: QuickSwitcherKind,
    terminal_exit_code: Option<Option<i32>>,
    theme: &ThemePalette,
) -> (&'static str, Color) {
    match kind {
        QuickSwitcherKind::Agent => ("✦ ", theme.accent),
        QuickSwitcherKind::Terminal => {
            let color = match terminal_exit_code {
                Some(Some(c)) if c != 0 => theme.error,
                Some(_) => theme.muted,
                None => theme.accent,
            };
            (">_ ", color)
        }
        QuickSwitcherKind::Group => ("▸ ", theme.accent),
    }
}

fn status_badge_for_match(
    m: &QuickSwitcherMatch<'_>,
    theme: &ThemePalette,
) -> Option<(&'static str, Color, bool)> {
    let item = m.item;
    if item.unread_badge == Some(UnreadBadge::Attention) || item.status.is_attention() {
        Some((" !", theme.error, true))
    } else if item.unread_badge == Some(UnreadBadge::Completed) {
        Some((" ✓", theme.success, false))
    } else if item.status.is_running() {
        Some((" ●", theme.warning, false))
    } else {
        None
    }
}

struct MetaSegment {
    text: String,
    positions: Vec<usize>,
    base_style: Style,
    hl_style: Style,
}

fn build_meta_segments(
    m: &QuickSwitcherMatch<'_>,
    base_muted: Style,
    hl_style: Style,
    branch_style: Style,
) -> Vec<MetaSegment> {
    let item = m.item;
    let mut segs = Vec::new();
    if let Some(ref provider) = item.agent_provider {
        let positions = m.provider_positions.iter().map(|&p| p + 1).collect();
        segs.push(MetaSegment {
            text: format!("[{provider}]"),
            positions,
            base_style: base_muted,
            hl_style,
        });
    }
    if let Some(ref branch) = item.git_branch {
        let positions = m.branch_positions.iter().map(|&p| p + 2).collect();
        segs.push(MetaSegment {
            text: format!("⎇ {branch}"),
            positions,
            base_style: branch_style,
            hl_style,
        });
    }
    if let Some(ref ws) = item.workspace_label {
        segs.push(MetaSegment {
            text: ws.clone(),
            positions: m.workspace_positions.clone(),
            base_style: base_muted,
            hl_style,
        });
    } else if let Some(ref grp) = item.group_label {
        segs.push(MetaSegment {
            text: grp.clone(),
            positions: Vec::new(),
            base_style: base_muted,
            hl_style,
        });
    }
    segs
}

fn render_quick_switcher_row(
    m: &QuickSwitcherMatch<'_>,
    is_sel: bool,
    width: usize,
    theme: &ThemePalette,
) -> Line<'static> {
    let metrics = UnicodeTextDisplayMetrics;
    let item = m.item;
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

    let (glyph, glyph_color) = kind_glyph_and_color(item.kind, item.terminal_exit_code, theme);
    let glyph_span = Span::styled(glyph, with_bg(Style::default().fg(glyph_color)));

    let title_base = with_bg(
        Style::default()
            .fg(if is_sel {
                theme.selection_fg
            } else if item.is_active {
                theme.user_accent
            } else {
                theme.text
            })
            .add_modifier(Modifier::BOLD),
    );
    let title_hl = with_bg(
        Style::default()
            .fg(theme.accent)
            .add_modifier(Modifier::BOLD | Modifier::UNDERLINED),
    );
    let muted_style = with_bg(Style::default().fg(theme.muted));
    let meta_hl = with_bg(
        Style::default()
            .fg(theme.accent)
            .add_modifier(Modifier::BOLD | Modifier::UNDERLINED),
    );
    let branch_style = with_bg(Style::default().fg(theme.accent_secondary));

    let status_badge = status_badge_for_match(m, theme);
    let pin_badge = item.pinned_slot.map(|_| " 📌");

    let left_prefix_w = 2 + metrics.display_width(glyph);
    let badge_w = status_badge.map_or(0, |(s, _, _)| metrics.display_width(s))
        + pin_badge.map_or(0, |p| metrics.display_width(p));

    let meta_segs = build_meta_segments(m, muted_style, meta_hl, branch_style);
    let full_meta_w: usize = if meta_segs.is_empty() {
        0
    } else {
        meta_segs
            .iter()
            .map(|s| metrics.display_width(&s.text))
            .sum::<usize>()
            + (meta_segs.len() - 1)
    };

    let avail_after_prefix = width.saturating_sub(left_prefix_w + badge_w + 1);
    let raw_title_w = metrics.display_width(&item.display_title);

    let (title_budget, meta_budget) = if full_meta_w == 0 || avail_after_prefix < 18 {
        (avail_after_prefix, 0)
    } else if raw_title_w + full_meta_w + 2 <= avail_after_prefix {
        (raw_title_w, full_meta_w)
    } else {
        let min_title = (avail_after_prefix / 2).max(14).min(raw_title_w);
        let remaining_for_meta = avail_after_prefix.saturating_sub(min_title + 2);
        let actual_meta = remaining_for_meta.min(full_meta_w);
        let title_w = avail_after_prefix.saturating_sub(if actual_meta > 0 {
            actual_meta + 2
        } else {
            0
        });
        (title_w, actual_meta)
    };

    let (title_text, title_pos) =
        truncate_chars_with_positions(&item.display_title, title_budget, &m.title_positions);
    let mut used = left_prefix_w + metrics.display_width(&title_text) + badge_w;

    let mut spans = vec![marker, glyph_span];
    spans.extend(highlight_spans(&title_text, &title_pos, title_base, title_hl));

    if let Some((glyph_s, color, bold)) = status_badge {
        let mut style = with_bg(Style::default().fg(color));
        if bold {
            style = style.add_modifier(Modifier::BOLD);
        }
        spans.push(Span::styled(glyph_s, style));
    }
    if let Some(pin) = pin_badge {
        spans.push(Span::styled(pin, with_bg(Style::default().fg(theme.accent))));
    }

    let mut rendered_meta: Vec<Span<'static>> = Vec::new();
    let mut rendered_meta_w = 0usize;
    if meta_budget >= 4 && !meta_segs.is_empty() {
        for seg in meta_segs {
            let sep_w = usize::from(!rendered_meta.is_empty());
            let remaining = meta_budget.saturating_sub(rendered_meta_w + sep_w);
            if remaining < 3 {
                break;
            }
            let seg_w = metrics.display_width(&seg.text);
            let (seg_text, seg_pos) = if seg_w <= remaining {
                (seg.text, seg.positions)
            } else {
                truncate_chars_with_positions(&seg.text, remaining, &seg.positions)
            };
            let actual_w = metrics.display_width(&seg_text);
            if actual_w == 0 {
                continue;
            }
            if sep_w > 0 {
                rendered_meta.push(Span::styled(" ", with_bg(Style::default())));
                rendered_meta_w += 1;
            }
            rendered_meta.extend(highlight_spans(
                &seg_text,
                &seg_pos,
                seg.base_style,
                seg.hl_style,
            ));
            rendered_meta_w += actual_w;
        }
    }

    if rendered_meta_w > 0 && width > used + rendered_meta_w + 1 {
        let gap = width.saturating_sub(used + rendered_meta_w + 1).max(1);
        spans.push(Span::styled(" ".repeat(gap), with_bg(Style::default())));
        spans.extend(rendered_meta);
        used += gap + rendered_meta_w;
    }

    if is_sel && width > used {
        spans.push(Span::styled(
            " ".repeat(width - used),
            with_bg(Style::default()),
        ));
    }

    Line::from(spans)
}

pub(super) fn render_quick_switcher_modal(
    f: &mut Frame,
    area: Rect,
    modal: &QuickSwitcherModal,
    _state: &AppState,
    theme: &ThemePalette,
) {
    let Some(geom) = quick_switcher_geometry(area, modal) else {
        return;
    };
    let matches = modal.filtered_matches();
    let total_count = modal.items.len();
    let matched_count = matches.len();
    let popup_area = geom.popup_area;

    f.render_widget(Clear, popup_area);
    let counter_text = format!(" {matched_count}/{total_count} ");
    let block = rounded_block(theme, true)
        .title(" ᛇ Switch Thread / Shell ")
        .title_top(
            Line::from(Span::styled(counter_text, Style::default().fg(theme.muted)))
                .right_aligned(),
        );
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

    let prompt_span = Span::styled(
        "> ",
        Style::default()
            .fg(theme.accent)
            .bg(input_bg)
            .add_modifier(Modifier::BOLD),
    );
    let input_line = if modal.query.is_empty() {
        let placeholder = truncate_single_line(
            "type title, branch, repo, agent, shell...",
            inner.width.saturating_sub(3) as usize,
        );
        Line::from(vec![
            prompt_span,
            Span::styled(placeholder, Style::default().fg(theme.muted).bg(input_bg)),
        ])
    } else {
        Line::from(vec![
            prompt_span,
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

    let footer_rows = u16::from(inner.height >= 2);
    let list_h = inner.height.saturating_sub(1 + footer_rows) as usize;
    if list_h > 0 {
        let list_y = inner.y + 1;
        if matches.is_empty() {
            let empty_msg = if total_count == 0 {
                "  No threads or shells available.".to_string()
            } else {
                format!("  No threads matching '{}'", modal.query.trim())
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
                palette_window_bounds(matches.len(), modal.selected_idx, list_h);
            for (row_i, (abs_i, matched_entry)) in matches
                .iter()
                .enumerate()
                .skip(win_start)
                .take(list_h)
                .enumerate()
            {
                let is_sel = abs_i == sel_idx;
                let row_rect = Rect::new(inner.x, list_y + row_i as u16, inner.width, 1);
                let line =
                    render_quick_switcher_row(matched_entry, is_sel, inner.width as usize, theme);
                let mut p = Paragraph::new(line);
                if is_sel {
                    p = p.style(Style::default().bg(theme.selection_bg));
                }
                f.render_widget(p, row_rect);
            }
        }
    }

    if footer_rows == 1 {
        let footer = truncate_single_line(
            " Enter switch · Tab / Alt+↵ pin · Esc close ",
            inner.width as usize,
        );
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(
                footer,
                Style::default().fg(theme.muted),
            ))),
            Rect::new(inner.x, inner.y + inner.height - 1, inner.width, 1),
        );
    }
}
