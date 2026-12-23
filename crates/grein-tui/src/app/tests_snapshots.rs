use std::collections::BTreeMap;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseEvent, MouseEventKind};
use grein_core::model::{NodeId, ThreadId};
use grein_core::prefs::DISABLED_STAGE_VIEWS_KEY;
use grein_core::{
    ExecutionSpan, SnapshotBackend, SnapshotDiffSummary, SnapshotId, SnapshotTrigger, SpanKind,
    SpanPhase, ThreadKind, WorkspaceSnapshot, EXECUTION_SPAN_SCHEMA_VERSION,
};
use ratatui::layout::{Position, Rect};

use super::*;
use crate::engine_port::{HydratedSession, HydratedThread, ThreadMeta, TuiEngineEvent};
use crate::runner::{apply_engine_event, apply_hydrated_session, rebuild_tree_nodes};
use crate::stage_views::StageViewId;

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn shift_key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::SHIFT)
}

fn ctrl_key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::CONTROL)
}

fn make_thread(id: &str, title: &str) -> ThreadItem {
    ThreadItem {
        id: id.to_string(),
        title: title.to_string(),
        custom_name: None,
        anchors: Vec::new(),
    }
}

fn make_meta(id: &str, kind: ThreadKind) -> ThreadMeta {
    ThreadMeta {
        thread_id: id.to_string(),
        kind,
        ..ThreadMeta::default()
    }
}

fn make_snapshot(
    thread_id: ThreadId,
    turn_id: Option<&str>,
    tool_call_id: Option<&str>,
    node_id: Option<NodeId>,
    trigger: SnapshotTrigger,
    label: Option<&str>,
    created_at_ms: i64,
) -> WorkspaceSnapshot {
    WorkspaceSnapshot {
        id: SnapshotId::new_v7(),
        thread_id,
        node_id,
        turn_id: turn_id.map(str::to_string),
        tool_call_id: tool_call_id.map(str::to_string),
        tool_name: tool_call_id.map(|_| "write_file".to_string()),
        trigger,
        label: label.map(str::to_string),
        workspace_root: "/tmp/repo".to_string(),
        worktree_path: "/tmp/repo".to_string(),
        backend: SnapshotBackend::GitTree,
        git_ref: Some("refs/grein/snapshots/1".to_string()),
        commit_oid: Some("abc123".to_string()),
        tree_oid: Some("def456".to_string()),
        base_head_oid: Some("000111".to_string()),
        base_branch: Some("main".to_string()),
        shadow_path: None,
        files_changed: 2,
        insertions: 10,
        deletions: 3,
        pinned: trigger == SnapshotTrigger::Manual,
        created_at_ms,
    }
}

fn make_span(
    span_id: &str,
    trace_id: &str,
    parent_span_id: Option<&str>,
    kind: SpanKind,
    name: &str,
    started_at_ms: u64,
) -> ExecutionSpan {
    ExecutionSpan {
        schema_version: EXECUTION_SPAN_SCHEMA_VERSION.to_string(),
        span_id: span_id.to_string(),
        trace_id: trace_id.to_string(),
        thread_id: "t1".to_string(),
        parent_span_id: parent_span_id.map(str::to_string),
        kind,
        phase: SpanPhase::Completed,
        name: name.to_string(),
        started_at_ms,
        ended_at_ms: Some(started_at_ms + 10),
        summary: None,
        detail: None,
        input_tokens: None,
        output_tokens: None,
        exit_code: None,
        error: None,
        file_paths: Vec::new(),
    }
}

#[test]
fn stage_view_id_snapshots_descriptor_and_prefs_opt_out() {
    assert_eq!(
        StageViewId::ALL,
        [
            StageViewId::ControlTower,
            StageViewId::RaceScorecard,
            StageViewId::Snapshots
        ]
    );
    assert_eq!(StageViewId::Snapshots.slug(), "snapshots");
    let desc = StageViewId::Snapshots.descriptor();
    assert_eq!(desc.slug, "snapshots");
    assert_eq!(desc.badge, "SNAPSHOTS · TIMELINE");
    assert_eq!(
        desc.footer_hint,
        "f fork · r restore · R +conv · p pin · d diff · s save · Esc close"
    );

    let mut app = App::new();
    let tid = ThreadId::new_v7();
    let t_str = tid.to_string();
    let t2_str = ThreadId::new_v7().to_string();
    app.thread_store.threads = vec![make_thread(&t_str, "Main"), make_thread(&t2_str, "Second")];
    app.thread_store
        .thread_meta
        .insert(t_str.clone(), make_meta(&t_str, ThreadKind::Agent));
    app.thread_store
        .thread_meta
        .insert(t2_str.clone(), make_meta(&t2_str, ThreadKind::Agent));
    app.thread_store.active_thread_id = t_str.clone();

    let mut ui = BTreeMap::new();
    ui.insert(DISABLED_STAGE_VIEWS_KEY.to_string(), "snapshots".to_string());
    app.sync_stage_views_from_ui_prefs(&ui);
    assert!(!app.interaction.stage_views.is_enabled(StageViewId::Snapshots));

    app.open_snapshots_timeline(Some(&t_str), None);
    assert!(!app.is_snapshots_visible());
    assert!(app.interaction.status_notice.is_some());

    ui.insert(DISABLED_STAGE_VIEWS_KEY.to_string(), String::new());
    app.sync_stage_views_from_ui_prefs(&ui);
    app.open_snapshots_timeline(Some(&t_str), None);
    assert!(app.is_snapshots_visible());
    assert_eq!(app.active_stage_view(), Some(StageViewId::Snapshots));

    ui.insert(DISABLED_STAGE_VIEWS_KEY.to_string(), "timeline".to_string());
    app.sync_stage_views_from_ui_prefs(&ui);
    assert!(!app.is_snapshots_visible());
}

#[test]
fn snapshots_timeline_nav_diff_arm_confirm_and_dismiss() {
    let mut app = App::new();
    let tid = ThreadId::new_v7();
    let t_str = tid.to_string();
    let t2_str = ThreadId::new_v7().to_string();
    app.thread_store.threads = vec![make_thread(&t_str, "Main"), make_thread(&t2_str, "Pinned")];
    app.thread_store
        .thread_meta
        .insert(t_str.clone(), make_meta(&t_str, ThreadKind::Agent));
    app.thread_store
        .thread_meta
        .insert(t2_str.clone(), make_meta(&t2_str, ThreadKind::Agent));
    app.thread_store.active_thread_id = t_str.clone();
    app.split.pin_next_available(&t2_str).expect("pin t2");
    app.split.sync_active_selection(&t_str);

    let s_old = make_snapshot(
        tid,
        Some("tr-1"),
        None,
        None,
        SnapshotTrigger::TurnStart,
        Some("old"),
        100,
    );
    let s_mid = make_snapshot(
        tid,
        Some("tr-2"),
        Some("call-1"),
        None,
        SnapshotTrigger::PreEdit,
        Some("mid"),
        200,
    );
    let s_new = make_snapshot(
        tid,
        Some("tr-3"),
        None,
        None,
        SnapshotTrigger::Manual,
        Some("new"),
        300,
    );
    app.apply_snapshots_loaded(&t_str, vec![s_old.clone(), s_new.clone(), s_mid.clone()]);

    app.open_snapshots_timeline(Some(&t_str), None);
    assert!(app.is_snapshots_visible());
    assert!(app.is_focused_snapshots_active());
    assert!(app.pending_actions.iter().any(|a| matches!(
        a,
        AppAction::ListSnapshots { thread_id } if thread_id == &t_str
    )));
    app.pending_actions.clear();

    // Newest-first ordering: s_new (0), s_mid (1), s_old (2)
    let list = app.active_snapshots_list();
    assert_eq!(list.len(), 3);
    assert_eq!(list[0].id, s_new.id);
    assert_eq!(list[1].id, s_mid.id);
    assert_eq!(list[2].id, s_old.id);
    assert_eq!(
        app.interaction.snapshots_timeline.as_ref().unwrap().selected_snapshot_id,
        Some(s_new.id)
    );

    assert!(app.handle_key_event(key(KeyCode::Char('j'))));
    assert_eq!(
        app.interaction.snapshots_timeline.as_ref().unwrap().selected_snapshot_id,
        Some(s_mid.id)
    );
    assert!(app.handle_key_event(key(KeyCode::End)));
    assert_eq!(
        app.interaction.snapshots_timeline.as_ref().unwrap().selected_snapshot_id,
        Some(s_old.id)
    );
    assert!(app.handle_key_event(key(KeyCode::Home)));
    assert_eq!(
        app.interaction.snapshots_timeline.as_ref().unwrap().selected_snapshot_id,
        Some(s_new.id)
    );
    assert!(app.handle_key_event(key(KeyCode::Down)));
    assert_eq!(
        app.interaction.snapshots_timeline.as_ref().unwrap().selected_snapshot_id,
        Some(s_mid.id)
    );

    // Toggle diff preview ON -> queues PreviewSnapshotDiff
    assert!(app.handle_key_event(key(KeyCode::Char('d'))));
    {
        let tl = app.interaction.snapshots_timeline.as_ref().unwrap();
        assert!(tl.show_diff);
        assert_eq!(tl.diff_loading, Some(s_mid.id));
    }
    assert!(matches!(
        app.pending_actions.pop_front(),
        Some(AppAction::PreviewSnapshotDiff {
            snapshot_id,
            compare_to: None,
            ..
        }) if snapshot_id == s_mid.id
    ));

    app.apply_snapshot_diff_loaded(SnapshotDiffSummary {
        snapshot_id: s_mid.id,
        compare_to_snapshot_id: None,
        files_changed: 1,
        insertions: 2,
        deletions: 1,
        diff_text: "+line\n-old".to_string(),
        truncated: false,
    });
    assert!(app
        .interaction
        .snapshots_timeline
        .as_ref()
        .unwrap()
        .diff_preview
        .is_some());

    // Scroll diff while show_diff is open
    assert!(app.handle_key_event(ctrl_key(KeyCode::Char('d'))));
    assert!(app.interaction.snapshots_timeline.as_ref().unwrap().diff_scroll_y > 0);
    assert!(app.handle_key_event(ctrl_key(KeyCode::Char('u'))));
    assert_eq!(app.interaction.snapshots_timeline.as_ref().unwrap().diff_scroll_y, 0);

    // Arm fork with 'f', disarm with 'n', then close diff with 'n'
    assert!(app.handle_key_event(key(KeyCode::Char('f'))));
    assert_eq!(
        app.interaction
            .snapshots_timeline
            .as_ref()
            .unwrap()
            .armed_action,
        Some(ArmedSnapshotAction {
            snapshot_id: s_mid.id,
            kind: ArmedSnapshotActionKind::RewindAndFork,
        })
    );
    assert!(app.handle_key_event(key(KeyCode::Char('n'))));
    assert!(app
        .interaction
        .snapshots_timeline
        .as_ref()
        .unwrap()
        .armed_action
        .is_none());
    assert!(app.interaction.snapshots_timeline.as_ref().unwrap().show_diff);

    assert!(app.handle_key_event(key(KeyCode::Char('n'))));
    assert!(!app.interaction.snapshots_timeline.as_ref().unwrap().show_diff);
    assert!(app.is_snapshots_visible());

    // Arm and confirm 'r' (files only), 'R' (with conversation), Enter (fork), and 's' (checkpoint)
    assert!(app.handle_key_event(key(KeyCode::Char('r'))));
    assert!(app.handle_key_event(key(KeyCode::Char('y'))));
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::RestoreSnapshot {
            snapshot_id: s_mid.id,
            restore_conversation: false,
        })
    );

    assert!(app.handle_key_event(shift_key(KeyCode::Char('R'))));
    assert!(app.handle_key_event(key(KeyCode::Char('y'))));
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::RestoreSnapshot {
            snapshot_id: s_mid.id,
            restore_conversation: true,
        })
    );

    assert!(app.handle_key_event(key(KeyCode::Enter)));
    assert!(app.handle_key_event(key(KeyCode::Char('y'))));
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::RewindAndForkSnapshot {
            snapshot_id: s_mid.id,
            title: None,
        })
    );

    assert!(app.handle_key_event(key(KeyCode::Char('s'))));
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::CreateSnapshot {
            thread_id: t_str.clone(),
            label: None,
            pinned: true,
        })
    );

    // Esc closes timeline and restores focus to Composer in split mode
    assert!(app.handle_key_event(key(KeyCode::Esc)));
    assert!(!app.is_snapshots_visible());
    assert!(!app.should_quit());
    assert_eq!(app.interaction.focused_pane, FocusedPane::Composer);

    // 'q' closes timeline directly without quitting app
    app.open_snapshots_timeline(Some(&t_str), None);
    assert!(app.is_snapshots_visible());
    assert!(app.handle_key_event(key(KeyCode::Char('q'))));
    assert!(!app.is_snapshots_visible());
    assert!(!app.should_quit());
}

#[test]
fn hidden_layout_preserves_snapshots_scroll_and_hit_map_and_mouse_click() {
    let mut app = App::new();
    let tid = ThreadId::new_v7();
    let t_str = tid.to_string();
    let t2_str = ThreadId::new_v7().to_string();
    app.thread_store.threads = vec![make_thread(&t_str, "Main"), make_thread(&t2_str, "Second")];
    app.thread_store
        .thread_meta
        .insert(t_str.clone(), make_meta(&t_str, ThreadKind::Agent));
    app.thread_store
        .thread_meta
        .insert(t2_str.clone(), make_meta(&t2_str, ThreadKind::Agent));
    app.thread_store.active_thread_id = t_str.clone();
    rebuild_tree_nodes(&mut app);

    let s1 = make_snapshot(tid, None, None, None, SnapshotTrigger::Manual, None, 100);
    let s2 = make_snapshot(tid, None, None, None, SnapshotTrigger::Manual, None, 200);
    app.apply_snapshots_loaded(&t_str, vec![s1.clone(), s2.clone()]);
    app.open_snapshots_timeline(Some(&t_str), None);
    app.pending_actions.clear();

    app.apply_snapshots_layout(
        Some(9),
        4,
        vec![SnapshotHitRow {
            screen_y: 6,
            snapshot_id: s1.id,
        }],
        None,
        None,
        None,
    );

    // Hidden frame (max_scroll = None) preserves scroll_y, max_scroll, and hit_map
    app.apply_snapshots_layout(None, 0, Vec::new(), None, None, None);
    let tl = app.interaction.snapshots_timeline.as_ref().unwrap();
    assert_eq!(tl.max_scroll, 9);
    assert_eq!(tl.scroll_y, 4);
    assert_eq!(tl.hit_map.len(), 1);

    // Single click selects s1; double click toggles diff
    assert!(app.handle_snapshots_timeline_press(Position::new(10, 6)));
    assert_eq!(
        app.interaction.snapshots_timeline.as_ref().unwrap().selected_snapshot_id,
        Some(s1.id)
    );
    assert!(!app.interaction.snapshots_timeline.as_ref().unwrap().show_diff);
    assert!(app.handle_snapshots_timeline_press(Position::new(10, 6)));
    assert!(app.interaction.snapshots_timeline.as_ref().unwrap().show_diff);

    // Wheel scroll over tree resets snapshots timeline
    app.interaction.focused_pane = FocusedPane::Tree;
    app.thread_store.tree.select_index(0);
    app.interaction.pane_rects.tree_inner = Some(Rect::new(0, 0, 30, 20));
    app.interaction.pane_rects.right_inner = Some(Rect::new(32, 0, 60, 20));
    assert!(app.handle_mouse_event(MouseEvent {
        kind: MouseEventKind::ScrollDown,
        column: 5,
        row: 2,
        modifiers: KeyModifiers::NONE,
    }));
    assert!(!app.is_snapshots_visible());
}

#[test]
fn trace_inspector_f_and_s_and_snapshot_matching() {
    let mut app = App::new();
    let tid = ThreadId::new_v7();
    let t_str = tid.to_string();
    let t2_str = ThreadId::new_v7().to_string();
    app.thread_store.threads = vec![make_thread(&t_str, "Main"), make_thread(&t2_str, "Second")];
    app.thread_store
        .thread_meta
        .insert(t_str.clone(), make_meta(&t_str, ThreadKind::Agent));
    app.thread_store
        .thread_meta
        .insert(t2_str.clone(), make_meta(&t2_str, ThreadKind::Agent));
    app.thread_store.active_thread_id = t_str.clone();

    let node_id = NodeId::new_v7();
    let snap_turn = make_snapshot(
        tid,
        Some("tr-1"),
        None,
        Some(node_id),
        SnapshotTrigger::TurnStart,
        Some("turn start"),
        100,
    );
    let snap_tool = make_snapshot(
        tid,
        Some("tr-1"),
        Some("call-1"),
        None,
        SnapshotTrigger::PreEdit,
        Some("before write"),
        150,
    );
    app.apply_snapshots_loaded(&t_str, vec![snap_turn.clone(), snap_tool.clone()]);

    assert_eq!(
        app.find_snapshot_for_trace_row(&t_str, "tr-1", Some("call-1"))
            .map(|s| s.id),
        Some(snap_tool.id)
    );
    assert_eq!(
        app.find_snapshot_for_trace_row(&t_str, &node_id.to_string(), None)
            .map(|s| s.id),
        Some(snap_turn.id)
    );

    app.open_trace_inspector(&t_str);
    assert!(app.pending_actions.iter().any(|a| matches!(
        a,
        AppAction::ListSnapshots { thread_id } if thread_id == &t_str
    )));
    app.pending_actions.clear();

    app.apply_execution_spans_loaded(
        &t_str,
        vec![
            make_span("turn1", "tr-1", None, SpanKind::Turn, "Turn 1", 100),
            make_span("tool:call-1", "tr-1", Some("turn1"), SpanKind::Tool, "write_file", 120),
            make_span("turn2", "tr-2", None, SpanKind::Turn, "Turn 2", 200),
        ],
    );

    // Selected row 0 is TurnHeader(tr-2) -> no snapshot recorded
    assert!(app.handle_key_trace_inspector(key(KeyCode::Char('f'))));
    assert!(app.pending_actions.is_empty());
    assert_eq!(
        app.interaction.status_notice.as_deref(),
        Some("No snapshot recorded for this step — press s to inspect timeline")
    );

    // Expand tr-1 and select tool:call-1 -> 'f' forks from snap_tool
    assert!(app.handle_key_trace_inspector(key(KeyCode::Down)));
    assert!(app.handle_key_trace_inspector(key(KeyCode::Right)));
    assert!(app.handle_key_trace_inspector(key(KeyCode::Down)));
    assert!(app.handle_key_trace_inspector(key(KeyCode::Char('f'))));
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::RewindAndForkSnapshot {
            snapshot_id: snap_tool.id,
            title: None,
        })
    );

    // 's' opens Snapshots Timeline preselected to snap_tool
    assert!(app.handle_key_trace_inspector(key(KeyCode::Char('s'))));
    assert!(!app.is_trace_inspector_visible());
    assert!(app.is_snapshots_visible());
    assert_eq!(
        app.interaction.snapshots_timeline.as_ref().unwrap().selected_snapshot_id,
        Some(snap_tool.id)
    );
}

#[test]
fn snapshots_checkpoint_commands_and_palette_entries() {
    let mut app = App::new();
    let tid = ThreadId::new_v7();
    let t_str = tid.to_string();
    let t2_str = ThreadId::new_v7().to_string();
    app.thread_store.threads = vec![make_thread(&t_str, "Main"), make_thread(&t2_str, "Second")];
    app.thread_store
        .thread_meta
        .insert(t_str.clone(), make_meta(&t_str, ThreadKind::Agent));
    app.thread_store
        .thread_meta
        .insert(t2_str.clone(), make_meta(&t2_str, ThreadKind::Agent));
    app.thread_store.active_thread_id = t_str.clone();

    let entries = app.palette_entries();
    assert!(entries.iter().any(|e| e.name == "Open Snapshots Timeline"));
    assert!(entries.iter().any(|e| e.name == "Save Checkpoint"));
    assert!(entries.iter().any(|e| e.name == "snapshots"));
    assert!(entries.iter().any(|e| e.name == "checkpoint"));

    app.execute_palette_command("Save Checkpoint", true);
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::CreateSnapshot {
            thread_id: t_str.clone(),
            label: None,
            pinned: true,
        })
    );

    assert!(app.execute_slash_command("/checkpoint before refactor", false));
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::CreateSnapshot {
            thread_id: t_str.clone(),
            label: Some("before refactor".to_string()),
            pinned: true,
        })
    );

    assert!(app.execute_slash_command("/checkpoint --open", false));
    assert!(app.is_snapshots_visible());
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::ListSnapshots {
            thread_id: t_str.clone(),
        })
    );

    assert!(app.execute_slash_command("/snapshots refresh", false));
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::ListSnapshots {
            thread_id: t_str.clone(),
        })
    );

    assert!(app.execute_slash_command("/snapshots close", false));
    assert!(!app.is_snapshots_visible());

    app.execute_palette_command("Open Snapshots Timeline", true);
    assert!(app.is_snapshots_visible());
}

#[test]
fn snapshot_events_created_pruned_deleted_and_hydrated() {
    let mut app = App::new();
    let tid = ThreadId::new_v7();
    let t_str = tid.to_string();
    let tid2 = ThreadId::new_v7();
    let t2_str = tid2.to_string();
    app.thread_store.threads = vec![make_thread(&t_str, "One"), make_thread(&t2_str, "Two")];
    app.thread_store
        .thread_meta
        .insert(t_str.clone(), make_meta(&t_str, ThreadKind::Agent));
    app.thread_store
        .thread_meta
        .insert(t2_str.clone(), make_meta(&t2_str, ThreadKind::Agent));
    app.thread_store.active_thread_id = t_str.clone();

    let s1 = make_snapshot(tid, None, None, None, SnapshotTrigger::TurnStart, None, 100);
    let s2 = make_snapshot(tid, None, None, None, SnapshotTrigger::Manual, None, 200);
    apply_engine_event(
        &mut app,
        TuiEngineEvent::SnapshotCreated {
            snapshot: Box::new(s1.clone()),
        },
    );
    apply_engine_event(
        &mut app,
        TuiEngineEvent::SnapshotCreated {
            snapshot: Box::new(s2.clone()),
        },
    );
    assert_eq!(
        app.snapshots_for_thread(&t_str)
            .iter()
            .map(|s| s.id)
            .collect::<Vec<_>>(),
        vec![s2.id, s1.id]
    );

    app.open_snapshots_timeline(Some(&t_str), Some(s1.id));
    app.pending_actions.clear();

    apply_engine_event(
        &mut app,
        TuiEngineEvent::SnapshotPruned {
            thread_id: t_str.clone(),
            snapshot_ids: vec![s1.id],
        },
    );
    assert_eq!(
        app.snapshots_for_thread(&t_str)
            .iter()
            .map(|s| s.id)
            .collect::<Vec<_>>(),
        vec![s2.id]
    );
    assert_eq!(
        app.interaction.snapshots_timeline.as_ref().unwrap().selected_snapshot_id,
        Some(s2.id)
    );

    // Deleting active thread t1 cleans up its snapshots and closes timeline
    apply_engine_event(
        &mut app,
        TuiEngineEvent::ThreadDeleted {
            thread_id: t_str.clone(),
            next_active_thread_id: t2_str.clone(),
        },
    );
    assert!(app.snapshots_for_thread(&t_str).is_empty());
    assert!(!app.is_snapshots_visible());

    // Hydration clears thread_snapshots cleanly without queueing spurious pending_actions
    let s_other = make_snapshot(tid2, None, None, None, SnapshotTrigger::Manual, None, 50);
    app.apply_snapshot_created(s_other);
    assert_eq!(app.snapshots_for_thread(&t2_str).len(), 1);
    app.pending_actions.clear();

    apply_hydrated_session(
        &mut app,
        &HydratedSession {
            active_thread_id: t2_str.clone(),
            threads: vec![HydratedThread {
                id: t2_str.clone(),
                title: "Two".to_string(),
                ..HydratedThread::default()
            }],
        },
    );
    assert!(app.snapshots_for_thread(&t2_str).is_empty());
    assert!(!app.is_snapshots_visible());
    assert!(app.pending_actions.is_empty());
}

#[test]
fn snapshots_pin_toggle_disarms_consumes_unbound_keys_blocks_paste_and_clamps_diff() {
    let mut app = App::new();
    let tid = ThreadId::new_v7();
    let t_str = tid.to_string();
    app.thread_store.threads = vec![make_thread(&t_str, "Main")];
    app.thread_store
        .thread_meta
        .insert(t_str.clone(), make_meta(&t_str, ThreadKind::Agent));
    app.thread_store.active_thread_id = t_str.clone();

    let s1 = make_snapshot(tid, None, None, None, SnapshotTrigger::TurnStart, Some("first"), 100);
    app.apply_snapshots_loaded(&t_str, vec![s1.clone()]);
    app.open_snapshots_timeline(Some(&t_str), None);
    app.pending_actions.clear();

    // Arm fork, then press 'p' -> disarms and queues SetSnapshotPinned(pinned=true)
    assert!(app.handle_key_event(key(KeyCode::Char('f'))));
    assert!(app.interaction.snapshots_timeline.as_ref().unwrap().armed_action.is_some());
    assert!(app.handle_key_event(key(KeyCode::Char('p'))));
    assert!(app.interaction.snapshots_timeline.as_ref().unwrap().armed_action.is_none());
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::SetSnapshotPinned {
            thread_id: t_str.clone(),
            snapshot_id: s1.id,
            pinned: true,
        })
    );
    assert_eq!(
        app.interaction.status_notice.as_deref(),
        Some("Updating checkpoint pin...")
    );

    // Apply pin update -> pressing 'p' again queues pinned=false
    app.apply_snapshot_pin_updated(&t_str, s1.id, true);
    assert!(app.snapshots_for_thread(&t_str)[0].pinned);
    assert!(app.handle_key_event(key(KeyCode::Char('p'))));
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::SetSnapshotPinned {
            thread_id: t_str.clone(),
            snapshot_id: s1.id,
            pinned: false,
        })
    );

    // Arm action, then verify 's', 'd', scroll keys, and unbound keys all disarm it
    assert!(app.handle_key_event(key(KeyCode::Char('r'))));
    assert!(app.handle_key_event(key(KeyCode::Char('s'))));
    assert!(app.interaction.snapshots_timeline.as_ref().unwrap().armed_action.is_none());
    app.pending_actions.clear();

    assert!(app.handle_key_event(key(KeyCode::Char('r'))));
    assert!(app.handle_key_event(key(KeyCode::Char('d'))));
    assert!(app.interaction.snapshots_timeline.as_ref().unwrap().armed_action.is_none());
    app.pending_actions.clear();

    app.apply_snapshot_diff_loaded(SnapshotDiffSummary {
        snapshot_id: s1.id,
        compare_to_snapshot_id: None,
        files_changed: 1,
        insertions: 2,
        deletions: 1,
        diff_text: "+a\n+b\n-c".to_string(),
        truncated: false,
    });
    assert!(app.handle_key_event(key(KeyCode::Char('r'))));
    assert!(app.handle_key_event(ctrl_key(KeyCode::Char('f'))));
    assert!(app.interaction.snapshots_timeline.as_ref().unwrap().armed_action.is_none());
    // diff_scroll_y clamps at EOF (3 lines -> max 2)
    assert_eq!(
        app.interaction.snapshots_timeline.as_ref().unwrap().diff_scroll_y,
        2
    );
    assert!(app.handle_key_event(key(KeyCode::PageDown)));
    assert_eq!(
        app.interaction.snapshots_timeline.as_ref().unwrap().diff_scroll_y,
        2
    );

    // Unbound key consumes event, disarms, sets read-only notice, and does not leak to composer
    assert!(app.handle_key_event(key(KeyCode::Char('r'))));
    assert!(app.handle_key_event(key(KeyCode::Char('x'))));
    assert!(app.interaction.snapshots_timeline.as_ref().unwrap().armed_action.is_none());
    assert_eq!(
        app.interaction.status_notice.as_deref(),
        Some("Snapshots timeline is read-only — press Esc to return")
    );
    assert!(app.composer_input().is_empty());

    // Paste is blocked with read-only notice
    assert!(app.handle_paste_event("leaked paste"));
    assert!(app.composer_input().is_empty());
    assert_eq!(
        app.interaction.status_notice.as_deref(),
        Some("Snapshots timeline is read-only — press Esc to return")
    );
}

#[test]
fn activating_active_anchor_or_folding_group_closes_snapshots_timeline() {
    let mut app = App::new();
    let g_tid = ThreadId::new_v7().to_string();
    let a_tid = ThreadId::new_v7();
    let a_str = a_tid.to_string();
    app.thread_store.threads = vec![
        make_thread(&g_tid, "Work"),
        ThreadItem {
            id: a_str.clone(),
            title: "Agent".to_string(),
            custom_name: None,
            anchors: vec![AnchorItem {
                id: "anc-1".to_string(),
                label: "Intro".to_string(),
            }],
        },
    ];
    app.thread_store
        .thread_meta
        .insert(g_tid.clone(), make_meta(&g_tid, ThreadKind::Group));
    app.thread_store.thread_meta.insert(
        a_str.clone(),
        ThreadMeta {
            thread_id: a_str.clone(),
            parent_thread_id: Some(g_tid.clone()),
            kind: ThreadKind::Agent,
            ..ThreadMeta::default()
        },
    );
    app.thread_store.active_thread_id = a_str.clone();
    rebuild_tree_nodes(&mut app);
    app.thread_store.tree.nodes.push(crate::ui::tree::TreeNode::Anchor(
        crate::ui::tree::AnchorNode {
            id: "anc-1".to_string(),
            thread_id: a_str.clone(),
            label: "Intro".to_string(),
        },
    ));

    // Activate Anchor on active thread -> closes snapshots_timeline
    app.open_snapshots_timeline(Some(&a_str), None);
    assert!(app.is_snapshots_visible());
    app.set_focus(FocusedPane::Tree);
    let anchor_idx = app
        .thread_store
        .tree
        .nodes
        .iter()
        .position(|n| matches!(n, crate::ui::tree::TreeNode::Anchor(a) if a.id == "anc-1"))
        .expect("anchor row");
    app.thread_store.tree.select_index(anchor_idx);
    let act = app.activate_selected_tree_node();
    assert_eq!(act, Some(TreeAction::ActivateAnchor("anc-1".to_string())));
    assert!(!app.is_snapshots_visible());

    // Fold active Group -> closes snapshots_timeline
    app.switch_thread(&g_tid);
    app.open_snapshots_timeline(Some(&a_str), None);
    assert!(app.is_snapshots_visible());
    app.set_focus(FocusedPane::Tree);
    let group_idx = app
        .thread_store
        .tree
        .nodes
        .iter()
        .position(|n| matches!(n, crate::ui::tree::TreeNode::Thread(t) if t.id == g_tid))
        .expect("group row");
    app.thread_store.tree.select_index(group_idx);
    let _ = app.activate_selected_tree_node();
    assert!(!app.is_snapshots_visible());
}

#[test]
fn trace_inspector_bare_span_id_lookup_matches_tool_snapshot() {
    let mut app = App::new();
    let tid = ThreadId::new_v7();
    let t_str = tid.to_string();
    app.thread_store.threads = vec![make_thread(&t_str, "Main")];
    app.thread_store
        .thread_meta
        .insert(t_str.clone(), make_meta(&t_str, ThreadKind::Agent));
    app.thread_store.active_thread_id = t_str.clone();

    let snap_turn = make_snapshot(tid, Some("tr-1"), None, None, SnapshotTrigger::TurnStart, Some("turn"), 100);
    let snap_tool = make_snapshot(tid, Some("tr-1"), Some("call-bare-1"), None, SnapshotTrigger::PreEdit, Some("edit"), 150);
    app.apply_snapshots_loaded(&t_str, vec![snap_turn, snap_tool.clone()]);

    app.open_trace_inspector(&t_str);
    app.apply_execution_spans_loaded(
        &t_str,
        vec![
            make_span("turn1", "tr-1", None, SpanKind::Turn, "Turn 1", 100),
            make_span("call-bare-1", "tr-1", Some("turn1"), SpanKind::Tool, "Edit", 120),
            make_span("call-no-snap", "tr-1", Some("turn1"), SpanKind::Tool, "Read", 130),
        ],
    );
    app.pending_actions.clear();

    // Move to bare span_id "call-bare-1" -> 'f' must fork snap_tool (not turn snap)
    assert!(app.handle_key_trace_inspector(key(KeyCode::Down)));
    assert!(app.handle_key_trace_inspector(key(KeyCode::Char('f'))));
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::RewindAndForkSnapshot {
            snapshot_id: snap_tool.id,
            title: None,
        })
    );

    // Move to "call-no-snap" (no tool snapshot) -> must agree with waterfall (no badge, no fork)
    assert!(app.handle_key_trace_inspector(key(KeyCode::Down)));
    assert!(app.handle_key_trace_inspector(key(KeyCode::Char('f'))));
    assert!(app.pending_actions.is_empty());
}

#[test]
fn diff_auto_refetch_failure_keeps_pane_open_and_animates_loading() {
    let mut app = App::new();
    let tid = ThreadId::new_v7();
    let t_str = tid.to_string();
    app.thread_store.threads = vec![make_thread(&t_str, "Main")];
    app.thread_store
        .thread_meta
        .insert(t_str.clone(), make_meta(&t_str, ThreadKind::Agent));
    app.thread_store.active_thread_id = t_str.clone();

    let s1 = make_snapshot(tid, None, None, None, SnapshotTrigger::Manual, Some("s1"), 100);
    let s2 = make_snapshot(tid, None, None, None, SnapshotTrigger::Manual, Some("s2"), 200);
    app.apply_snapshots_loaded(&t_str, vec![s1.clone()]);
    app.open_snapshots_timeline(Some(&t_str), None);
    app.pending_actions.clear();

    // Clearing selected_snapshot_id before toggling diff persists selection and stores loaded diff
    app.interaction.snapshots_timeline.as_mut().unwrap().selected_snapshot_id = None;
    assert!(app.handle_key_event(key(KeyCode::Char('d'))));
    assert_eq!(
        app.interaction.snapshots_timeline.as_ref().unwrap().selected_snapshot_id,
        Some(s1.id)
    );
    assert!(app.has_active_animation());
    assert!(matches!(
        app.pending_actions.pop_front(),
        Some(AppAction::PreviewSnapshotDiff {
            snapshot_id,
            compare_to: None,
            ..
        }) if snapshot_id == s1.id
    ));

    app.apply_snapshot_diff_loaded(SnapshotDiffSummary {
        snapshot_id: s1.id,
        compare_to_snapshot_id: None,
        files_changed: 1,
        insertions: 1,
        deletions: 0,
        diff_text: "+ok".to_string(),
        truncated: false,
    });
    assert!(!app.has_active_animation());
    assert!(app.interaction.snapshots_timeline.as_ref().unwrap().diff_preview.is_some());

    // Pruning active snapshot while show_diff=true auto-refetches for shifted selection
    app.apply_snapshot_created(s2.clone());
    app.pending_actions.clear();
    app.apply_snapshots_pruned(&t_str, &[s1.id]);
    assert_eq!(
        app.interaction.snapshots_timeline.as_ref().unwrap().selected_snapshot_id,
        Some(s2.id)
    );
    assert!(matches!(
        app.pending_actions.pop_front(),
        Some(AppAction::PreviewSnapshotDiff {
            snapshot_id,
            compare_to: None,
            ..
        }) if snapshot_id == s2.id
    ));

    // Failure keeps show_diff=true and sets inline diff_error
    app.apply_snapshot_diff_failed(s2.id, "disk read failed");
    let tl = app.interaction.snapshots_timeline.as_ref().unwrap();
    assert!(tl.show_diff);
    assert_eq!(tl.diff_loading, None);
    assert_eq!(tl.diff_error.as_deref(), Some("disk read failed"));

    // scroll_down clamps to rendered diff_max_scroll when diff_viewport_height is Some
    app.apply_snapshot_diff_loaded(SnapshotDiffSummary {
        snapshot_id: s2.id,
        compare_to_snapshot_id: None,
        files_changed: 1,
        insertions: 4,
        deletions: 0,
        diff_text: "+1\n+2\n+3\n+4".to_string(),
        truncated: false,
    });
    app.apply_snapshots_layout(Some(0), 0, Vec::new(), Some(1), Some(0), Some(3));
    app.scroll_snapshots_timeline_down(10);
    assert_eq!(app.interaction.snapshots_timeline.as_ref().unwrap().diff_scroll_y, 1);
}
