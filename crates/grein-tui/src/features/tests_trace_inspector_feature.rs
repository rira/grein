use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use grein_core::model::ThreadId;
use grein_core::{
    ExecutionSpan, SnapshotBackend, SnapshotId, SnapshotTrigger, SpanKind, SpanPhase,
    WorkspaceSnapshot, EXECUTION_SPAN_SCHEMA_VERSION,
};
use ratatui::backend::TestBackend;
use ratatui::layout::Rect;
use ratatui::Terminal;

use crate::app::AppAction;
use crate::keymap::Keymap;
use crate::theme::ThemePalette;

use super::host::FeatureHost;
use super::keybinds::verify_descriptor_collisions;
use super::spi::{
    FeatureId, FeatureKind, HostEffect, HostView, KeyScope, NoticeKind, StageFeatureComponent,
};
use super::trace_inspector::{
    TraceDisplayRow, TraceInspectorFeature, TRACE_INSPECTOR_DESCRIPTOR,
};

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn ctrl_key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::CONTROL)
}

fn host_view<'a>(
    theme: &'a ThemePalette,
    keymap: &'a Keymap,
    has_pane_selection: bool,
) -> HostView<'a> {
    HostView {
        active_thread_id: "thread-1",
        active_is_group: false,
        active_is_terminal: false,
        is_split: false,
        stage_focused: true,
        has_active_modal: false,
        has_pane_selection,
        has_copyable_selection: false,
        theme,
        keymap,
        half_page_lines: 10,
        full_page_lines: 20,
        last_frame_area: Some(Rect::new(0, 0, 100, 30)),
    }
}

#[allow(clippy::too_many_arguments)]
fn make_span(
    span_id: &str,
    trace_id: &str,
    parent_span_id: Option<&str>,
    kind: SpanKind,
    name: &str,
    started_at_ms: u64,
    ended_at_ms: Option<u64>,
) -> ExecutionSpan {
    ExecutionSpan {
        schema_version: EXECUTION_SPAN_SCHEMA_VERSION.to_string(),
        span_id: span_id.to_string(),
        trace_id: trace_id.to_string(),
        thread_id: "thread-1".to_string(),
        parent_span_id: parent_span_id.map(str::to_string),
        kind,
        phase: if ended_at_ms.is_some() {
            SpanPhase::Completed
        } else {
            SpanPhase::Running
        },
        name: name.to_string(),
        started_at_ms,
        ended_at_ms,
        summary: Some(format!("{name} summary")),
        detail: Some(format!("{name} detail")),
        input_tokens: Some(12),
        output_tokens: Some(24),
        exit_code: None,
        error: None,
        file_paths: vec!["src/lib.rs".to_string()],
    }
}

fn make_snapshot(
    thread_id: ThreadId,
    turn_id: Option<&str>,
    tool_call_id: Option<&str>,
    created_at_ms: i64,
) -> WorkspaceSnapshot {
    WorkspaceSnapshot {
        id: SnapshotId::new_v7(),
        thread_id,
        node_id: None,
        turn_id: turn_id.map(str::to_string),
        tool_call_id: tool_call_id.map(str::to_string),
        tool_name: tool_call_id.map(|_| "Edit".to_string()),
        trigger: SnapshotTrigger::PreEdit,
        label: Some("pre-edit".to_string()),
        workspace_root: "/tmp/repo".to_string(),
        worktree_path: "/tmp/repo".to_string(),
        backend: SnapshotBackend::GitTree,
        git_ref: Some("refs/grein/snapshots/1".to_string()),
        commit_oid: Some("abc123".to_string()),
        tree_oid: Some("def456".to_string()),
        base_head_oid: Some("000111".to_string()),
        base_branch: Some("main".to_string()),
        shadow_path: None,
        files_changed: 1,
        insertions: 4,
        deletions: 1,
        pinned: false,
        created_at_ms,
    }
}

#[test]
fn descriptor_has_expected_metadata_commands_and_zero_collisions() {
    assert_eq!(TRACE_INSPECTOR_DESCRIPTOR.id, FeatureId::TraceInspector);
    assert_eq!(TRACE_INSPECTOR_DESCRIPTOR.slug, "trace");
    assert_eq!(TRACE_INSPECTOR_DESCRIPTOR.name, "Trace Inspector");
    assert_eq!(TRACE_INSPECTOR_DESCRIPTOR.kind, FeatureKind::StageView);
    assert!(TRACE_INSPECTOR_DESCRIPTOR
        .commands
        .iter()
        .any(|c| c.name == "trace" && c.aliases.contains(&"waterfall")));
    for kb in TRACE_INSPECTOR_DESCRIPTOR.keybinds {
        assert_eq!(kb.scope, KeyScope::FeatureView(FeatureId::TraceInspector));
    }
    assert!(verify_descriptor_collisions(&[&TRACE_INSPECTOR_DESCRIPTOR]).is_ok());

    let mut host = FeatureHost::new();
    host.register_stage(Box::new(TraceInspectorFeature::new()))
        .expect("trace inspector stage registers cleanly");
    assert!(host.verify_keybinds().is_ok());
    assert_eq!(
        host.resolve_command("trace").map(|(d, _)| d.id),
        Some(FeatureId::TraceInspector)
    );
    assert_eq!(
        host.resolve_command("/waterfall").map(|(d, _)| d.id),
        Some(FeatureId::TraceInspector)
    );
}

#[test]
fn row_navigation_expand_collapse_and_scroll_bounds() {
    let theme = ThemePalette::default();
    let keymap = Keymap::default();
    let view = host_view(&theme, &keymap, false);

    let mut feature = TraceInspectorFeature::new();
    feature.open("thread-1", "Main", Some("/tmp/repo".to_string()));
    assert!(feature.is_active());

    feature.set_spans(
        "thread-1",
        vec![
            make_span("t1", "tr-1", None, SpanKind::Turn, "Turn 1", 10, Some(20)),
            make_span("t2", "tr-2", None, SpanKind::Turn, "Turn 2", 30, Some(90)),
            make_span(
                "subagent:sa-1",
                "tr-2",
                Some("t2"),
                SpanKind::Subagent,
                "Explorer",
                35,
                Some(80),
            ),
            make_span(
                "tool:tl-1",
                "tr-2",
                Some("subagent:sa-1"),
                SpanKind::Tool,
                "Read",
                40,
                Some(50),
            ),
        ],
    );

    let state = feature.state().unwrap();
    assert!(!state.loading);
    assert!(state.expanded_turns.contains("tr-2"));
    assert!(!state.expanded_turns.contains("tr-1"));
    assert_eq!(state.selected_row, 0);

    // Move down to subagent row and expand it
    assert!(feature.on_key(key(KeyCode::Down), &view).handled);
    assert_eq!(feature.state().unwrap().selected_row, 1);
    assert!(feature.on_key(key(KeyCode::Right), &view).handled);
    assert!(feature
        .state()
        .unwrap()
        .expanded_subagents
        .contains("subagent:sa-1"));

    // Move down to child tool row, open drilldown via Right, close via Left, step to parent via Left
    assert!(feature.on_key(key(KeyCode::Char('j')), &view).handled);
    assert_eq!(feature.state().unwrap().selected_row, 2);
    assert!(feature.on_key(key(KeyCode::Char('l')), &view).handled);
    assert!(feature.state().unwrap().drilldown_open);
    assert!(feature.on_key(key(KeyCode::Char('h')), &view).handled);
    assert!(!feature.state().unwrap().drilldown_open);
    assert!(feature.on_key(key(KeyCode::Left), &view).handled);
    assert_eq!(feature.state().unwrap().selected_row, 1);

    // Collapse subagent via Left, then jump bottom/top
    assert!(feature.on_key(key(KeyCode::Left), &view).handled);
    assert!(!feature
        .state()
        .unwrap()
        .expanded_subagents
        .contains("subagent:sa-1"));
    assert!(feature.on_key(key(KeyCode::End), &view).handled);
    let rows = feature.state().unwrap().display_rows();
    assert_eq!(
        feature.state().unwrap().selected_row,
        rows.len().saturating_sub(1)
    );
    assert!(matches!(
        rows.last(),
        Some(TraceDisplayRow::TurnHeader(t)) if t.trace_id == "tr-1"
    ));
    assert!(feature.on_key(key(KeyCode::Home), &view).handled);
    assert_eq!(feature.state().unwrap().selected_row, 0);

    // Scroll bounds clamping
    feature.apply_layout(6, 0);
    feature.on_key(key(KeyCode::PageDown), &view);
    assert_eq!(feature.state().unwrap().scroll_y, 6);
    assert!(!feature.state().unwrap().auto_follow);
    feature.on_key(ctrl_key(KeyCode::Char('u')), &view);
    assert_eq!(feature.state().unwrap().scroll_y, 0);
    feature.on_key(ctrl_key(KeyCode::Char('f')), &view);
    assert_eq!(feature.state().unwrap().scroll_y, 6);
    feature.on_key(ctrl_key(KeyCode::Char('b')), &view);
    assert_eq!(feature.state().unwrap().scroll_y, 0);
}

#[test]
fn snapshot_jump_rewind_notice_copy_and_export_effects() {
    let theme = ThemePalette::default();
    let keymap = Keymap::default();
    let view = host_view(&theme, &keymap, false);

    let tid = ThreadId::new_v7();
    let snap = make_snapshot(tid, Some("tr-1"), Some("tl-1"), 500);

    let mut feature = TraceInspectorFeature::new();
    feature.open("thread-1", "Main", Some("/tmp/repo".to_string()));
    feature.set_spans(
        "thread-1",
        vec![
            make_span("t1", "tr-1", None, SpanKind::Turn, "Turn 1", 10, Some(60)),
            make_span(
                "tool:tl-1",
                "tr-1",
                Some("t1"),
                SpanKind::Tool,
                "Edit",
                20,
                Some(50),
            ),
        ],
    );

    // Without snapshots loaded, 'f' emits informational notice
    let no_snap = feature.on_key(key(KeyCode::Char('f')), &view);
    assert!(no_snap.effects.contains(&HostEffect::ShowNotice {
        kind: NoticeKind::Info,
        message: "No snapshot recorded for this step — press s to inspect timeline".to_string(),
        detail: None,
    }));

    // With snapshot matching tool:tl-1, 'f' queues RewindAndForkSnapshot and 's' opens Snapshots
    feature.set_snapshots(vec![snap.clone()]);
    feature.on_key(key(KeyCode::Down), &view);
    let fork_out = feature.on_key(key(KeyCode::Char('f')), &view);
    assert!(fork_out.effects.contains(&HostEffect::QueueAction(
        AppAction::RewindAndForkSnapshot {
            snapshot_id: snap.id,
            title: None,
        }
    )));

    let snap_out = feature.on_key(key(KeyCode::Char('s')), &view);
    assert!(snap_out
        .effects
        .contains(&HostEffect::OpenFeature(FeatureId::TimeTravelSnapshots)));

    // Copy and export emit HostEffects
    let copy_out = feature.on_key(key(KeyCode::Char('y')), &view);
    assert!(copy_out.effects.iter().any(|e| matches!(
        e,
        HostEffect::CopyText { label: "trace span", text } if text.contains("Edit")
    )));

    let export_out = feature.on_key(key(KeyCode::Char('e')), &view);
    assert!(export_out.effects.iter().any(|e| matches!(
        e,
        HostEffect::QueueAction(AppAction::ExportExecutionTrace { path, spans })
            if path.starts_with("/tmp/repo") && spans.len() == 2
    )));

    // Unrecognized key emits read-only warning notice
    let ro_out = feature.on_key(key(KeyCode::Char('x')), &view);
    assert!(ro_out.effects.contains(&HostEffect::ShowNotice {
        kind: NoticeKind::Warning,
        message: "Trace inspector is read-only — press Esc to return".to_string(),
        detail: None,
    }));
}

#[test]
fn esc_cascade_quit_close_mouse_and_render_with_feature_host() {
    let theme = ThemePalette::default();
    let keymap = Keymap::default();
    let view_no_sel = host_view(&theme, &keymap, false);
    let view_with_sel = host_view(&theme, &keymap, true);

    let mut feature = TraceInspectorFeature::new();
    feature.open("thread-1", "Main", Some("/tmp/repo".to_string()));
    feature.set_spans(
        "thread-1",
        vec![
            make_span("t1", "tr-1", None, SpanKind::Turn, "Turn 1", 10, Some(60)),
            make_span(
                "subagent:sa-1",
                "tr-1",
                Some("t1"),
                SpanKind::Subagent,
                "Explorer",
                20,
                Some(50),
            ),
        ],
    );

    // Render into TestBackend
    let backend = TestBackend::new(100, 20);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|f| {
            let area = f.area();
            feature.render(f, area, &view_no_sel);
        })
        .unwrap();
    assert!(!feature.state().unwrap().ensure_selected_visible);

    // Mouse left press clears selection; scroll updates scroll_y
    let press_out = feature.on_mouse(
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 5,
            row: 5,
            modifiers: KeyModifiers::NONE,
        },
        &view_no_sel,
    );
    assert_eq!(press_out.effects, vec![HostEffect::ClearPaneSelection]);

    feature.apply_layout(8, 0);
    let scroll_down = feature.on_mouse(
        MouseEvent {
            kind: MouseEventKind::ScrollDown,
            column: 5,
            row: 5,
            modifiers: KeyModifiers::NONE,
        },
        &view_no_sel,
    );
    assert!(scroll_down.handled);
    assert_eq!(feature.state().unwrap().scroll_y, 3);
    let scroll_up = feature.on_mouse(
        MouseEvent {
            kind: MouseEventKind::ScrollUp,
            column: 5,
            row: 5,
            modifiers: KeyModifiers::NONE,
        },
        &view_no_sel,
    );
    assert!(scroll_up.handled);
    assert_eq!(feature.state().unwrap().scroll_y, 0);

    // Esc cascade: selection -> drilldown -> CloseSelf
    assert!(feature.on_key(key(KeyCode::Enter), &view_with_sel).handled);
    assert!(feature.state().unwrap().drilldown_open);

    let esc1 = feature.on_key(key(KeyCode::Esc), &view_with_sel);
    assert!(esc1.effects.contains(&HostEffect::ClearPaneSelection));
    assert!(feature.state().unwrap().drilldown_open);
    assert!(!esc1.effects.contains(&HostEffect::CloseSelf));

    let esc2 = feature.on_key(key(KeyCode::Esc), &view_no_sel);
    assert!(!feature.state().unwrap().drilldown_open);
    assert!(!esc2.effects.contains(&HostEffect::CloseSelf));
    assert!(feature.is_active());

    let esc3 = feature.on_key(key(KeyCode::Esc), &view_no_sel);
    assert!(esc3.effects.contains(&HostEffect::CloseSelf));
    assert!(!feature.is_active());

    // 'q' emits CloseSelf and deactivates feature
    feature.open("thread-1", "Main", None);
    assert!(feature.is_active());
    let quit_out = feature.on_key(key(KeyCode::Char('q')), &view_no_sel);
    assert!(quit_out.effects.contains(&HostEffect::CloseSelf));
    assert!(!feature.is_active());

    // 'g' emits CloseSelf and deactivates feature
    feature.open("thread-1", "Main", None);
    let jump_out = feature.on_key(key(KeyCode::Char('g')), &view_no_sel);
    assert!(jump_out.effects.contains(&HostEffect::CloseSelf));
    assert!(!feature.is_active());

    // FeatureHost dispatch integration
    let mut host = FeatureHost::new();
    let mut registered = TraceInspectorFeature::new();
    registered.open("thread-1", "Main", None);
    host.register_stage(Box::new(registered)).unwrap();
    assert!(host.has_active_stage());
    let (id, out) = host
        .dispatch_stage_key(key(KeyCode::Char('q')), &view_no_sel)
        .expect("active trace stage receives key");
    assert_eq!(id, FeatureId::TraceInspector);
    assert!(out.effects.contains(&HostEffect::CloseSelf));
    assert!(!host.has_active_stage());
}
