use std::collections::HashSet;

use grein_core::{
    ExecutionSpan, NodeId, SnapshotBackend, SnapshotDiffSummary, SnapshotId, SnapshotTrigger,
    SpanKind, SpanPhase, ThreadId, WorkspaceSnapshot, EXECUTION_SPAN_SCHEMA_VERSION,
};
use ratatui::backend::TestBackend;
use ratatui::widgets::Borders;
use ratatui::Terminal;
use unicode_width::UnicodeWidthStr;

use super::snapshots_pane::{render_snapshots_timeline_with_list, SnapshotsPaneRenderResult};
use super::trace_pane::{render_trace_pane, TracePaneRenderInput, TracePaneRenderResult};
use crate::app::{
    ArmedSnapshotAction, ArmedSnapshotActionKind, SnapshotDiffMode, SnapshotsTimelineState,
};
use crate::theme::{ThemePalette, ThemePreset};

fn buffer_text(terminal: &Terminal<TestBackend>) -> String {
    let buf = terminal.backend().buffer();
    let mut out = String::new();
    for y in 0..buf.area.height {
        let mut x = 0u16;
        while x < buf.area.width {
            let sym = buf[(x, y)].symbol();
            out.push_str(sym);
            let w = UnicodeWidthStr::width(sym).max(1) as u16;
            x = x.saturating_add(w);
        }
        out.push('\n');
    }
    out
}

fn make_snapshot(
    thread_id: ThreadId,
    trigger: SnapshotTrigger,
    label: Option<&str>,
    tool_name: Option<&str>,
    pinned: bool,
    created_at_ms: i64,
) -> WorkspaceSnapshot {
    WorkspaceSnapshot {
        id: SnapshotId::new_v7(),
        thread_id,
        node_id: Some(NodeId::new_v7()),
        turn_id: Some("tr-1".to_string()),
        tool_call_id: tool_name.map(|_| "call-1".to_string()),
        tool_name: tool_name.map(str::to_string),
        trigger,
        label: label.map(str::to_string),
        workspace_root: "/repo".to_string(),
        worktree_path: "/repo".to_string(),
        backend: SnapshotBackend::GitTree,
        git_ref: Some("refs/grein/snapshots/1".to_string()),
        commit_oid: Some("abc1234def5678".to_string()),
        tree_oid: Some("111222333".to_string()),
        base_head_oid: Some("000999".to_string()),
        base_branch: Some("feat/time-travel-🦀".to_string()),
        shadow_path: None,
        files_changed: 2,
        insertions: 18,
        deletions: 4,
        pinned,
        created_at_ms,
    }
}

fn empty_timeline(thread_id: &str) -> SnapshotsTimelineState {
    SnapshotsTimelineState {
        thread_id: thread_id.to_string(),
        selected_row: 0,
        selected_snapshot_id: None,
        scroll_y: 0,
        max_scroll: 0,
        ensure_selected_visible: true,
        hit_map: Vec::new(),
        diff_preview: None,
        diff_loading: None,
        diff_mode: SnapshotDiffMode::VsLive,
        diff_from_id: None,
        diff_compare_to: None,
        diff_request_seq: 0,
        diff_in_flight_request_id: None,
        diff_error: None,
        diff_error_pair: None,
        diff_scroll_y: 0,
        diff_max_scroll: 0,
        diff_viewport_height: None,
        diff_box_collapsed: false,
        show_diff: false,
        armed_action: None,
        last_clicked_id: None,
    }
}

#[test]
fn renders_all_triggers_pins_utf8_stats_and_responsive_breakpoints() {
    let tid = ThreadId::new_v7();
    let now_ms = 1_700_000_060_000u64;
    let snaps = vec![
        make_snapshot(
            tid,
            SnapshotTrigger::TurnStart,
            Some("Turn 1 日本語"),
            None,
            true,
            1_700_000_055_000,
        ),
        make_snapshot(
            tid,
            SnapshotTrigger::PreEdit,
            None,
            Some("write_file"),
            false,
            1_700_000_030_000,
        ),
        make_snapshot(
            tid,
            SnapshotTrigger::Manual,
            Some("Before refactor"),
            None,
            true,
            1_700_000_000_000,
        ),
        make_snapshot(
            tid,
            SnapshotTrigger::PreRestore,
            Some("Safety"),
            None,
            false,
            1_699_996_400_000,
        ),
        make_snapshot(
            tid,
            SnapshotTrigger::RaceFork,
            Some("Racer #1"),
            None,
            false,
            1_699_913_600_000,
        ),
    ];
    let theme = ThemePalette::from_preset(ThemePreset::TokyoNight);
    let mut tl = empty_timeline(&tid.to_string());
    tl.selected_snapshot_id = Some(snaps[0].id);

    let mut term = Terminal::new(TestBackend::new(112, 24)).unwrap();
    let mut res = SnapshotsPaneRenderResult {
        scroll_y: 0,
        max_scroll: 0,
        inner_rect: None,
        hit_map: Vec::new(),
        diff_scroll_y: None,
        diff_max_scroll: None,
        diff_viewport_height: None,
    };
    term.draw(|f| {
        res = render_snapshots_timeline_with_list(
            f,
            f.area(),
            "Main Agent",
            &snaps,
            &tl,
            Borders::ALL,
            true,
            Some("Stage"),
            0,
            now_ms,
            &theme,
        );
    })
    .unwrap();
    let screen = buffer_text(&term);

    assert!(
        screen.contains("Stage · ⟲ Time-Travel Snapshots"),
        "{screen}"
    );
    assert!(screen.contains("SNAPSHOTS · TIMELINE"), "{screen}");
    assert!(screen.contains("Turn"), "{screen}");
    assert!(screen.contains("Edit"), "{screen}");
    assert!(screen.contains("Manual"), "{screen}");
    assert!(screen.contains("Safety"), "{screen}");
    assert!(screen.contains("Fork"), "{screen}");
    assert!(screen.contains("📌"), "{screen}");
    assert!(screen.contains("Turn 1 日本語"), "{screen}");
    assert!(screen.contains("write_file"), "{screen}");
    assert!(screen.contains("+18 -4 (2f)"), "{screen}");
    assert!(screen.contains("feat/time-travel-🦀"), "{screen}");
    assert!(!screen.contains('\u{2716}'));
    assert_eq!(res.hit_map.len(), 5);
    assert_eq!(res.hit_map[0].snapshot_id, snaps[0].id);
    assert_eq!(res.max_scroll, 0);

    for (w, h) in [
        (96, 20),
        (80, 18),
        (64, 16),
        (48, 12),
        (28, 7),
        (100, 5),
        (0, 0),
    ] {
        let mut narrow = Terminal::new(TestBackend::new(w, h)).unwrap();
        narrow
            .draw(|f| {
                let _ = render_snapshots_timeline_with_list(
                    f,
                    f.area(),
                    "Main Agent",
                    &snaps,
                    &tl,
                    Borders::ALL,
                    false,
                    None,
                    1,
                    now_ms,
                    &theme,
                );
            })
            .unwrap();
        let text = buffer_text(&narrow);
        assert!(!text.contains('\u{2716}'));
    }
}

#[test]
fn renders_inline_diff_states_empty_state_and_arming_confirmations() {
    let tid = ThreadId::new_v7();
    let snap = make_snapshot(
        tid,
        SnapshotTrigger::Manual,
        Some("CP 1"),
        None,
        false,
        1_700_000_000_000,
    );
    let theme = ThemePalette::from_preset(ThemePreset::TokyoNight);

    // Empty state
    let empty_tl = empty_timeline(&tid.to_string());
    let mut term = Terminal::new(TestBackend::new(90, 18)).unwrap();
    term.draw(|f| {
        let _ = render_snapshots_timeline_with_list(
            f,
            f.area(),
            "Main",
            &[],
            &empty_tl,
            Borders::ALL,
            true,
            None,
            0,
            1_700_000_010_000,
            &theme,
        );
    })
    .unwrap();
    let empty_screen = buffer_text(&term);
    assert!(
        empty_screen.contains("No checkpoints captured yet"),
        "{empty_screen}"
    );

    // Loading diff
    let mut tl = empty_timeline(&tid.to_string());
    tl.show_diff = true;
    tl.diff_loading = Some(snap.id);
    term.draw(|f| {
        let _ = render_snapshots_timeline_with_list(
            f,
            f.area(),
            "Main",
            std::slice::from_ref(&snap),
            &tl,
            Borders::ALL,
            true,
            None,
            2,
            1_700_000_010_000,
            &theme,
        );
    })
    .unwrap();
    let loading_screen = buffer_text(&term);
    assert!(
        loading_screen.contains("Loading snapshot diff"),
        "{loading_screen}"
    );

    // Empty diff
    tl.diff_loading = None;
    tl.diff_preview = Some(SnapshotDiffSummary {
        snapshot_id: snap.id,
        compare_to_snapshot_id: None,
        files_changed: 0,
        insertions: 0,
        deletions: 0,
        diff_text: String::new(),
        truncated: false,
    });
    term.draw(|f| {
        let _ = render_snapshots_timeline_with_list(
            f,
            f.area(),
            "Main",
            std::slice::from_ref(&snap),
            &tl,
            Borders::ALL,
            true,
            None,
            0,
            1_700_000_010_000,
            &theme,
        );
    })
    .unwrap();
    let no_diff_screen = buffer_text(&term);
    assert!(
        no_diff_screen.contains("Identical to live workspace (no changes since this snapshot)"),
        "{no_diff_screen}"
    );

    // Colorized diff + scroll
    tl.diff_preview = Some(SnapshotDiffSummary {
        snapshot_id: snap.id,
        compare_to_snapshot_id: None,
        files_changed: 1,
        insertions: 2,
        deletions: 1,
        diff_text: "diff --git a/a.rs b/a.rs\n@@ -1,2 +1,3 @@\n-old line\n+new line\n+extra line"
            .to_string(),
        truncated: true,
    });
    tl.diff_scroll_y = 1;
    term.draw(|f| {
        let _ = render_snapshots_timeline_with_list(
            f,
            f.area(),
            "Main",
            std::slice::from_ref(&snap),
            &tl,
            Borders::ALL,
            true,
            None,
            0,
            1_700_000_010_000,
            &theme,
        );
    })
    .unwrap();
    let diff_screen = buffer_text(&term);
    assert!(diff_screen.contains("@@ -1,2 +1,3 @@"), "{diff_screen}");
    assert!(diff_screen.contains("+new line"), "{diff_screen}");
    assert!(diff_screen.contains("-old line"), "{diff_screen}");

    // Armed confirmations
    for (kind, expected) in [
        (
            ArmedSnapshotActionKind::RewindAndFork,
            "Confirm Rewind & Fork",
        ),
        (
            ArmedSnapshotActionKind::RestoreFilesOnly,
            "Confirm In-Place Restore (saves safety checkpoint)?",
        ),
        (
            ArmedSnapshotActionKind::RestoreWithConversation,
            "Confirm Restore Files + Conversation?",
        ),
    ] {
        tl.armed_action = Some(ArmedSnapshotAction {
            snapshot_id: snap.id,
            kind,
        });
        term.draw(|f| {
            let _ = render_snapshots_timeline_with_list(
                f,
                f.area(),
                "Main",
                std::slice::from_ref(&snap),
                &tl,
                Borders::ALL,
                true,
                None,
                0,
                1_700_000_010_000,
                &theme,
            );
        })
        .unwrap();
        let armed_screen = buffer_text(&term);
        assert!(armed_screen.contains(expected), "{armed_screen}");
        assert!(
            armed_screen.contains("[y] Yes / [n] Cancel"),
            "{armed_screen}"
        );
        assert!(!armed_screen.contains('\u{2716}'));
    }
}

#[test]
fn trace_pane_renders_checkpoint_badges_and_drilldown_card_safely() {
    let tid = ThreadId::new_v7();
    let turn_snap = make_snapshot(
        tid,
        SnapshotTrigger::TurnStart,
        Some("Before turn"),
        None,
        false,
        1_000,
    );
    let mut tool_snap = make_snapshot(
        tid,
        SnapshotTrigger::PreEdit,
        None,
        Some("Edit"),
        false,
        1_200,
    );
    tool_snap.tool_call_id = Some("call-edit-1".to_string());
    let snaps = vec![turn_snap, tool_snap];

    let turn_span = ExecutionSpan {
        schema_version: EXECUTION_SPAN_SCHEMA_VERSION.to_string(),
        trace_id: "tr-1".to_string(),
        span_id: "s-1".to_string(),
        parent_span_id: None,
        thread_id: tid.to_string(),
        kind: SpanKind::Turn,
        name: "turn".to_string(),
        phase: SpanPhase::Completed,
        started_at_ms: 1_000,
        ended_at_ms: Some(3_000),
        input_tokens: Some(400),
        output_tokens: Some(120),
        summary: None,
        detail: None,
        file_paths: Vec::new(),
        exit_code: None,
        error: None,
    };
    let tool_span = ExecutionSpan {
        schema_version: EXECUTION_SPAN_SCHEMA_VERSION.to_string(),
        trace_id: "tr-1".to_string(),
        span_id: "call-edit-1".to_string(),
        parent_span_id: Some("s-1".to_string()),
        thread_id: tid.to_string(),
        kind: SpanKind::Tool,
        name: "Edit".to_string(),
        phase: SpanPhase::Completed,
        started_at_ms: 1_200,
        ended_at_ms: Some(2_400),
        input_tokens: None,
        output_tokens: None,
        summary: Some("src/very_long_filename_that_must_truncate_cleanly.rs".to_string()),
        detail: Some("edited file".to_string()),
        file_paths: Vec::new(),
        exit_code: None,
        error: None,
    };
    let spans = vec![turn_span, tool_span];
    let expanded_turns = HashSet::from(["tr-1".to_string()]);
    let empty_sa = HashSet::new();
    let theme = ThemePalette::from_preset(ThemePreset::TokyoNight);

    let mut term = Terminal::new(TestBackend::new(96, 18)).unwrap();
    let mut res = TracePaneRenderResult {
        scroll_y: 0,
        max_scroll: 0,
        inner_rect: None,
        lines: std::sync::Arc::new(Vec::new()),
        meta: std::sync::Arc::new(Vec::new()),
    };
    term.draw(|f| {
        res = render_trace_pane(
            f,
            f.area(),
            TracePaneRenderInput {
                thread_title: "Main",
                spans: &spans,
                snapshots: &snaps,
                expanded_turns: &expanded_turns,
                expanded_subagents: &empty_sa,
                selected_row: 1,
                drilldown_open: true,
                scroll_y: 0,
                auto_follow: false,
                ensure_selected_visible: true,
                thread_cwd: Some("/repo".to_string()),
                now_ms: 4_000,
                loading: false,
                capture_lines: true,
                is_focused: true,
                borders: Borders::ALL,
                theme: &theme,
            },
        );
    })
    .unwrap();
    let screen = buffer_text(&term);
    assert!(screen.contains("· ⟲"), "{screen}");
    assert!(screen.contains("Checkpoint:"), "{screen}");
    assert!(screen.contains("[f] fork · [s] timeline"), "{screen}");
    assert!(!screen.contains('\u{2716}'));
    assert!(res.inner_rect.is_some());

    // Narrow width: ensure no overflow or panic
    let mut narrow = Terminal::new(TestBackend::new(54, 12)).unwrap();
    narrow
        .draw(|f| {
            let _ = render_trace_pane(
                f,
                f.area(),
                TracePaneRenderInput {
                    thread_title: "Main",
                    spans: &spans,
                    snapshots: &snaps,
                    expanded_turns: &expanded_turns,
                    expanded_subagents: &empty_sa,
                    selected_row: 1,
                    drilldown_open: false,
                    scroll_y: 0,
                    auto_follow: false,
                    ensure_selected_visible: true,
                    thread_cwd: None,
                    now_ms: 4_000,
                    loading: false,
                    capture_lines: false,
                    is_focused: true,
                    borders: Borders::ALL,
                    theme: &theme,
                },
            );
        })
        .unwrap();
    let narrow_screen = buffer_text(&narrow);
    assert!(narrow_screen.contains("⟲"), "{narrow_screen}");
    assert!(!narrow_screen.contains('\u{2716}'));
}

#[test]
fn renders_diff_mode_hints_errors_and_height_thresholds() {
    let tid = ThreadId::new_v7();
    let s_new = make_snapshot(
        tid,
        SnapshotTrigger::Manual,
        Some("New"),
        None,
        false,
        2_000,
    );
    let s_old = make_snapshot(
        tid,
        SnapshotTrigger::TurnStart,
        Some("Old"),
        None,
        false,
        1_000,
    );
    let snaps = vec![s_new.clone(), s_old.clone()];
    let theme = ThemePalette::from_preset(ThemePreset::TokyoNight);

    // Earliest snapshot in VsPrevious mode shows earliest-snapshot hint
    let mut tl = empty_timeline(&tid.to_string());
    tl.show_diff = true;
    tl.diff_mode = SnapshotDiffMode::VsPrevious;
    tl.selected_snapshot_id = Some(s_old.id);
    tl.selected_row = 1;
    let mut term = Terminal::new(TestBackend::new(96, 18)).unwrap();
    term.draw(|f| {
        let _ = render_snapshots_timeline_with_list(
            f,
            f.area(),
            "Main",
            &snaps,
            &tl,
            Borders::ALL,
            true,
            None,
            0,
            3_000,
            &theme,
        );
    })
    .unwrap();
    let earliest = buffer_text(&term);
    assert!(earliest.contains("Diff vs Previous Snapshot"), "{earliest}");
    assert!(earliest.contains("Earliest snapshot"), "{earliest}");

    // Inline error renders inside diff box
    tl.diff_mode = SnapshotDiffMode::VsLive;
    tl.diff_error = Some("git exploded".to_string());
    term.draw(|f| {
        let _ = render_snapshots_timeline_with_list(
            f,
            f.area(),
            "Main",
            &snaps,
            &tl,
            Borders::ALL,
            true,
            None,
            0,
            3_000,
            &theme,
        );
    })
    .unwrap();
    let err_screen = buffer_text(&term);
    assert!(
        err_screen.contains("Diff error: git exploded"),
        "{err_screen}"
    );

    // VsLive empty diff with has_previous=true hints to press Tab
    tl.diff_error = None;
    tl.selected_snapshot_id = Some(s_new.id);
    tl.selected_row = 0;
    tl.diff_preview = Some(SnapshotDiffSummary {
        snapshot_id: s_new.id,
        compare_to_snapshot_id: None,
        files_changed: 0,
        insertions: 0,
        deletions: 0,
        diff_text: String::new(),
        truncated: false,
    });
    term.draw(|f| {
        let _ = render_snapshots_timeline_with_list(
            f,
            f.area(),
            "Main",
            &snaps,
            &tl,
            Borders::ALL,
            true,
            None,
            0,
            3_000,
            &theme,
        );
    })
    .unwrap();
    let vs_live_empty = buffer_text(&term);
    assert!(
        vs_live_empty.contains("Identical to live workspace — press Tab"),
        "{vs_live_empty}"
    );

    // Non-zero stats with empty diff text shows binary/mode-only message
    tl.diff_preview = Some(SnapshotDiffSummary {
        snapshot_id: s_new.id,
        compare_to_snapshot_id: None,
        files_changed: 3,
        insertions: 0,
        deletions: 0,
        diff_text: String::new(),
        truncated: false,
    });
    term.draw(|f| {
        let _ = render_snapshots_timeline_with_list(
            f,
            f.area(),
            "Main",
            &snaps,
            &tl,
            Borders::ALL,
            true,
            None,
            0,
            3_000,
            &theme,
        );
    })
    .unwrap();
    let bin_screen = buffer_text(&term);
    assert!(
        bin_screen.contains("Binary or mode-only changes (3 files)"),
        "{bin_screen}"
    );

    // Total height 14 (inner.height == 12) renders a non-blank diff box
    tl.diff_preview = Some(SnapshotDiffSummary {
        snapshot_id: s_new.id,
        compare_to_snapshot_id: None,
        files_changed: 1,
        insertions: 1,
        deletions: 0,
        diff_text: "+visible line".to_string(),
        truncated: false,
    });
    let mut term_14 = Terminal::new(TestBackend::new(96, 14)).unwrap();
    let mut res_14 = SnapshotsPaneRenderResult {
        scroll_y: 0,
        max_scroll: 0,
        inner_rect: None,
        hit_map: Vec::new(),
        diff_scroll_y: None,
        diff_max_scroll: None,
        diff_viewport_height: None,
    };
    term_14
        .draw(|f| {
            res_14 = render_snapshots_timeline_with_list(
                f,
                f.area(),
                "Main",
                &snaps,
                &tl,
                Borders::ALL,
                true,
                None,
                0,
                3_000,
                &theme,
            );
        })
        .unwrap();
    let screen_14 = buffer_text(&term_14);
    assert!(
        res_14.diff_viewport_height.is_some_and(|h| h > 0),
        "{screen_14}"
    );
    assert!(screen_14.contains("+visible line"), "{screen_14}");

    // Total height 12 (inner.height == 10) renders the height hint
    let mut term_12 = Terminal::new(TestBackend::new(96, 12)).unwrap();
    term_12
        .draw(|f| {
            let _ = render_snapshots_timeline_with_list(
                f,
                f.area(),
                "Main",
                &snaps,
                &tl,
                Borders::ALL,
                true,
                None,
                0,
                3_000,
                &theme,
            );
        })
        .unwrap();
    let screen_12 = buffer_text(&term_12);
    assert!(
        screen_12.contains("Diff preview needs >=12 rows"),
        "{screen_12}"
    );
}
