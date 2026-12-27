use std::collections::HashSet;

use grein_core::{ExecutionSpan, SpanKind, SpanPhase, EXECUTION_SPAN_SCHEMA_VERSION};
use ratatui::backend::TestBackend;
use ratatui::widgets::Borders;
use ratatui::Terminal;

use super::trace_pane::{
    empty_render_result, file_url_for_path, group_turns, render_trace_pane, TracePaneRenderInput,
    TracePaneRenderResult,
};
use crate::markdown::str_display_width;
use crate::terminal::sanitize_osc8_url;
use crate::theme::{ThemePalette, ThemePreset};

#[allow(clippy::too_many_arguments)]
fn mk_span(
    trace_id: &str,
    span_id: &str,
    parent_span_id: Option<&str>,
    kind: SpanKind,
    name: &str,
    phase: SpanPhase,
    started_at_ms: u64,
    ended_at_ms: Option<u64>,
) -> ExecutionSpan {
    ExecutionSpan {
        schema_version: EXECUTION_SPAN_SCHEMA_VERSION.to_string(),
        trace_id: trace_id.to_string(),
        span_id: span_id.to_string(),
        parent_span_id: parent_span_id.map(str::to_string),
        thread_id: "thread-1".to_string(),
        kind,
        name: name.to_string(),
        phase,
        started_at_ms,
        ended_at_ms,
        input_tokens: None,
        output_tokens: None,
        summary: None,
        detail: None,
        file_paths: Vec::new(),
        exit_code: None,
        error: None,
    }
}

fn render_to_string(
    width: u16,
    height: u16,
    input: TracePaneRenderInput<'_>,
) -> (String, TracePaneRenderResult) {
    let mut term = Terminal::new(TestBackend::new(width, height)).unwrap();
    let mut result = empty_render_result();
    term.draw(|f| result = render_trace_pane(f, f.area(), input))
        .unwrap();
    let buf = term.backend().buffer();
    let mut out = String::new();
    for y in 0..buf.area.height {
        for x in 0..buf.area.width {
            out.push_str(buf[(x, y)].symbol());
        }
        out.push('\n');
    }
    (out, result)
}

fn base_input<'a>(
    thread_title: &'a str,
    spans: &'a [ExecutionSpan],
    expanded_turns: &'a HashSet<String>,
    expanded_subagents: &'a HashSet<String>,
    theme: &'a ThemePalette,
) -> TracePaneRenderInput<'a> {
    TracePaneRenderInput {
        thread_title,
        spans,
        snapshots: &[],
        expanded_turns,
        expanded_subagents,
        selected_row: 0,
        drilldown_open: false,
        scroll_y: 0,
        auto_follow: true,
        ensure_selected_visible: true,
        thread_cwd: Some("/repo".to_string()),
        now_ms: 8_000,
        loading: false,
        capture_lines: false,
        is_focused: true,
        borders: Borders::ALL,
        theme,
    }
}

#[test]
fn renders_waterfall_bars_across_turn_subagent_tool_and_wait_spans() {
    let theme = ThemePalette::from_preset(ThemePreset::TokyoNight);
    let mut t1 = mk_span(
        "tr-1",
        "s-1",
        None,
        SpanKind::Turn,
        "turn",
        SpanPhase::Completed,
        1_000,
        Some(3_000),
    );
    (t1.input_tokens, t1.output_tokens) = (Some(500), Some(120));
    let mut t2 = mk_span(
        "tr-2",
        "s-2",
        None,
        SpanKind::Turn,
        "turn",
        SpanPhase::Running,
        4_000,
        None,
    );
    (t2.input_tokens, t2.output_tokens) = (Some(18_400), Some(2_100));
    let sa = mk_span(
        "tr-2",
        "sa-1",
        Some("s-2"),
        SpanKind::Subagent,
        "Researcher",
        SpanPhase::Completed,
        4_200,
        Some(6_200),
    );
    let mut tool = mk_span(
        "tr-2",
        "tl-1",
        Some("s-2"),
        SpanKind::Tool,
        "Edit",
        SpanPhase::Completed,
        6_200,
        Some(7_000),
    );
    tool.summary = Some("src/lib.rs".to_string());
    let wait = mk_span(
        "tr-2",
        "wt-1",
        Some("s-2"),
        SpanKind::WaitPermission,
        "shell",
        SpanPhase::WaitingPermission,
        7_000,
        None,
    );

    let spans = vec![t1, t2, sa, tool, wait];
    let (expanded_turns, expanded_subagents) =
        (HashSet::from(["tr-2".to_string()]), HashSet::new());
    let (out, _) = render_to_string(
        110,
        18,
        base_input(
            "Refactor Engine",
            &spans,
            &expanded_turns,
            &expanded_subagents,
            &theme,
        ),
    );

    assert!(
        out.contains("Stage · ◈ Trace · Refactor Engine · 2t · 6.0s · READ-ONLY"),
        "{out}"
    );
    assert!(out.contains("FOLLOW · Esc back"), "{out}");
    assert!(
        out.contains("▾ Turn #2 · 4.0s · 18.4k in / 2.1k out · 1 subagent · 1 wait"),
        "{out}"
    );
    assert!(out.contains("▸ Turn #1 · 2.0s · 500 in / 120 out"), "{out}");
    assert!(out.find("Turn #2").unwrap() < out.find("Turn #1").unwrap());
    assert!(out.contains('█') && out.contains('▒') && !out.contains('\u{2716}'));
}

#[test]
fn renders_collapsed_and_expanded_subagent_children() {
    let theme = ThemePalette::from_preset(ThemePreset::TokyoNight);
    let t1 = mk_span(
        "tr-1",
        "s-1",
        None,
        SpanKind::Turn,
        "turn",
        SpanPhase::Completed,
        1_000,
        Some(5_000),
    );
    let sa = mk_span(
        "tr-1",
        "sa-1",
        Some("s-1"),
        SpanKind::Subagent,
        "Explorer",
        SpanPhase::Completed,
        1_200,
        Some(4_500),
    );
    let c1 = mk_span(
        "tr-1",
        "c-1",
        Some("sa-1"),
        SpanKind::Tool,
        "Read",
        SpanPhase::Completed,
        1_300,
        Some(2_000),
    );
    let c2 = mk_span(
        "tr-1",
        "c-2",
        Some("sa-1"),
        SpanKind::Tool,
        "Read",
        SpanPhase::Completed,
        2_100,
        Some(3_000),
    );
    let spans = vec![t1, sa, c1, c2];
    let (expanded_turns, empty_sa) = (HashSet::from(["tr-1".to_string()]), HashSet::new());
    let mut input = base_input("Main", &spans, &expanded_turns, &empty_sa, &theme);
    (input.selected_row, input.auto_follow, input.now_ms) = (1, false, 5_000);

    let (collapsed_out, _) = render_to_string(100, 14, input);
    assert!(
        collapsed_out.contains("▸ Explorer") && collapsed_out.contains("Read(2) ✓"),
        "{collapsed_out}"
    );
    assert!(
        collapsed_out.contains("PAUSED · Esc back")
            && !collapsed_out.contains("└─ Read")
            && !collapsed_out.contains('\u{2716}')
    );

    let expanded_sa = HashSet::from(["sa-1".to_string()]);
    let mut input_exp = base_input("Main", &spans, &expanded_turns, &expanded_sa, &theme);
    (
        input_exp.selected_row,
        input_exp.auto_follow,
        input_exp.now_ms,
    ) = (1, false, 5_000);
    let (expanded_out, _) = render_to_string(100, 14, input_exp);
    assert!(
        expanded_out.contains("▾ Explorer")
            && expanded_out.contains("├─ Read")
            && expanded_out.contains("└─ Read"),
        "{expanded_out}"
    );
    assert!(!expanded_out.contains('\u{2716}'));
}

#[test]
fn renders_compact_drilldown_card_with_truncation_exit_code_and_error() {
    let theme = ThemePalette::from_preset(ThemePreset::TokyoNight);
    let t1 = mk_span(
        "tr-1",
        "s-1",
        None,
        SpanKind::Turn,
        "turn",
        SpanPhase::Failed,
        1_000,
        Some(3_500),
    );
    let mut sh = mk_span(
        "tr-1",
        "sh-1",
        Some("s-1"),
        SpanKind::Shell,
        "cargo test",
        SpanPhase::Failed,
        1_200,
        Some(3_400),
    );
    (sh.input_tokens, sh.output_tokens, sh.exit_code) = (Some(1_200), Some(340), Some(101));
    sh.error = Some("unit test failure".to_string());
    sh.detail = Some(
        (1..=15)
            .map(|i| format!("detail row {i}"))
            .collect::<Vec<_>>()
            .join("\n"),
    );

    let spans = vec![t1, sh];
    let (expanded_turns, empty_sa) = (HashSet::from(["tr-1".to_string()]), HashSet::new());
    let mut input = base_input("Checks", &spans, &expanded_turns, &empty_sa, &theme);
    (input.selected_row, input.drilldown_open, input.now_ms) = (1, true, 4_000);
    let (out, _) = render_to_string(100, 26, input);

    assert!(
        out.contains("shell · cargo test · failed · 2.2s")
            && out.contains("Tokens:    1.2k in / 340 out"),
        "{out}"
    );
    assert!(
        out.contains("Exit code: 101") && out.contains("Error:     unit test failure"),
        "{out}"
    );
    assert!(
        out.contains("detail row 12") && !out.contains("detail row 13"),
        "{out}"
    );
    assert!(out.contains("… +3 more lines · [y] copy full detail") && !out.contains('\u{2716}'));
}

#[test]
fn populates_accurate_file_link_ranges_in_captured_meta() {
    let theme = ThemePalette::from_preset(ThemePreset::TokyoNight);
    let t1 = mk_span(
        "tr-1",
        "s-1",
        None,
        SpanKind::Turn,
        "turn",
        SpanPhase::Completed,
        100,
        Some(600),
    );
    let mut edit = mk_span(
        "tr-1",
        "ed-1",
        Some("s-1"),
        SpanKind::Tool,
        "Edit",
        SpanPhase::Completed,
        150,
        Some(500),
    );
    edit.file_paths = vec![
        "crates/grein-tui/src/lib.rs".to_string(),
        "/workspace/src/main.rs".to_string(),
    ];

    let spans = vec![t1, edit];
    let (expanded_turns, empty_sa) = (HashSet::from(["tr-1".to_string()]), HashSet::new());
    let mut input = base_input("Links", &spans, &expanded_turns, &empty_sa, &theme);
    (
        input.selected_row,
        input.drilldown_open,
        input.capture_lines,
        input.now_ms,
    ) = (1, true, true, 1_000);
    let (_, res) = render_to_string(90, 18, input);

    let plain_lines: Vec<String> = res
        .lines
        .iter()
        .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
        .collect();
    for expected_url in [
        "file:///repo/crates/grein-tui/src/lib.rs",
        "file:///workspace/src/main.rs",
    ] {
        assert!(sanitize_osc8_url(expected_url).is_none());
        let idx = plain_lines
            .iter()
            .position(|l| l.contains(expected_url))
            .expect("file link line missing");
        let col_start =
            str_display_width(&plain_lines[idx][..plain_lines[idx].find(expected_url).unwrap()]);
        let col_end = col_start + str_display_width(expected_url) - 1;
        assert_eq!(res.meta[idx].link_at(col_start), Some(expected_url));
        assert_eq!(res.meta[idx].link_at(col_end), Some(expected_url));
        assert_eq!(res.meta[idx].link_at(col_start.saturating_sub(1)), None);
        assert_eq!(res.meta[idx].link_at(col_end + 1), None);
    }
}

#[test]
fn renders_loading_empty_and_narrow_fallback_safely() {
    let theme = ThemePalette::from_preset(ThemePreset::Ansi);
    let (empty_turns, empty_sa) = (HashSet::new(), HashSet::new());

    let mut loading_input = base_input(
        "Very Long Thread Title That Needs Truncation",
        &[],
        &empty_turns,
        &empty_sa,
        &theme,
    );
    (loading_input.loading, loading_input.is_focused) = (true, false);
    let (loading_out, _) = render_to_string(60, 10, loading_input);
    assert!(
        loading_out.contains("Loading execution trace spans") && !loading_out.contains('\u{2716}')
    );

    let mut empty_input = base_input(
        "Very Long Thread Title",
        &[],
        &empty_turns,
        &empty_sa,
        &theme,
    );
    empty_input.is_focused = false;
    let (empty_out, _) = render_to_string(26, 8, empty_input);
    assert!(empty_out.contains("No execution spans") && !empty_out.contains('\u{2716}'));

    let (zero_out, zero_res) = render_to_string(
        0,
        0,
        base_input("Zero", &[], &empty_turns, &empty_sa, &theme),
    );
    assert!(zero_out.is_empty() && zero_res.inner_rect.is_none());
}

#[test]
fn file_url_for_path_normalizes_encodes_and_rejects_invalid_targets() {
    assert_eq!(
        file_url_for_path("/tmp/100% ok#1.rs", None).as_deref(),
        Some("file:///tmp/100%25%20ok%231.rs")
    );
    assert_eq!(
        file_url_for_path("file:///tmp/100%25%20ok%231.rs", None).as_deref(),
        Some("file:///tmp/100%25%20ok%231.rs")
    );
    assert_eq!(
        file_url_for_path("src/a?b=1.rs", Some("/repo")).as_deref(),
        Some("file:///repo/src/a%3Fb%3D1.rs")
    );
    assert_eq!(file_url_for_path("src/lib.rs", None), None);
    assert_eq!(file_url_for_path("src/lib.rs", Some("relative/cwd")), None);
    assert_eq!(file_url_for_path("", Some("/repo")), None);
    assert_eq!(file_url_for_path(".", Some("/repo")), None);
    assert_eq!(file_url_for_path("./", Some("/repo")), None);
    assert_eq!(file_url_for_path("..", Some("/repo")), None);
    assert_eq!(file_url_for_path("file://", Some("/repo")), None);
    assert_eq!(file_url_for_path("file:///", Some("/repo")), None);
}

#[test]
fn group_turns_sums_child_output_tokens_when_turn_lacks_output_tokens_and_excludes_extra_turns() {
    let mut t_primary = mk_span(
        "tr-1",
        "t-1",
        None,
        SpanKind::Turn,
        "turn",
        SpanPhase::Completed,
        100,
        Some(500),
    );
    t_primary.input_tokens = Some(500);
    t_primary.output_tokens = None;
    let t_extra = mk_span(
        "tr-1",
        "t-extra",
        None,
        SpanKind::Turn,
        "extra turn",
        SpanPhase::Completed,
        200,
        Some(400),
    );
    let mut tool = mk_span(
        "tr-1",
        "tl-1",
        Some("t-1"),
        SpanKind::Tool,
        "Edit",
        SpanPhase::Completed,
        150,
        Some(300),
    );
    (tool.input_tokens, tool.output_tokens) = (Some(999), Some(42));
    let spans = vec![t_primary, t_extra, tool];
    let groups = group_turns(&spans, 1_000);
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0].input_tokens, 500);
    assert_eq!(groups[0].output_tokens, 42);
    assert_eq!(groups[0].direct_children.len(), 1);
    assert_eq!(groups[0].direct_children[0].span_id, "tl-1");
}
