use crossterm::event::KeyCode;
use grein_core::model::ThreadId;
use grein_core::{SnapshotDiffSummary, SnapshotTrigger, SpanKind, ThreadKind};

use super::tests_snapshots::{ctrl_key, key, make_meta, make_snapshot, make_span, make_thread};
use super::{AnchorItem, App, AppAction, FocusedPane, ThreadItem, TreeAction};
use crate::engine_port::{HydratedSession, HydratedThread, ThreadMeta, TuiEngineEvent};
use crate::runner::{apply_engine_event, apply_hydrated_session, rebuild_tree_nodes};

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
        app.interaction
            .snapshots_timeline
            .as_ref()
            .unwrap()
            .selected_snapshot_id,
        Some(s2.id)
    );

    apply_engine_event(
        &mut app,
        TuiEngineEvent::ThreadDeleted {
            thread_id: t_str.clone(),
            next_active_thread_id: t2_str.clone(),
        },
    );
    assert!(app.snapshots_for_thread(&t_str).is_empty());
    assert!(!app.is_snapshots_visible());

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

    let s1 = make_snapshot(
        tid,
        None,
        None,
        None,
        SnapshotTrigger::TurnStart,
        Some("first"),
        100,
    );
    app.apply_snapshots_loaded(&t_str, vec![s1.clone()]);
    app.open_snapshots_timeline(Some(&t_str), None);
    app.pending_actions.clear();

    assert!(app.handle_key_event(key(KeyCode::Char('f'))));
    assert!(app
        .interaction
        .snapshots_timeline
        .as_ref()
        .unwrap()
        .armed_action
        .is_some());
    assert!(app.handle_key_event(key(KeyCode::Char('p'))));
    assert!(app
        .interaction
        .snapshots_timeline
        .as_ref()
        .unwrap()
        .armed_action
        .is_none());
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

    assert!(app.handle_key_event(key(KeyCode::Char('r'))));
    assert!(app.handle_key_event(key(KeyCode::Char('s'))));
    assert!(app
        .interaction
        .snapshots_timeline
        .as_ref()
        .unwrap()
        .armed_action
        .is_none());
    app.pending_actions.clear();

    assert!(app.handle_key_event(key(KeyCode::Char('r'))));
    assert!(app.handle_key_event(key(KeyCode::Char('d'))));
    assert!(app
        .interaction
        .snapshots_timeline
        .as_ref()
        .unwrap()
        .armed_action
        .is_none());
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
    assert!(app
        .interaction
        .snapshots_timeline
        .as_ref()
        .unwrap()
        .armed_action
        .is_none());
    assert_eq!(
        app.interaction
            .snapshots_timeline
            .as_ref()
            .unwrap()
            .diff_scroll_y,
        2
    );
    assert!(app.handle_key_event(key(KeyCode::PageDown)));
    assert_eq!(
        app.interaction
            .snapshots_timeline
            .as_ref()
            .unwrap()
            .diff_scroll_y,
        2
    );

    assert!(app.handle_key_event(key(KeyCode::Char('r'))));
    assert!(app.handle_key_event(key(KeyCode::Char('x'))));
    assert!(app
        .interaction
        .snapshots_timeline
        .as_ref()
        .unwrap()
        .armed_action
        .is_none());
    assert_eq!(
        app.interaction.status_notice.as_deref(),
        Some("Snapshots timeline is read-only — press Esc to return")
    );
    assert!(app.composer_input().is_empty());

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
    app.thread_store
        .tree
        .nodes
        .push(crate::ui::tree::TreeNode::Anchor(
            crate::ui::tree::AnchorNode {
                id: "anc-1".to_string(),
                thread_id: a_str.clone(),
                label: "Intro".to_string(),
            },
        ));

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

    let snap_turn = make_snapshot(
        tid,
        Some("tr-1"),
        None,
        None,
        SnapshotTrigger::TurnStart,
        Some("turn"),
        100,
    );
    let snap_tool = make_snapshot(
        tid,
        Some("tr-1"),
        Some("call-bare-1"),
        None,
        SnapshotTrigger::PreEdit,
        Some("edit"),
        150,
    );
    app.apply_snapshots_loaded(&t_str, vec![snap_turn, snap_tool.clone()]);

    app.open_trace_inspector(&t_str);
    app.apply_execution_spans_loaded(
        &t_str,
        vec![
            make_span("turn1", "tr-1", None, SpanKind::Turn, "Turn 1", 100),
            make_span(
                "call-bare-1",
                "tr-1",
                Some("turn1"),
                SpanKind::Tool,
                "Edit",
                120,
            ),
            make_span(
                "call-no-snap",
                "tr-1",
                Some("turn1"),
                SpanKind::Tool,
                "Read",
                130,
            ),
        ],
    );
    app.pending_actions.clear();

    assert!(app.handle_key_trace_inspector(key(KeyCode::Down)));
    assert!(app.handle_key_trace_inspector(key(KeyCode::Char('f'))));
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::RewindAndForkSnapshot {
            snapshot_id: snap_tool.id,
            title: None,
        })
    );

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

    let s1 = make_snapshot(
        tid,
        None,
        None,
        None,
        SnapshotTrigger::Manual,
        Some("s1"),
        100,
    );
    let s2 = make_snapshot(
        tid,
        None,
        None,
        None,
        SnapshotTrigger::Manual,
        Some("s2"),
        200,
    );
    app.apply_snapshots_loaded(&t_str, vec![s1.clone()]);
    app.open_snapshots_timeline(Some(&t_str), None);
    app.pending_actions.clear();

    app.interaction
        .snapshots_timeline
        .as_mut()
        .unwrap()
        .selected_snapshot_id = None;
    assert!(app.handle_key_event(key(KeyCode::Char('d'))));
    assert_eq!(
        app.interaction
            .snapshots_timeline
            .as_ref()
            .unwrap()
            .selected_snapshot_id,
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
    assert!(app
        .interaction
        .snapshots_timeline
        .as_ref()
        .unwrap()
        .diff_preview
        .is_some());

    app.apply_snapshot_created(s2.clone());
    app.pending_actions.clear();
    app.apply_snapshots_pruned(&t_str, &[s1.id]);
    assert_eq!(
        app.interaction
            .snapshots_timeline
            .as_ref()
            .unwrap()
            .selected_snapshot_id,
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

    app.apply_snapshot_diff_failed(s2.id, "disk read failed");
    let tl = app.interaction.snapshots_timeline.as_ref().unwrap();
    assert!(tl.show_diff);
    assert_eq!(tl.diff_loading, None);
    assert_eq!(tl.diff_error.as_deref(), Some("disk read failed"));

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
    assert_eq!(
        app.interaction
            .snapshots_timeline
            .as_ref()
            .unwrap()
            .diff_scroll_y,
        1
    );
}
