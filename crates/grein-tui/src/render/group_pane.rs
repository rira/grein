use std::collections::{HashSet, VecDeque};

use crate::app::tower_rows::{TowerFilter, TowerScope};
use crate::app::{is_generic_agent_placeholder, shorten_terminal_cwd_with_home, AppState};
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Borders, Paragraph};
use ratatui::Frame;

use super::chrome::SPINNER_FRAMES;
use super::layout::{rounded_block_styled, theme_text_style, themed_border_style};
use super::live_phase::resolve_live_thread_phase;
use super::tower_pane;

pub(super) fn push_diff_stat_spans(
    spans: &mut Vec<Span<'static>>,
    prefix: &str,
    added: usize,
    deleted: usize,
    bg: Option<Color>,
    bold: bool,
    theme: &crate::theme::ThemePalette,
) {
    if added == 0 && deleted == 0 {
        return;
    }
    let apply_style = |mut style: Style| -> Style {
        if let Some(bg_color) = bg {
            style = style.bg(bg_color);
        }
        if bold {
            style = style.add_modifier(Modifier::BOLD);
        }
        style
    };
    if !prefix.is_empty() {
        spans.push(Span::styled(
            prefix.to_string(),
            apply_style(Style::default().fg(theme.muted)),
        ));
    }
    spans.push(Span::styled(
        format!("+{added}"),
        apply_style(Style::default().fg(theme.diff_add)),
    ));
    spans.push(Span::styled(" ", apply_style(Style::default())));
    spans.push(Span::styled(
        format!("-{deleted}"),
        apply_style(Style::default().fg(theme.diff_del)),
    ));
}

#[allow(clippy::too_many_arguments)]
pub(super) fn format_agent_pane_title_with_badge(
    state: &AppState,
    theme: &crate::theme::ThemePalette,
    display_thread_id: &str,
    is_preview: bool,
    is_pinned: bool,
    slot_badge: Option<&str>,
    home_dir: Option<&str>,
    initial_cwd: Option<&str>,
) -> Line<'static> {
    let vis = &state.ui_prefs.chrome_visibility;
    let raw_title = state
        .thread_store
        .threads
        .iter()
        .find(|t| t.id == display_thread_id)
        .map(|t| t.title.as_str())
        .unwrap_or("Agent");
    let parts = state.display_parts_for_with_home(display_thread_id, raw_title, home_dir, false);
    let meta = state.thread_store.thread_meta.get(display_thread_id);

    let mut label = if vis.header_show_project {
        let remote = meta
            .and_then(|m| m.git_remote.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let resolved_cwd = crate::app::effective_thread_workspace_path(meta)
            .map(|p| shorten_terminal_cwd_with_home(p, home_dir))
            .or_else(|| {
                let is_root = meta.is_none_or(|m| m.parent_thread_id.is_none());
                if !is_preview && is_root {
                    initial_cwd.map(|p| shorten_terminal_cwd_with_home(p, home_dir))
                } else {
                    None
                }
            });
        let location = remote.or(resolved_cwd);

        match (parts.custom_name.as_deref(), location.as_deref()) {
            (Some(name), Some(loc)) if loc != name => format!("[{name}] · {loc}"),
            (Some(name), Some(_)) => format!("[{name}]"),
            (Some(name), None)
                if !is_generic_agent_placeholder(&parts.auto_label)
                    && !parts.auto_label.is_empty()
                    && parts.auto_label != name =>
            {
                format!("[{name}] · {}", parts.auto_label)
            }
            (Some(name), None) => format!("[{name}]"),
            (None, Some(loc)) => loc.to_string(),
            (None, None) => parts.auto_label,
        }
    } else if let Some(name) = parts.custom_name.as_deref() {
        format!("[{name}]")
    } else if !is_generic_agent_placeholder(&parts.auto_label) && !parts.auto_label.is_empty() {
        parts.auto_label
    } else {
        "Agent".to_string()
    };

    if vis.header_show_branch {
        if let Some(branch) = meta
            .and_then(|m| m.git_branch.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            label.push_str(&format!(" · ⎇ {branch}"));
        }
    }

    if vis.header_show_model_mode {
        if let Some((model_opt, mode_opt, _)) =
            state.thread_store.thread_agent_meta.get(display_thread_id)
        {
            let mode = mode_opt
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("agent"));
            let model = model_opt
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("default"));
            match (mode, model) {
                (Some(md), Some(m)) => label.push_str(&format!(" · {md}/{m}")),
                (Some(md), None) => label.push_str(&format!(" · {md}")),
                (None, Some(m)) => label.push_str(&format!(" · {m}")),
                (None, None) => {}
            }
        }
    }

    let split_matches = if state.split.is_split() {
        state.split.focused_thread_id() == Some(display_thread_id)
            && display_thread_id == state.active_thread_id()
    } else {
        display_thread_id == state.active_thread_id()
    };
    let pane_focused = !is_preview
        && state.interaction.focused_pane != crate::app::PaneFocus::Tree
        && split_matches;
    let badge_prefix = if let Some(badge) = slot_badge {
        format!("{badge} · ")
    } else if is_pinned {
        "📌 ".to_string()
    } else {
        String::new()
    };
    let badge_style = Style::default()
        .fg(if pane_focused {
            theme.accent
        } else {
            theme.accent_secondary
        })
        .add_modifier(Modifier::BOLD);
    let title_style = if pane_focused {
        theme_text_style(theme).add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(theme.muted)
    };
    let mut spans = vec![Span::raw(" ")];
    if !badge_prefix.is_empty() {
        spans.push(Span::styled(badge_prefix, badge_style));
    }
    spans.push(Span::styled(format!("✦ {label}"), title_style));
    if is_preview {
        spans.push(Span::styled(" (Preview)", Style::default().fg(theme.muted)));
    }
    if let Some(m) = meta.filter(|m| m.git_added > 0 || m.git_deleted > 0) {
        push_diff_stat_spans(
            &mut spans,
            " · ",
            m.git_added,
            m.git_deleted,
            None,
            false,
            theme,
        );
    }
    let phase = resolve_live_thread_phase(state, display_thread_id);
    let spin = SPINNER_FRAMES[(state.tick_count as usize / 2) % SPINNER_FRAMES.len()];
    if let Some((badge_text, badge_color, badge_bold)) = phase.header_badge(spin, theme) {
        spans.push(Span::styled(" · ", Style::default().fg(theme.muted)));
        let mut style = Style::default().fg(badge_color);
        if badge_bold {
            style = style.add_modifier(Modifier::BOLD);
        }
        spans.push(Span::styled(badge_text, style));
    }
    spans.push(Span::raw(" "));
    Line::from(spans)
}

pub(super) fn format_grein_sidebar_footer(state: &AppState) -> String {
    let groups = state
        .thread_store
        .threads
        .iter()
        .filter(|t| state.is_group_thread(&t.id))
        .count();
    let shells = state
        .thread_store
        .threads
        .iter()
        .filter(|t| state.is_terminal_thread(&t.id))
        .count();
    let agents = state
        .thread_store
        .threads
        .len()
        .saturating_sub(shells + groups);
    let agent_word = if agents == 1 { "agent" } else { "agents" };
    let shell_word = if shells == 1 { "shell" } else { "shells" };
    if groups > 0 {
        let group_word = if groups == 1 { "group" } else { "groups" };
        format!("{groups} {group_word} · {agents} {agent_word} · {shells} {shell_word}")
    } else {
        format!("{agents} {agent_word} · {shells} {shell_word}")
    }
}

pub(super) struct GroupPaneOptions<'a> {
    pub group_id: &'a str,
    pub is_preview: bool,
    pub focused: bool,
    pub borders: Borders,
    pub slot_badge: Option<&'a str>,
    pub home_dir: Option<&'a str>,
}

pub(super) struct GroupPaneRenderResult {
    pub(super) inner_rect: Option<Rect>,
    pub(super) max_scroll: usize,
    pub(super) scroll_y: usize,
}

pub(super) fn render_group_pane(
    f: &mut Frame,
    area: Rect,
    state: &AppState,
    theme: &crate::theme::ThemePalette,
    mut opts: GroupPaneOptions<'_>,
) -> GroupPaneRenderResult {
    opts.borders = if state.ui_prefs.sidebar_hidden {
        Borders::TOP | Borders::BOTTOM
    } else {
        Borders::ALL
    };
    render_group_pane_with_borders(f, area, state, theme, opts)
}

fn count_descendant_groups(state: &AppState, group_id: &str) -> usize {
    let mut visited = HashSet::new();
    let mut queue = VecDeque::new();
    let mut groups = 0usize;
    visited.insert(group_id.to_string());
    queue.push_back(group_id.to_string());
    while let Some(current) = queue.pop_front() {
        for meta in state.thread_store.thread_meta.values() {
            if meta.parent_thread_id.as_deref() != Some(current.as_str()) {
                continue;
            }
            if !state.thread_store.contains_thread(&meta.thread_id) {
                continue;
            }
            if !visited.insert(meta.thread_id.clone()) {
                continue;
            }
            queue.push_back(meta.thread_id.clone());
            if meta.kind == grein_core::ThreadKind::Group {
                groups += 1;
            }
        }
    }
    groups
}

fn primary_error_line(raw: &str) -> Option<&str> {
    let first = raw.lines().map(str::trim).find(|l| !l.is_empty())?;
    let stripped = first.strip_prefix("Error:").map(str::trim).unwrap_or(first);
    (!stripped.is_empty()).then_some(stripped)
}

fn group_error_banner_text<'a>(state: &'a AppState, group_id: &str) -> &'a str {
    if let Some(msg) = state
        .thread_store
        .thread_blocks
        .get(group_id)
        .and_then(|tb| {
            tb.blocks.iter().rev().find_map(|block| match block {
                crate::transcript::TranscriptBlock::ErrorNotice { message } => {
                    primary_error_line(message)
                }
                _ => None,
            })
        })
    {
        return msg;
    }
    if let Some(transcript) = state.thread_store.thread_transcripts.get(group_id) {
        if let Some(err_line) = transcript
            .lines()
            .rev()
            .map(str::trim)
            .find(|l| l.starts_with("Error:"))
        {
            let stripped = err_line
                .strip_prefix("Error:")
                .map(str::trim)
                .unwrap_or(err_line);
            if !stripped.is_empty() {
                return stripped;
            }
        }
        if let Some(last) = transcript
            .lines()
            .rev()
            .map(str::trim)
            .find(|l| !l.is_empty())
        {
            let stripped = last.strip_prefix("Error:").map(str::trim).unwrap_or(last);
            if !stripped.is_empty() {
                return stripped;
            }
        }
    }
    "An error occurred"
}

pub(super) fn render_group_pane_with_borders(
    f: &mut Frame,
    area: Rect,
    state: &AppState,
    theme: &crate::theme::ThemePalette,
    opts: GroupPaneOptions<'_>,
) -> GroupPaneRenderResult {
    let GroupPaneOptions {
        group_id,
        is_preview,
        focused,
        borders,
        slot_badge,
        home_dir,
    } = opts;
    if area.width == 0 || area.height == 0 {
        return GroupPaneRenderResult {
            inner_rect: None,
            max_scroll: 0,
            scroll_y: 0,
        };
    }
    let raw_title = state
        .thread_store
        .threads
        .iter()
        .find(|t| t.id == group_id)
        .map(|t| t.title.as_str())
        .unwrap_or("Group");
    let group_label = state.display_title_for_with_home(group_id, raw_title, home_dir);
    let badge_prefix = slot_badge.map_or_else(String::new, |b| format!("{b} · "));
    let title_badge_style = Style::default()
        .fg(if focused {
            theme.accent
        } else {
            theme.accent_secondary
        })
        .add_modifier(Modifier::BOLD);
    let title_text_style = if focused {
        theme_text_style(theme).add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(theme.muted)
    };
    let snapshot = state
        .build_current_tower_snapshot(&TowerScope::Group(group_id.to_string()), TowerFilter::All);
    let attention_children = snapshot.attention_count;
    let busy_children = snapshot.active_count;

    let mut title_spans = vec![Span::raw(" ")];
    if !badge_prefix.is_empty() {
        title_spans.push(Span::styled(badge_prefix, title_badge_style));
    }
    title_spans.push(Span::styled(
        format!("Group Overview: {group_label}"),
        title_text_style,
    ));
    if is_preview {
        title_spans.push(Span::styled(" (Preview)", Style::default().fg(theme.muted)));
    }
    if attention_children > 0 {
        title_spans.push(Span::styled(" · ", Style::default().fg(theme.muted)));
        title_spans.push(Span::styled(
            format!("⚠ {attention_children} attention"),
            Style::default()
                .fg(theme.warning)
                .add_modifier(Modifier::BOLD),
        ));
    } else if busy_children > 0 {
        title_spans.push(Span::styled(" · ", Style::default().fg(theme.muted)));
        title_spans.push(Span::styled(
            format!("● {busy_children} active"),
            Style::default().fg(theme.accent),
        ));
    }
    title_spans.push(Span::raw(" "));
    let title = Line::from(title_spans);

    let child_groups = count_descendant_groups(state, group_id);
    let child_shells = snapshot.rows.iter().filter(|r| r.is_terminal).count();
    let child_agents = snapshot.rows.len().saturating_sub(child_shells);

    let agent_word = if child_agents == 1 { "agent" } else { "agents" };
    let shell_word = if child_shells == 1 { "shell" } else { "shells" };
    let mut summary_text = format!("{child_agents} {agent_word} · {child_shells} {shell_word}");
    if child_groups > 0 {
        let group_word = if child_groups == 1 { "group" } else { "groups" };
        summary_text.push_str(&format!(" · {child_groups} {group_word}"));
    }

    let mut lines = Vec::new();
    if state
        .thread_store
        .thread_statuses
        .get(group_id)
        .map(String::as_str)
        == Some("error")
    {
        let banner_text = group_error_banner_text(state, group_id);
        lines.push(Line::from(vec![
            Span::styled(
                " ⚠ Error: ",
                Style::default()
                    .fg(theme.error)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(banner_text.to_string(), Style::default().fg(theme.error)),
        ]));
    }
    lines.extend([
        Line::from(vec![
            Span::styled(" Group: ", Style::default().fg(theme.muted)),
            Span::styled(
                group_label,
                Style::default()
                    .fg(theme.accent)
                    .add_modifier(Modifier::BOLD),
            ),
        ]),
        Line::from(vec![
            Span::styled(" Contains: ", Style::default().fg(theme.muted)),
            Span::styled(summary_text, theme_text_style(theme)),
        ]),
    ]);
    if state.is_depth_zero_thread(group_id)
        && (state.has_named_profiles() || state.effective_thread_profile(group_id) != "default")
    {
        let prof_name = state.effective_thread_profile(group_id);
        let (badge, tone, prompt_on_enter) = state.profile_display_meta(group_id, &prof_name);
        let badge_color = super::profile_modal::badge_tone_color(tone.as_deref(), theme);
        let prof_summary = state
            .ui_prefs
            .profiles
            .iter()
            .find(|p| p.name.eq_ignore_ascii_case(&prof_name));
        let mut prof_spans = vec![Span::styled(" Profile: ", Style::default().fg(theme.muted))];
        if prof_name != "default" {
            prof_spans.push(Span::styled(
                format!("[{badge}] "),
                Style::default()
                    .fg(badge_color)
                    .add_modifier(Modifier::BOLD),
            ));
        }
        let mut details = vec![prof_name];
        if let Some(summary) = prof_summary {
            if !summary.backend.trim().is_empty() {
                details.push(summary.backend.clone());
            }
            details.push(format!("{} mcp", summary.mcp_count));
        }
        details.push(if prompt_on_enter {
            "guarded (prompt on enter)".to_string()
        } else {
            "direct".to_string()
        });
        prof_spans.push(Span::styled(details.join(" · "), theme_text_style(theme)));
        lines.push(Line::from(prof_spans));
    }

    let mut block =
        rounded_block_styled(theme, borders, themed_border_style(theme, focused)).title(title);
    let inner = block.inner(area);
    let inner_rect = (inner.width > 0 && inner.height > 0).then_some(inner);
    let inner_w = inner.width.max(1) as usize;

    lines.extend([
        Line::default(),
        Line::from(Span::styled(
            " Fleet:",
            Style::default()
                .fg(theme.muted)
                .add_modifier(Modifier::BOLD),
        )),
    ]);
    lines.extend(tower_pane::render_group_fleet_lines(
        &snapshot, inner_w, theme,
    ));

    lines.push(Line::default());
    lines.push(Line::from(Span::styled(
        " Quick keys:",
        Style::default()
            .fg(theme.muted)
            .add_modifier(Modifier::BOLD),
    )));
    lines.push(Line::from(Span::styled(
        "   [a] Agent · [s] Shell · [:] Palette",
        theme_text_style(theme),
    )));
    lines.push(Line::from(Span::styled(
        "   [r] rename · [d] delete · [Space] fold · [Enter] open/fold · [z] zoom",
        Style::default().fg(theme.muted),
    )));

    let (wrapped, _) = crate::markdown::wrap_styled_lines_plain_with_meta(lines, inner_w);
    let max_scroll = wrapped.len().saturating_sub(inner.height as usize);
    let scroll_y = state
        .thread_store
        .thread_viewports
        .get(group_id)
        .map_or(0, |vp| {
            if vp.auto_scroll() {
                max_scroll
            } else {
                vp.scroll_offset().min(max_scroll)
            }
        });
    if max_scroll > 0 {
        let scroll_hint = format!(" [scroll {}/{} · PgUp/Dn] ", scroll_y, max_scroll);
        block = block.title_bottom(
            Line::from(Span::styled(scroll_hint, Style::default().fg(theme.muted))).right_aligned(),
        );
    }
    let start = scroll_y.min(wrapped.len());
    let end = start
        .saturating_add(inner.height as usize)
        .min(wrapped.len());
    let visible: Vec<Line<'static>> = wrapped[start..end].to_vec();
    f.render_widget(Paragraph::new(visible).block(block), area);
    GroupPaneRenderResult {
        inner_rect,
        max_scroll,
        scroll_y,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{App, ThreadItem};
    use crate::engine_port::ThreadMeta;
    use crate::theme::ThemePalette;
    use grein_core::ThreadKind;
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    #[test]
    fn group_error_banner_uses_primary_line_of_latest_error_notice_and_falls_back_to_transcript() {
        let mut app = App::default();
        app.thread_store.replace_threads(vec![ThreadItem {
            id: "g1".to_string(),
            title: "Ops".to_string(),
            custom_name: None,
            anchors: Vec::new(),
        }]);
        app.thread_store.thread_meta.insert(
            "g1".to_string(),
            ThreadMeta {
                thread_id: "g1".to_string(),
                kind: ThreadKind::Group,
                ..ThreadMeta::default()
            },
        );
        app.thread_store
            .thread_statuses
            .insert("g1".to_string(), "error".to_string());
        app.thread_store
            .thread_blocks
            .entry("g1".to_string())
            .or_default()
            .push_error("Primary failure\nsecond detail line\nlast stack frame");

        let theme = ThemePalette::default();
        let mut term = Terminal::new(TestBackend::new(80, 18)).unwrap();
        term.draw(|f| {
            render_group_pane_with_borders(
                f,
                f.area(),
                &app,
                &theme,
                GroupPaneOptions {
                    group_id: "g1",
                    is_preview: false,
                    focused: true,
                    borders: Borders::ALL,
                    slot_badge: None,
                    home_dir: None,
                },
            );
        })
        .unwrap();
        let buf = term.backend().buffer();
        let screen: String = (0..buf.area.height)
            .map(|y| {
                (0..buf.area.width)
                    .map(|x| buf[(x, y)].symbol())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(screen.contains("Error: Primary failure"), "{screen}");
        assert!(!screen.contains("last stack frame"), "{screen}");

        app.thread_store.thread_blocks.remove("g1");
        app.thread_store.thread_transcripts.insert(
            "g1".to_string(),
            "intro\nError: Fallback failure\ntrailing noise".to_string(),
        );
        assert_eq!(group_error_banner_text(&app, "g1"), "Fallback failure");
    }

    #[test]
    fn count_descendant_groups_ignores_stale_meta_entries() {
        let mut app = App::default();
        app.thread_store.replace_threads(vec![
            ThreadItem {
                id: "g1".to_string(),
                title: "G1".to_string(),
                custom_name: None,
                anchors: Vec::new(),
            },
            ThreadItem {
                id: "g-live".to_string(),
                title: "Live".to_string(),
                custom_name: None,
                anchors: Vec::new(),
            },
        ]);
        app.thread_store.thread_meta.insert(
            "g1".to_string(),
            ThreadMeta {
                thread_id: "g1".to_string(),
                kind: ThreadKind::Group,
                ..ThreadMeta::default()
            },
        );
        app.thread_store.thread_meta.insert(
            "g-live".to_string(),
            ThreadMeta {
                thread_id: "g-live".to_string(),
                parent_thread_id: Some("g1".to_string()),
                kind: ThreadKind::Group,
                ..ThreadMeta::default()
            },
        );
        app.thread_store.thread_meta.insert(
            "g-stale".to_string(),
            ThreadMeta {
                thread_id: "g-stale".to_string(),
                parent_thread_id: Some("g1".to_string()),
                kind: ThreadKind::Group,
                ..ThreadMeta::default()
            },
        );
        assert_eq!(count_descendant_groups(&app, "g1"), 1);
    }
}
