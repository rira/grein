use crate::app::AppState;
use crate::keymap::{BindableAction, KeyChord, Keymap, KeymapPreset};
use crate::theme::ThemePalette;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph};
use ratatui::Frame;

use super::layout::{rounded_block, theme_text_style};

pub use crate::fuzzy::fuzzy_match_positions;
use crate::fuzzy::{FuzzyMatcher, UnicodeDpFuzzyMatcher};

#[derive(Debug, Clone)]
pub struct HelpEntry {
    pub section: &'static str,
    pub keys: String,
    pub description: String,
    pub keywords: &'static str,
}

pub(super) fn highlight_spans(
    text: &str,
    matched_positions: &[usize],
    base_style: Style,
    hl_style: Style,
) -> Vec<Span<'static>> {
    if matched_positions.is_empty() {
        return vec![Span::styled(text.to_string(), base_style)];
    }
    let mut spans = Vec::new();
    let mut buf = String::new();
    let mut cur_hl = false;
    let mut pos_idx = 0usize;

    for (char_idx, ch) in text.chars().enumerate() {
        let is_hl = if pos_idx < matched_positions.len() && matched_positions[pos_idx] == char_idx {
            pos_idx += 1;
            true
        } else {
            false
        };
        if !buf.is_empty() && is_hl != cur_hl {
            let style = if cur_hl { hl_style } else { base_style };
            spans.push(Span::styled(std::mem::take(&mut buf), style));
        }
        cur_hl = is_hl;
        buf.push(ch);
    }
    if !buf.is_empty() {
        let style = if cur_hl { hl_style } else { base_style };
        spans.push(Span::styled(buf, style));
    }
    spans
}

pub(super) fn format_chord_os_aware(chord: &KeyChord, preset: KeymapPreset) -> String {
    let raw = chord.display_label();
    match preset {
        KeymapPreset::MacOs => raw.replace("Alt+", "Opt+").replace("Super+", "Cmd+"),
        KeymapPreset::Standard => raw,
    }
}

pub(super) fn format_action_os_aware(km: &Keymap, action: BindableAction) -> String {
    let chords = km.chords_for(action);
    if chords.is_empty() {
        return "unbound".to_string();
    }
    chords
        .iter()
        .map(|c| format_chord_os_aware(c, km.preset))
        .collect::<Vec<_>>()
        .join(" / ")
}

fn join_bound_chords(km: &Keymap, actions: &[BindableAction], sep: &str) -> Option<String> {
    let parts: Vec<String> = actions
        .iter()
        .filter(|&&a| !km.chords_for(a).is_empty())
        .map(|&a| format_action_os_aware(km, a))
        .collect();
    (!parts.is_empty()).then(|| parts.join(sep))
}

fn format_tree_keys(km: &Keymap) -> Option<String> {
    let tree_actions = [
        BindableAction::TreeUp,
        BindableAction::TreeDown,
        BindableAction::TreeParent,
        BindableAction::TreeChild,
    ];
    if tree_actions.iter().all(|&a| km.is_default_chords(a)) {
        return Some("Shift+↑/↓/←/→".to_string());
    }
    join_bound_chords(km, &tree_actions, "/")
}

fn format_split_focus_keys(km: &Keymap) -> String {
    let dir_actions = [
        BindableAction::FocusPaneLeft,
        BindableAction::FocusPaneRight,
        BindableAction::FocusPaneUp,
        BindableAction::FocusPaneDown,
    ];
    let dir_part = if dir_actions.iter().all(|&a| km.is_default_chords(a)) {
        Some("Ctrl+Shift+Arrows".to_string())
    } else {
        join_bound_chords(km, &dir_actions, "/")
    };
    let cycle_part = join_bound_chords(
        km,
        &[BindableAction::FocusNextPane, BindableAction::FocusPrevPane],
        " / ",
    );
    match (dir_part, cycle_part) {
        (Some(d), Some(c)) => format!("{d}, {c}"),
        (Some(d), None) => d,
        (None, Some(c)) => c,
        (None, None) => "unbound".to_string(),
    }
}

fn format_split_resize_keys(km: &Keymap) -> String {
    let dir_actions = [
        BindableAction::ResizePaneLeft,
        BindableAction::ResizePaneRight,
        BindableAction::ResizePaneUp,
        BindableAction::ResizePaneDown,
    ];
    let dir_part = if dir_actions.iter().all(|&a| km.is_default_chords(a)) {
        Some(match km.preset {
            KeymapPreset::MacOs => "Opt+Shift+Arrows".to_string(),
            KeymapPreset::Standard => "Alt+Shift+Arrows".to_string(),
        })
    } else {
        join_bound_chords(km, &dir_actions, "/")
    };
    let reset_part = (!km.chords_for(BindableAction::ResetPaneSizes).is_empty())
        .then(|| format_action_os_aware(km, BindableAction::ResetPaneSizes));
    match (dir_part, reset_part) {
        (Some(d), Some(r)) => format!("{d}, {r}"),
        (Some(d), None) => d,
        (None, Some(r)) => r,
        (None, None) => "unbound".to_string(),
    }
}

fn format_completion_keys(km: &Keymap) -> String {
    let compact = |a: BindableAction| -> Option<String> {
        (!km.chords_for(a).is_empty()).then(|| {
            format_action_os_aware(km, a)
                .replace("Ctrl+", "C-")
                .replace("Shift+Tab", "S-Tab")
                .replace(", ", "/")
        })
    };
    let accept = compact(BindableAction::AcceptCompletion);
    let rest: Vec<String> = [
        BindableAction::NextCompletion,
        BindableAction::PrevCompletion,
        BindableAction::DismissCompletion,
    ]
    .into_iter()
    .filter_map(compact)
    .collect();
    match (accept, rest.is_empty()) {
        (Some(a), false) => format!("{a}, {}", rest.join("/")),
        (Some(a), true) => a,
        (None, false) => rest.join("/"),
        (None, true) => "unbound".to_string(),
    }
}

const GROUPED_WRITE_ACTIONS: &[BindableAction] = &[
    BindableAction::EnterManageMode,
    BindableAction::ToggleZoom,
    BindableAction::CommandPalette,
    BindableAction::QuickSwitch,
    BindableAction::ScrollUp,
    BindableAction::ScrollDown,
    BindableAction::PrevSibling,
    BindableAction::NextSibling,
    BindableAction::TreeUp,
    BindableAction::TreeDown,
    BindableAction::TreeParent,
    BindableAction::TreeChild,
    BindableAction::ToggleCards,
    BindableAction::ToggleTrace,
    BindableAction::ToggleTower,
    BindableAction::Steer,
    BindableAction::AcceptCompletion,
    BindableAction::NextCompletion,
    BindableAction::PrevCompletion,
    BindableAction::DismissCompletion,
    BindableAction::FocusPaneLeft,
    BindableAction::FocusPaneRight,
    BindableAction::FocusPaneUp,
    BindableAction::FocusPaneDown,
    BindableAction::FocusNextPane,
    BindableAction::FocusPrevPane,
    BindableAction::ResizePaneLeft,
    BindableAction::ResizePaneRight,
    BindableAction::ResizePaneUp,
    BindableAction::ResizePaneDown,
    BindableAction::ResetPaneSizes,
];

pub fn build_help_entries(state: &AppState) -> Vec<HelpEntry> {
    let km = &state.ui_prefs.keymap;
    let enter_manage = format_action_os_aware(km, BindableAction::EnterManageMode);
    let manage_first = km
        .chords_for(BindableAction::EnterManageMode)
        .first()
        .map(|c| format_chord_os_aware(c, km.preset))
        .unwrap_or_else(|| "Ctrl+G".to_string());
    let quick_switch_key = if km.chords_for(BindableAction::QuickSwitch).is_empty() {
        ":switch".to_string()
    } else {
        format_action_os_aware(km, BindableAction::QuickSwitch)
    };
    let palette_key = if km.chords_for(BindableAction::CommandPalette).is_empty() {
        format!("{manage_first} :")
    } else {
        format_action_os_aware(km, BindableAction::CommandPalette)
    };
    let palette_desc = format!("Command palette ({manage_first} :)");
    let zoom_key = if km.chords_for(BindableAction::ToggleZoom).is_empty() {
        format!("{manage_first} z")
    } else {
        format_action_os_aware(km, BindableAction::ToggleZoom)
    };
    let scroll_pair = join_bound_chords(
        km,
        &[BindableAction::ScrollUp, BindableAction::ScrollDown],
        " / ",
    );
    let scroll_slash = join_bound_chords(
        km,
        &[BindableAction::ScrollUp, BindableAction::ScrollDown],
        "/",
    );
    let scroll_label = match scroll_pair {
        Some(ref custom) => format!("PgUp/PgDn, {custom}"),
        None => "PgUp/PgDn".to_string(),
    };
    let scroll_desc = format!("Scroll agent ({manage_first} 1..9 jump root)");
    let sib_pair = join_bound_chords(
        km,
        &[BindableAction::PrevSibling, BindableAction::NextSibling],
        " / ",
    );
    let tree_keys = format_tree_keys(km);
    let sib_label = match (sib_pair, tree_keys) {
        (Some(s), Some(t)) => format!("{s}, {t}"),
        (Some(s), None) => s,
        (None, Some(t)) => t,
        (None, None) => format!("{manage_first} Ctrl+P/N, [/]"),
    };
    let toggle_cards_key = format_action_os_aware(km, BindableAction::ToggleCards);
    let toggle_trace_key = format_action_os_aware(km, BindableAction::ToggleTrace);
    let toggle_tower_key = format_action_os_aware(km, BindableAction::ToggleTower);
    let split_focus_key = format_split_focus_keys(km);
    let split_resize_key = format_split_resize_keys(km);
    let ac_label = format_completion_keys(km);
    let manage_scroll_desc = match scroll_slash {
        Some(ref s) => format!("Full/half-page preview; {s}"),
        None => "Full/half-page preview scroll".to_string(),
    };
    let (copy_keys, copy_desc) = match km.preset {
        KeymapPreset::MacOs => (
            "Cmd+C, Ctrl+Shift+C, Fn+drag".to_string(),
            "Ctrl+Shift+C any, Ctrl+C focused, right-click/link".to_string(),
        ),
        KeymapPreset::Standard => (
            "Ctrl+Shift+C, Cmd+C, Fn+drag".to_string(),
            "Ctrl+Shift+C any, Ctrl+C focused, right-click/link".to_string(),
        ),
    };

    const WRITE_SEC: &str = "── WRITE Mode (Terminal & Composer) ──";
    const MANAGE_SEC: &str = "── MANAGE Mode (Sidebar) ──";
    const WT_SEC: &str = "── Worktrees View ──";
    const CMD_SEC: &str = "── Palette & Slash Commands ──";

    let mut entries = vec![
        HelpEntry {
            section: WRITE_SEC,
            keys: enter_manage,
            description: "Toggle WRITE <-> MANAGE (sidebar)".to_string(),
            keywords: "keybind hide show sidebar tree focus write manage switch",
        },
        HelpEntry {
            section: WRITE_SEC,
            keys: zoom_key,
            description: "Toggle sidebar zoom (full width)".to_string(),
            keywords: "keybind hide show sidebar zoom fullscreen collapse pane",
        },
        HelpEntry {
            section: WRITE_SEC,
            keys: palette_key,
            description: palette_desc,
            keywords: "keybind command palette actions commands ctrl+shift+p alt+p opt+p",
        },
        HelpEntry {
            section: WRITE_SEC,
            keys: quick_switch_key,
            description: "Quick-switcher (:switch, Tab pin)".to_string(),
            keywords: "keybind quick switcher fuzzy switch jump thread shell ctrl+shift+o alt+o opt+o tab pin",
        },
        HelpEntry {
            section: WRITE_SEC,
            keys: scroll_label,
            description: scroll_desc,
            keywords: "keybind scroll viewport page pgup pgdn root",
        },
        HelpEntry {
            section: WRITE_SEC,
            keys: sib_label,
            description: "Prev/next sibling; tree parent/child".to_string(),
            keywords: "keybind sibling prev next cycle thread switch tree parent child up down left right shift",
        },
        HelpEntry {
            section: WRITE_SEC,
            keys: "Ctrl+J, Ctrl+Enter, Esc".to_string(),
            description: "Newline; steer/queue; Ctrl+C cancel".to_string(),
            keywords: "keybind newline enter send steer resume queue cancel clear esc ctrl+c shift+enter ctrl+j turn composer",
        },
        HelpEntry {
            section: WRITE_SEC,
            keys: "Ctrl+A/E/B/F/W/U/K/Y, Ctrl+V".to_string(),
            description: "Readline; ↑ queue/line; paste text/image".to_string(),
            keywords: "keybind readline cursor kill yank move line up recall queued prompt history paste image ctrl+v",
        },
        HelpEntry {
            section: WRITE_SEC,
            keys: if toggle_tower_key == "Ctrl+Shift+G" && toggle_trace_key == "Ctrl+Shift+T" {
                format!("{toggle_cards_key}, Ctrl+Shift+T/G")
            } else {
                format!("{toggle_cards_key}, {toggle_trace_key}, {toggle_tower_key}")
            },
            description: "Cards/tools; Trace waterfall; Control Tower".to_string(),
            keywords: "keybind ctrl+o ctrl+shift+t ctrl+shift+g toggle cards tool call shell expand collapse trace waterfall control tower dashboard fleet triage permission",
        },
        HelpEntry {
            section: WRITE_SEC,
            keys: ac_label,
            description: "Autocomplete (@file): accept/cycle/dismiss".to_string(),
            keywords: "keybind autocomplete ghost @ file branch tab shift+tab ctrl+y ctrl+n ctrl+p ctrl+e esc completion word vim",
        },
        HelpEntry {
            section: WRITE_SEC,
            keys: split_focus_key,
            description: format!("Focus (w); resize {split_resize_key}"),
            keywords: "keybind split pane focus directional ctrl+shift alt+shift opt+shift arrows up down left right resize reset alt+0 opt+0 navigate cycle /:resize",
        },
        HelpEntry {
            section: WRITE_SEC,
            keys: copy_keys,
            description: copy_desc,
            keywords: "keybind link copy selection clipboard mouse right-click ctrl+shift+c cmd+c ctrl+c fn+drag :mouse off focused pane",
        },
    ];

    for &action in BindableAction::all() {
        if !GROUPED_WRITE_ACTIONS.contains(&action) && !km.chords_for(action).is_empty() {
            entries.push(HelpEntry {
                section: WRITE_SEC,
                keys: format_action_os_aware(km, action),
                description: action.description().to_string(),
                keywords: "keybind custom bind action",
            });
        }
    }

    entries.extend([
        HelpEntry {
            section: MANAGE_SEC,
            keys: "Tab, gg / G, 1..9, t, c".to_string(),
            description: "Grein<->Worktrees; 1..9; t trace, c tower".to_string(),
            keywords: "keybind tab switch grein worktrees sidebar view top bottom jump root trace waterfall control tower dashboard fleet triage",
        },
        HelpEntry {
            section: MANAGE_SEC,
            keys: "j/k/↑/↓, →/l, ↵".to_string(),
            description: "Move / unfold or child / enter WRITE".to_string(),
            keywords: "keybind move navigate down up child enter write",
        },
        HelpEntry {
            section: MANAGE_SEC,
            keys: "h/←/Space, H/L, J/K, [/]".to_string(),
            description: "Fold / expand all / root / sibling".to_string(),
            keywords: "keybind fold collapse expand root sibling switch",
        },
        HelpEntry {
            section: MANAGE_SEC,
            keys: "Ctrl+F/B, Ctrl+U/D, PgUp/Dn".to_string(),
            description: manage_scroll_desc,
            keywords: "keybind scroll preview half full page pgup pgdn",
        },
        HelpEntry {
            section: MANAGE_SEC,
            keys: "a / f / r / d".to_string(),
            description: "Sibling agent / child fork / rename / delete".to_string(),
            keywords: "keybind new agent sibling root fork child branch rename delete",
        },
        HelpEntry {
            section: MANAGE_SEC,
            keys: "s, p, w, :, /, ?, z, o, m".to_string(),
            description: "Shell, pin, pane, cmd, /, ?, zoom, switch, mouse".to_string(),
            keywords: "keybind shell sibling terminal pin split pane palette command search filter help zoom hide show sidebar quick switcher mouse capture",
        },
        HelpEntry {
            section: WT_SEC,
            keys: "Enter, n, s, r, d, p/:/ /".to_string(),
            description: "Attach/new/shell/refresh/del; palette/filter".to_string(),
            keywords: "keybind worktree attach new agent shell branch cwd refresh delete fold collapse expand repo palette command filter search",
        },
        HelpEntry {
            section: CMD_SEC,
            keys: "/:theme /:sidebar /:bind".to_string(),
            description: "/:keymap /:mouse /:reload Footer/Header --sandbox".to_string(),
            keywords: "theme color colors settings footer header checkbox checkboxes palette dark light swatch sidebar width dynamic fixed overflow keymap preset macos standard bind unbind mouse capture reload server sandbox",
        },
        HelpEntry {
            section: CMD_SEC,
            keys: "/:agent /:model /:mode /:btw".to_string(),
            description: "/:effort /:commands /:cd /:zoom /:tower /:checkpoint".to_string(),
            keywords: "agent provider model mode thinking effort reasoning config commands cd /:cd btw ask /:btw /:ask zoom tower control dashboard fleet triage checkpoint",
        },
        HelpEntry {
            section: CMD_SEC,
            keys: "/:root /:fork /:group /:join".to_string(),
            description: "/:term --root !cmd /:ask /:wt /:prune /:race /:quit".to_string(),
            keywords: "root fork group structural join merge term --root shell ask /:ask cd /:cd worktree prune race fork-and-race scorecard quit exit",
        },
        HelpEntry {
            section: CMD_SEC,
            keys: "/:<cmd> /:clear /:resize".to_string(),
            description: "/:resume-queue /:copy /:usage /:trace /:snapshots".to_string(),
            keywords: "resize /:resize /:resizesplit align reset clear /:clear composer /:cd command copy clipboard usage context autocomplete ghost commands permissions /:permissions switch jump go pin unpin unpin-all split zoom hide show quit exit resume-queue unqueue queued trace waterfall snapshots snaps snapshot checkpoint checkpoints timeline rewind restore fork time-travel",
        },
    ]);

    entries
}

struct MatchedHelpEntry<'a> {
    entry: &'a HelpEntry,
    key_positions: Vec<usize>,
    desc_positions: Vec<usize>,
}

fn entry_matches<'a>(entry: &'a HelpEntry, query: &str) -> Option<MatchedHelpEntry<'a>> {
    let tokens: Vec<&str> = query.split_whitespace().collect();
    if tokens.is_empty() {
        return Some(MatchedHelpEntry {
            entry,
            key_positions: Vec::new(),
            desc_positions: Vec::new(),
        });
    }
    let matcher = UnicodeDpFuzzyMatcher;
    let mut key_positions = Vec::new();
    let mut desc_positions = Vec::new();
    for tok in tokens {
        let key_match = matcher.match_text(&entry.keys, tok);
        let desc_match = matcher.match_text(&entry.description, tok);
        let sec_match = matcher.match_text(entry.section, tok);
        let kw_match = matcher.match_text(entry.keywords, tok);
        if key_match.is_none()
            && desc_match.is_none()
            && sec_match.is_none()
            && kw_match.is_none()
        {
            return None;
        }
        if let Some(m) = key_match {
            key_positions.extend(m.positions);
        }
        if let Some(m) = desc_match {
            desc_positions.extend(m.positions);
        }
    }
    key_positions.sort_unstable();
    key_positions.dedup();
    desc_positions.sort_unstable();
    desc_positions.dedup();
    Some(MatchedHelpEntry {
        entry,
        key_positions,
        desc_positions,
    })
}

pub(super) struct HelpModalLayout {
    pub(super) wrapped_body: Vec<Line<'static>>,
    pub(super) popup_area: Rect,
    pub(super) matched_count: usize,
    pub(super) total_count: usize,
    pub(super) is_filtered: bool,
    pub(super) filter_bar_h: u16,
}

pub(super) fn compute_help_modal_layout(
    area: Rect,
    state: &AppState,
    theme: &ThemePalette,
) -> Option<HelpModalLayout> {
    if area.width == 0 || area.height == 0 {
        return None;
    }
    let section_style = Style::default()
        .fg(theme.accent_secondary)
        .add_modifier(Modifier::BOLD);
    let key_unfiltered_style = Style::default()
        .fg(theme.accent)
        .add_modifier(Modifier::BOLD);
    let key_filtered_base_style = Style::default().fg(theme.accent);
    let key_hl_style = Style::default()
        .fg(theme.accent)
        .add_modifier(Modifier::BOLD | Modifier::UNDERLINED);
    let desc_base_style = theme_text_style(theme);
    let desc_hl_style = Style::default()
        .fg(theme.accent)
        .add_modifier(Modifier::BOLD);

    let help_state = state.modals.help();
    let entries = build_help_entries(state);
    let total_count = entries.len();
    let query = help_state.map_or("", |h| h.filter_input.buffer.as_str());
    let help_filter_active = help_state.is_some_and(|h| h.filter_active);
    let is_filtered = !query.trim().is_empty();

    let matched: Vec<MatchedHelpEntry<'_>> = entries
        .iter()
        .filter_map(|e| entry_matches(e, query))
        .collect();
    let matched_count = matched.len();

    let popup_width = area.width.saturating_sub(6).clamp(30, 84).min(area.width);
    let inner_width = popup_width.saturating_sub(2) as usize;
    let key_col_w = if inner_width >= 60 {
        28
    } else {
        (inner_width / 2).max(12)
    };

    let mut raw_body: Vec<Line<'static>> = Vec::new();
    let mut current_section: Option<&'static str> = None;
    for item in &matched {
        if current_section != Some(item.entry.section) {
            current_section = Some(item.entry.section);
            raw_body.push(Line::from(Span::styled(
                format!(" {}", item.entry.section),
                section_style,
            )));
        }
        let key_style = if is_filtered {
            key_filtered_base_style
        } else {
            key_unfiltered_style
        };
        let mut spans = vec![Span::raw(" ")];
        spans.extend(highlight_spans(
            &item.entry.keys,
            &item.key_positions,
            key_style,
            key_hl_style,
        ));
        let key_w = super::chrome::display_width(&item.entry.keys);
        let pad = key_col_w.saturating_sub(key_w) + 1;
        spans.push(Span::raw(" ".repeat(pad)));
        spans.extend(highlight_spans(
            &item.entry.description,
            &item.desc_positions,
            desc_base_style,
            desc_hl_style,
        ));
        raw_body.push(Line::from(spans));
    }

    if raw_body.is_empty() {
        raw_body.push(Line::from(Span::styled(
            format!(" No bindings matching '{}'", query.trim()),
            Style::default().fg(theme.muted),
        )));
    }

    let filter_bar_h = u16::from(help_filter_active || !query.is_empty());
    let wrapped_body = crate::markdown::wrap_styled_lines(raw_body, inner_width);

    let popup_height = (wrapped_body.len() as u16 + 3 + filter_bar_h).min(area.height.max(1));
    let popup_x = area.x + area.width.saturating_sub(popup_width) / 2;
    let popup_y = area.y + area.height.saturating_sub(popup_height) / 2;
    let popup_area = Rect::new(popup_x, popup_y, popup_width, popup_height);

    Some(HelpModalLayout {
        wrapped_body,
        popup_area,
        matched_count,
        total_count,
        is_filtered,
        filter_bar_h,
    })
}

pub(super) fn render_help_modal(
    f: &mut Frame,
    area: Rect,
    state: &AppState,
    theme: &ThemePalette,
) -> (u16, u16) {
    let Some(layout) = compute_help_modal_layout(area, state, theme) else {
        return (0, 0);
    };

    let help_state = state.modals.help();
    let query = help_state.map_or("", |h| h.filter_input.buffer.as_str());
    let help_filter_active = help_state.is_some_and(|h| h.filter_active);
    let help_scroll_offset = help_state.map_or(0, |h| h.scroll_offset);
    let show_filter_bar = layout.filter_bar_h == 1;
    let popup_area = layout.popup_area;
    let wrapped_body = layout.wrapped_body;

    let title = if layout.is_filtered {
        format!(
            " Keybindings & Commands ({}/{}) ",
            layout.matched_count, layout.total_count
        )
    } else {
        " Keybindings & Commands ".to_string()
    };

    f.render_widget(Clear, popup_area);
    let block = rounded_block(theme, true).title(title);
    let inner = block.inner(popup_area);
    f.render_widget(block, popup_area);

    if inner.width == 0 || inner.height == 0 {
        return (0, 0);
    }

    if show_filter_bar && inner.height >= 2 {
        let cursor_idx = crate::search::clamp_char_boundary(
            query,
            help_state.map_or(query.len(), |h| h.filter_input.cursor),
        );
        let filter_text = if help_filter_active {
            let (before, after) = query.split_at(cursor_idx);
            format!(" Filter: {before}█{after} ")
        } else {
            format!(" Filter: {query} ")
        };
        let filter_line = Line::from(vec![Span::styled(
            filter_text,
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
        )]);
        f.render_widget(
            Paragraph::new(filter_line),
            Rect::new(inner.x, inner.y, inner.width, 1),
        );
    }

    let body_offset = if show_filter_bar && inner.height >= 2 {
        1u16
    } else {
        0u16
    };
    let body_height = inner.height.saturating_sub(1 + body_offset) as usize;
    let max_scroll = wrapped_body
        .len()
        .saturating_sub(body_height)
        .min(u16::MAX as usize) as u16;
    let scroll_y = help_scroll_offset.min(max_scroll);

    if body_height > 0 {
        f.render_widget(
            Paragraph::new(wrapped_body).scroll((scroll_y, 0)),
            Rect::new(
                inner.x,
                inner.y + body_offset,
                inner.width,
                body_height as u16,
            ),
        );
    }

    let footer_text = if help_filter_active {
        " Type to filter · Enter lock · ↑/↓/Ctrl+N/P scroll · Esc clear"
    } else if !query.is_empty() {
        " / Edit filter · Esc clear · j/k scroll · Esc/q/? close"
    } else if max_scroll > 0 {
        " / Filter · Esc/q/? Close · ↑/↓/j/k/Ctrl+U/D/F/B/g/G Scroll"
    } else {
        " / Filter · Esc, q, or ? to close"
    };
    f.render_widget(
        Paragraph::new(Line::from(Span::styled(
            footer_text,
            Style::default().fg(theme.muted),
        ))),
        Rect::new(inner.x, inner.y + inner.height - 1, inner.width, 1),
    );
    (scroll_y, max_scroll)
}
