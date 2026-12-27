use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use grein_core::ThreadKind;
use grein_tui::app::{ActiveToolActivity, PendingPermission, PermissionUiMeta, UnreadBadge};
use grein_tui::engine_port::{
    HydratedSession, HydratedThread, HydratedTurn, PermissionOption, SubagentSnapshot,
    SubagentStatus, SubagentTranscriptEntry, SubagentTranscriptEntryKind,
    SubagentTranscriptSnapshot, ThreadMeta, ThreadStatus, TuiEngineEvent,
};
use grein_tui::keymap::BindableAction;
use grein_tui::render::render_app;
use grein_tui::runner::{
    apply_engine_event, apply_hydrated_session, apply_reconnected_session,
    apply_subagent_transcript_updated, draw_frame_mut, hydration_thread_is_active,
    hydration_thread_status_str, rebuild_tree_nodes,
};
use grein_tui::split::SlotId;
use grein_tui::ui::tree::TreeNode;
use grein_tui::{App, AppAction, FocusedPane};
use ratatui::backend::TestBackend;
use ratatui::Terminal;

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn ctrl(ch: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(ch), KeyModifiers::CONTROL)
}

fn make_meta(id: &str, kind: ThreadKind) -> ThreadMeta {
    ThreadMeta {
        thread_id: id.to_string(),
        kind,
        ..ThreadMeta::default()
    }
}

fn make_subagent(id: &str, role: &str, status: SubagentStatus) -> SubagentSnapshot {
    SubagentSnapshot {
        id: id.to_string(),
        role: role.to_string(),
        agent_type: "research".to_string(),
        model: Some("sonnet".to_string()),
        activity: Some("streaming".to_string()),
        status,
        started_at_ms: 1_000,
        completed_at_ms: None,
    }
}

fn build_app_with_threads(ids: &[(&str, ThreadKind)]) -> App {
    let mut app = App::new();
    apply_hydrated_session(
        &mut app,
        &HydratedSession {
            active_thread_id: ids[0].0.to_string(),
            threads: ids
                .iter()
                .map(|(id, _)| HydratedThread {
                    id: (*id).to_string(),
                    title: (*id).to_string(),
                    ..HydratedThread::default()
                })
                .collect(),
        },
    );
    apply_engine_event(
        &mut app,
        TuiEngineEvent::ThreadMetadataUpdated {
            meta: ids.iter().map(|(id, k)| make_meta(id, *k)).collect(),
        },
    );
    rebuild_tree_nodes(&mut app);
    app
}

fn render_to_string(app: &App, w: u16, h: u16) -> String {
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    term.draw(|f| render_app(f, app)).unwrap();
    let buf = term.backend().buffer();
    let mut out = String::new();
    for y in 0..buf.area.height {
        for x in 0..buf.area.width {
            out.push_str(buf[(x, y)].symbol());
        }
        out.push('\n');
    }
    out
}

fn render_mut_to_string(app: &mut App, w: u16, h: u16) -> String {
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    draw_frame_mut(&mut term, app).unwrap();
    let buf = term.backend().buffer();
    let mut out = String::new();
    for y in 0..buf.area.height {
        for x in 0..buf.area.width {
            out.push_str(buf[(x, y)].symbol());
        }
        out.push('\n');
    }
    out
}

#[test]
fn live_subagent_transcript_pushes_coalesces_caps_and_auto_follows() {
    let mut app = build_app_with_threads(&[("a1", ThreadKind::Agent)]);
    app.thread_store.thread_subagents.insert(
        "a1".to_string(),
        vec![make_subagent("sa-1", "LiveWorker", SubagentStatus::Running)],
    );
    rebuild_tree_nodes(&mut app);
    app.inspect_subagent("a1", "sa-1");

    // Initial seq = 0 push synthesizes snapshot from thread_subagents metadata
    apply_subagent_transcript_updated(
        &mut app,
        "a1",
        "sa-1",
        0,
        vec![SubagentTranscriptEntry {
            kind: SubagentTranscriptEntryKind::Message,
            title: "Assistant".to_string(),
            detail: Some("Hello ".to_string()),
            timestamp_ms: Some(100),
        }],
        false,
        false,
    );

    let snap = app
        .interaction
        .inspected_subagent_snapshot
        .as_ref()
        .expect("snapshot created from live update");
    assert_eq!(snap.role, "LiveWorker");
    assert_eq!(snap.entries.len(), 1);
    assert_eq!(snap.entries[0].detail.as_deref(), Some("Hello "));

    // Incremental seq = 1 coalesces consecutive Message chunks with matching title
    apply_subagent_transcript_updated(
        &mut app,
        "a1",
        "sa-1",
        1,
        vec![
            SubagentTranscriptEntry {
                kind: SubagentTranscriptEntryKind::Message,
                title: "Assistant".to_string(),
                detail: Some("world!".to_string()),
                timestamp_ms: Some(101),
            },
            SubagentTranscriptEntry {
                kind: SubagentTranscriptEntryKind::ToolCall,
                title: "read_file".to_string(),
                detail: Some("src/lib.rs".to_string()),
                timestamp_ms: Some(102),
            },
        ],
        false,
        true,
    );

    let snap = app
        .interaction
        .inspected_subagent_snapshot
        .as_ref()
        .unwrap();
    assert!(snap.has_rich_log);
    assert_eq!(snap.entries.len(), 2);
    assert_eq!(snap.entries[0].detail.as_deref(), Some("Hello world!"));
    assert_eq!(snap.entries[1].title, "read_file");

    // Buffer cap at 200 entries sets truncated = true
    let many_entries: Vec<SubagentTranscriptEntry> = (0..220)
        .map(|i| SubagentTranscriptEntry {
            kind: SubagentTranscriptEntryKind::Status,
            title: format!("Step {i}"),
            detail: None,
            timestamp_ms: Some(200 + i as u64),
        })
        .collect();
    apply_subagent_transcript_updated(&mut app, "a1", "sa-1", 2, many_entries, true, true);
    let snap = app
        .interaction
        .inspected_subagent_snapshot
        .as_ref()
        .unwrap();
    assert_eq!(snap.entries.len(), 200);
    assert!(snap.truncated);
    assert_eq!(snap.entries.first().unwrap().title, "Step 20");
    assert_eq!(snap.entries.last().unwrap().title, "Step 219");

    // Auto-follow keeps scroll pinned to bottom across live pushes
    let _ = render_mut_to_string(&mut app, 100, 16);
    let first_max = app.interaction.subagent_inspector_scroll.max_scroll;
    assert!(first_max > 0);
    assert_eq!(
        app.interaction.subagent_inspector_scroll.scroll_y,
        first_max
    );

    apply_subagent_transcript_updated(
        &mut app,
        "a1",
        "sa-1",
        3,
        vec![SubagentTranscriptEntry {
            kind: SubagentTranscriptEntryKind::Message,
            title: "Final".to_string(),
            detail: Some("Done".to_string()),
            timestamp_ms: Some(500),
        }],
        false,
        true,
    );
    let _ = render_mut_to_string(&mut app, 100, 16);
    let next_max = app.interaction.subagent_inspector_scroll.max_scroll;
    assert!(next_max > first_max);
    assert_eq!(app.interaction.subagent_inspector_scroll.scroll_y, next_max);
}

#[test]
fn monotonic_seq_rejects_stale_updates_and_guards_against_stale_fetch_response() {
    let mut app = build_app_with_threads(&[("a1", ThreadKind::Agent)]);
    app.thread_store.thread_subagents.insert(
        "a1".to_string(),
        vec![make_subagent(
            "sa-1",
            "GuardWorker",
            SubagentStatus::Running,
        )],
    );
    rebuild_tree_nodes(&mut app);

    // inspect_subagent queues FetchSubagentTranscript at watermark (seq=0, gen=0)
    app.inspect_subagent("a1", "sa-1");

    // Before FetchSubagentTranscript completes, live stream arrives at seq=0 and seq=2
    apply_subagent_transcript_updated(
        &mut app,
        "a1",
        "sa-1",
        0,
        vec![SubagentTranscriptEntry {
            kind: SubagentTranscriptEntryKind::Message,
            title: "First".to_string(),
            detail: None,
            timestamp_ms: None,
        }],
        true,
        false,
    );
    apply_subagent_transcript_updated(
        &mut app,
        "a1",
        "sa-1",
        2,
        vec![SubagentTranscriptEntry {
            kind: SubagentTranscriptEntryKind::Message,
            title: "Second".to_string(),
            detail: None,
            timestamp_ms: None,
        }],
        false,
        false,
    );

    // Stale seq=1 or duplicate seq=2 or non-replace seq=0 must be rejected
    apply_subagent_transcript_updated(
        &mut app,
        "a1",
        "sa-1",
        1,
        vec![SubagentTranscriptEntry {
            kind: SubagentTranscriptEntryKind::Error,
            title: "Stale seq 1".to_string(),
            detail: None,
            timestamp_ms: None,
        }],
        true,
        true,
    );
    apply_subagent_transcript_updated(
        &mut app,
        "a1",
        "sa-1",
        2,
        vec![SubagentTranscriptEntry {
            kind: SubagentTranscriptEntryKind::Error,
            title: "Duplicate seq 2".to_string(),
            detail: None,
            timestamp_ms: None,
        }],
        false,
        true,
    );
    apply_subagent_transcript_updated(
        &mut app,
        "a1",
        "sa-1",
        0,
        vec![SubagentTranscriptEntry {
            kind: SubagentTranscriptEntryKind::Error,
            title: "Stale seq 0".to_string(),
            detail: None,
            timestamp_ms: None,
        }],
        false,
        true,
    );

    let snap = app
        .interaction
        .inspected_subagent_snapshot
        .as_ref()
        .unwrap();
    assert_eq!(snap.entries.len(), 2);
    assert_eq!(snap.entries[0].title, "First");
    assert_eq!(snap.entries[1].title, "Second");

    // In-flight FetchSubagentTranscript from BEFORE live updates returns stale data -> MUST NOT overwrite!
    app.apply_subagent_transcript_loaded(
        "a1",
        "sa-1",
        Some(SubagentTranscriptSnapshot {
            thread_id: "a1".to_string(),
            subagent_id: "sa-1".to_string(),
            role: "GuardWorker".to_string(),
            agent_type: "research".to_string(),
            model: Some("sonnet".to_string()),
            status: SubagentStatus::Running,
            started_at_ms: 1000,
            completed_at_ms: None,
            activity: None,
            has_rich_log: false,
            seq: 0,
            entries: vec![SubagentTranscriptEntry {
                kind: SubagentTranscriptEntryKind::Status,
                title: "Stale RPC snapshot".to_string(),
                detail: None,
                timestamp_ms: None,
            }],
            truncated: false,
        }),
    );

    let snap_after = app
        .interaction
        .inspected_subagent_snapshot
        .as_ref()
        .unwrap();
    assert_eq!(snap_after.entries.len(), 2);
    assert_eq!(snap_after.entries[0].title, "First");
    assert_eq!(snap_after.entries[1].title, "Second");
}

#[test]
fn subagent_pane_renders_entries_even_when_has_rich_log_is_false() {
    let mut app = build_app_with_threads(&[("a1", ThreadKind::Agent)]);
    app.thread_store.thread_subagents.insert(
        "a1".to_string(),
        vec![make_subagent(
            "sa-1",
            "StreamWorker",
            SubagentStatus::Running,
        )],
    );
    rebuild_tree_nodes(&mut app);
    app.inspect_subagent("a1", "sa-1");

    app.apply_subagent_transcript_loaded(
        "a1",
        "sa-1",
        Some(SubagentTranscriptSnapshot {
            thread_id: "a1".to_string(),
            subagent_id: "sa-1".to_string(),
            role: "StreamWorker".to_string(),
            agent_type: "claude".to_string(),
            model: Some("sonnet".to_string()),
            status: SubagentStatus::Running,
            started_at_ms: 1_000,
            completed_at_ms: None,
            activity: Some("editing".to_string()),
            has_rich_log: false,
            seq: 0,
            entries: vec![SubagentTranscriptEntry {
                kind: SubagentTranscriptEntryKind::ToolCall,
                title: "cargo test".to_string(),
                detail: Some("running suite".to_string()),
                timestamp_ms: Some(1_100),
            }],
            truncated: false,
        }),
    );

    let screen = render_to_string(&app, 110, 22);
    assert!(screen.contains("tool · cargo test"), "{screen}");
    assert!(screen.contains("running suite"), "{screen}");
    assert!(
        !screen.contains("aren't exposed by this provider"),
        "{screen}"
    );
    assert!(screen.contains("streaming"), "{screen}");
}

#[test]
fn reconnect_preserves_live_runtime_state_and_permissions_for_active_threads_only() {
    let mut app = build_app_with_threads(&[
        ("active-t", ThreadKind::Agent),
        ("idle-t", ThreadKind::Agent),
        ("deleted-t", ThreadKind::Agent),
    ]);

    // Seed active runtime state on all three threads before disconnect
    for tid in ["active-t", "idle-t", "deleted-t"] {
        app.thread_store
            .thread_statuses
            .insert(tid.to_string(), "executing".to_string());
        app.thread_store
            .thread_active_tool
            .insert(tid.to_string(), Some("bash".to_string()));
        app.thread_store.thread_active_tools.insert(
            tid.to_string(),
            vec![ActiveToolActivity {
                tool_call_id: Some(format!("call-{tid}")),
                tool_name: "bash".to_string(),
                summary: Some("running".to_string()),
                started_at_ms: 42_000,
            }],
        );
        app.thread_store
            .thread_turn_started_ms
            .insert(tid.to_string(), 40_000);
        app.thread_store
            .streaming_assistant_threads
            .insert(tid.to_string());
        app.thread_store
            .thread_thoughts
            .insert(tid.to_string(), "pondering".to_string());
        app.thread_store
            .cancelling_threads
            .insert(tid.to_string(), "cancelling...".to_string());
        app.modals.push_permission_with_meta(
            PendingPermission {
                request_id: format!("perm-{tid}"),
                description: format!("Approve {tid}?"),
                thread_id: Some(tid.to_string()),
                tool_name: Some("bash".to_string()),
                options: vec![PermissionOption {
                    option_id: "allow".to_string(),
                    name: "Allow".to_string(),
                    kind: "allow_once".to_string(),
                }],
                selected_idx: 0,
            },
            PermissionUiMeta::default(),
        );
    }

    // Reconnect session: active-t still has an active turn; idle-t finished; deleted-t is gone.
    let active_hydrated = HydratedThread {
        id: "active-t".to_string(),
        title: "Active".to_string(),
        turns: vec![
            HydratedTurn {
                id: "u1".to_string(),
                role: "user".to_string(),
                content: "go".to_string(),
            },
            HydratedTurn {
                id: "a1".to_string(),
                role: "assistant".to_string(),
                content: "working".to_string(),
            },
        ],
        active_user_node_id: Some("u1".to_string()),
        ..HydratedThread::default()
    };
    let idle_hydrated = HydratedThread {
        id: "idle-t".to_string(),
        title: "Idle".to_string(),
        turns: vec![HydratedTurn {
            id: "u2".to_string(),
            role: "user".to_string(),
            content: "done".to_string(),
        }],
        active_user_node_id: None,
        ..HydratedThread::default()
    };
    assert!(hydration_thread_is_active(&active_hydrated));
    assert!(!hydration_thread_is_active(&idle_hydrated));
    assert_eq!(hydration_thread_status_str(&active_hydrated), "streaming");
    assert_eq!(hydration_thread_status_str(&idle_hydrated), "idle");

    let session = HydratedSession {
        active_thread_id: "active-t".to_string(),
        threads: vec![active_hydrated, idle_hydrated],
    };

    apply_reconnected_session(
        &mut app,
        &session,
        vec![
            make_meta("active-t", ThreadKind::Agent),
            make_meta("idle-t", ThreadKind::Agent),
        ],
    );

    // active-t preserves all live state & permission
    assert_eq!(
        app.thread_store
            .thread_statuses
            .get("active-t")
            .map(String::as_str),
        Some("executing")
    );
    assert_eq!(
        app.thread_store
            .thread_active_tools
            .get("active-t")
            .map(Vec::len),
        Some(1)
    );
    assert_eq!(
        app.thread_store
            .thread_active_tool
            .get("active-t")
            .and_then(|o| o.as_deref()),
        Some("bash")
    );
    assert_eq!(
        app.thread_store.thread_turn_started_ms.get("active-t"),
        Some(&40_000)
    );
    assert!(app
        .thread_store
        .streaming_assistant_threads
        .contains("active-t"));
    assert_eq!(
        app.thread_store
            .thread_thoughts
            .get("active-t")
            .map(String::as_str),
        Some("pondering")
    );
    assert_eq!(
        app.thread_store
            .cancelling_threads
            .get("active-t")
            .map(String::as_str),
        Some("cancelling...")
    );
    assert!(app.modals.has_permission_id("perm-active-t"));

    // idle-t and deleted-t stay clean!
    assert_eq!(
        app.thread_store
            .thread_statuses
            .get("idle-t")
            .map(String::as_str),
        Some("idle")
    );
    assert!(!app.thread_store.thread_active_tools.contains_key("idle-t"));
    assert!(!app
        .thread_store
        .thread_turn_started_ms
        .contains_key("idle-t"));
    assert!(!app
        .thread_store
        .streaming_assistant_threads
        .contains("idle-t"));
    assert!(!app.thread_store.thread_thoughts.contains_key("idle-t"));
    assert!(!app.thread_store.cancelling_threads.contains_key("idle-t"));
    assert!(!app.modals.has_permission_id("perm-idle-t"));
    assert!(!app.modals.has_permission_id("perm-deleted-t"));
}

#[test]
fn single_pane_cycle_focus_clears_inspector_and_exits_to_parent_composer() {
    let mut app = build_app_with_threads(&[("a1", ThreadKind::Agent)]);
    app.thread_store.thread_subagents.insert(
        "a1".to_string(),
        vec![make_subagent(
            "sa-1",
            "CycleWorker",
            SubagentStatus::Running,
        )],
    );
    rebuild_tree_nodes(&mut app);

    // Enter MANAGE, select subagent -> inspects sa-1
    app.handle_key_event(ctrl('g'));
    assert_eq!(app.interaction.focused_pane, FocusedPane::Tree);
    let sa_idx = app
        .thread_store
        .tree
        .nodes
        .iter()
        .position(|n| matches!(n, TreeNode::Subagent { subagent_id, .. } if subagent_id == "sa-1"))
        .unwrap();
    app.thread_store.tree.select_index(sa_idx);
    app.inspect_subagent("a1", "sa-1");
    assert!(!app.split.is_split());
    assert!(app.is_single_pane_subagent_inspector_active());

    // Pressing 'w' in MANAGE cycles focus off inspector -> clears inspected_subagent & focuses Composer
    app.handle_key_event(key(KeyCode::Char('w')));
    assert_eq!(app.interaction.inspected_subagent, None);
    assert_eq!(app.interaction.focused_pane, FocusedPane::Composer);
    assert!(!app.is_single_pane_subagent_inspector_active());

    // Re-inspect while in WRITE mode, then call cycle_split_focus(true) -> also clears inspector cleanly
    app.inspect_subagent("a1", "sa-1");
    app.interaction.focused_pane = FocusedPane::Composer;
    app.cycle_split_focus(true);
    assert_eq!(app.interaction.inspected_subagent, None);
    assert_eq!(app.interaction.focused_pane, FocusedPane::Composer);
}

#[test]
fn split_stage_exit_subagent_inspector_restores_stage_parent_or_pinned_slot_cleanly() {
    let mut app = build_app_with_threads(&[("a1", ThreadKind::Agent), ("a2", ThreadKind::Agent)]);
    app.thread_store.thread_subagents.insert(
        "a2".to_string(),
        vec![make_subagent(
            "sa-2",
            "StageWorker",
            SubagentStatus::Running,
        )],
    );
    rebuild_tree_nodes(&mut app);

    // Pin a1 in Slot 1; a2 is on Active Stage (Slot 2)
    app.execute_sidebar_command(":pin a1 1");
    assert!(app.split.focus_slot(SlotId::Slot2));
    app.thread_store.active_thread_id = "a2".to_string();
    app.split.active_stage = Some("a2".to_string());
    assert!(app.split.is_stage_focused());

    // Inspect a2's subagent on Stage in WRITE mode, then press Esc -> must stay on a2 (Stage), NOT jump to a1!
    app.inspect_subagent("a2", "sa-2");
    app.interaction.focused_pane = FocusedPane::Composer;
    app.handle_key_event(key(KeyCode::Esc));

    assert_eq!(app.interaction.inspected_subagent, None);
    assert_eq!(app.split.focused_pane, app.split.stage_slot_id());
    assert_eq!(app.thread_store.active_thread_id, "a2");
    assert_eq!(app.interaction.focused_pane, FocusedPane::Composer);
}

#[test]
fn live_stream_handles_seq_zero_reset_paused_scroll_and_reopen_fresh_fetch() {
    let mut app = build_app_with_threads(&[("a1", ThreadKind::Agent), ("a2", ThreadKind::Agent)]);
    app.thread_store.thread_subagents.insert(
        "a1".to_string(),
        vec![make_subagent(
            "sa-1",
            "ResetWorker",
            SubagentStatus::Running,
        )],
    );
    rebuild_tree_nodes(&mut app);

    // Non-inspected subagent updates track seq without populating inspected_subagent_snapshot
    apply_subagent_transcript_updated(
        &mut app,
        "a2",
        "sa-other",
        4,
        vec![SubagentTranscriptEntry {
            kind: SubagentTranscriptEntryKind::Message,
            title: "Other".to_string(),
            detail: None,
            timestamp_ms: None,
        }],
        true,
        true,
    );
    assert!(app.interaction.inspected_subagent_snapshot.is_none());

    app.inspect_subagent("a1", "sa-1");
    let many: Vec<SubagentTranscriptEntry> = (0..30)
        .map(|i| SubagentTranscriptEntry {
            kind: SubagentTranscriptEntryKind::Message,
            title: format!("Line {i}"),
            detail: None,
            timestamp_ms: Some(i as u64),
        })
        .collect();
    apply_subagent_transcript_updated(&mut app, "a1", "sa-1", 1, many, true, true);
    let _ = render_mut_to_string(&mut app, 100, 14);
    assert!(app.interaction.subagent_inspector_scroll.max_scroll > 0);

    // Pause auto_follow via PageUp; live update at seq=2 must NOT snap scroll_y back to bottom
    app.handle_key_event(key(KeyCode::PageUp));
    assert!(!app.interaction.subagent_inspector_scroll.auto_follow);
    let paused_y = app.interaction.subagent_inspector_scroll.scroll_y;
    apply_subagent_transcript_updated(
        &mut app,
        "a1",
        "sa-1",
        2,
        vec![SubagentTranscriptEntry {
            kind: SubagentTranscriptEntryKind::Message,
            title: "Paused tail".to_string(),
            detail: None,
            timestamp_ms: None,
        }],
        false,
        true,
    );
    let _ = render_mut_to_string(&mut app, 100, 14);
    assert!(!app.interaction.subagent_inspector_scroll.auto_follow);
    assert_eq!(app.interaction.subagent_inspector_scroll.scroll_y, paused_y);

    // Explicit seq=0 with replace=true resets stream
    apply_subagent_transcript_updated(
        &mut app,
        "a1",
        "sa-1",
        0,
        vec![SubagentTranscriptEntry {
            kind: SubagentTranscriptEntryKind::Status,
            title: "Restarted".to_string(),
            detail: None,
            timestamp_ms: None,
        }],
        true,
        false,
    );
    let snap = app
        .interaction
        .inspected_subagent_snapshot
        .as_ref()
        .unwrap();
    assert_eq!(snap.entries.len(), 1);
    assert_eq!(snap.entries[0].title, "Restarted");

    // Exit and re-open inspector -> fresh FetchSubagentTranscript queued at current gen IS accepted
    app.exit_subagent_inspector();
    assert_eq!(app.interaction.inspected_subagent, None);
    app.inspect_subagent("a1", "sa-1");
    app.apply_subagent_transcript_loaded(
        "a1",
        "sa-1",
        Some(SubagentTranscriptSnapshot {
            thread_id: "a1".to_string(),
            subagent_id: "sa-1".to_string(),
            role: "ResetWorker".to_string(),
            agent_type: "research".to_string(),
            model: Some("sonnet".to_string()),
            status: SubagentStatus::Running,
            started_at_ms: 1000,
            completed_at_ms: None,
            activity: None,
            has_rich_log: true,
            seq: 0,
            entries: vec![SubagentTranscriptEntry {
                kind: SubagentTranscriptEntryKind::Message,
                title: "Fresh RPC".to_string(),
                detail: None,
                timestamp_ms: None,
            }],
            truncated: false,
        }),
    );
    assert_eq!(
        app.interaction
            .inspected_subagent_snapshot
            .as_ref()
            .unwrap()
            .entries[0]
            .title,
        "Fresh RPC"
    );
}

#[test]
fn reconnect_preserves_deferred_permissions_for_active_threads_and_prunes_idle() {
    let mut app = build_app_with_threads(&[
        ("a1", ThreadKind::Agent),
        ("a2", ThreadKind::Agent),
        ("a3", ThreadKind::Agent),
    ]);
    app.switch_thread("a3");
    app.modals
        .deferred_permissions
        .push_back(PendingPermission {
            request_id: "def-active".to_string(),
            description: "Keep me".to_string(),
            thread_id: Some("a1".to_string()),
            tool_name: Some("bash".to_string()),
            options: Vec::new(),
            selected_idx: 0,
        });
    app.modals.permission_meta.insert(
        "def-active".to_string(),
        PermissionUiMeta {
            deferred: true,
            manually_deferred: true,
            ..PermissionUiMeta::default()
        },
    );
    app.modals
        .deferred_permissions
        .push_back(PendingPermission {
            request_id: "def-idle".to_string(),
            description: "Drop me".to_string(),
            thread_id: Some("a2".to_string()),
            tool_name: Some("bash".to_string()),
            options: Vec::new(),
            selected_idx: 0,
        });

    let session = HydratedSession {
        active_thread_id: "a3".to_string(),
        threads: vec![
            HydratedThread {
                id: "a1".to_string(),
                title: "A1".to_string(),
                active_user_node_id: Some("u1".to_string()),
                ..HydratedThread::default()
            },
            HydratedThread {
                id: "a2".to_string(),
                title: "A2".to_string(),
                active_user_node_id: None,
                ..HydratedThread::default()
            },
            HydratedThread {
                id: "a3".to_string(),
                title: "A3".to_string(),
                active_user_node_id: Some("u3".to_string()),
                ..HydratedThread::default()
            },
        ],
    };

    apply_reconnected_session(&mut app, &session, Vec::new());
    assert!(app.modals.has_permission_id("def-active"));
    assert!(!app.modals.has_permission_id("def-idle"));
    assert_eq!(app.modals.deferred_permission_count(), 1);
    assert_eq!(
        app.dopamine.unread_badges.get("a1").copied(),
        Some(UnreadBadge::Attention)
    );
}

#[test]
fn three_pin_stage_inspector_esc_in_write_mode_returns_to_pinned_parent_and_demounts_stage() {
    let mut app = build_app_with_threads(&[
        ("a1", ThreadKind::Agent),
        ("a2", ThreadKind::Agent),
        ("a3", ThreadKind::Agent),
    ]);
    app.thread_store.thread_subagents.insert(
        "a1".to_string(),
        vec![make_subagent(
            "sa-1",
            "PinnedWorker",
            SubagentStatus::Running,
        )],
    );
    rebuild_tree_nodes(&mut app);

    app.execute_sidebar_command(":pin a1 1");
    app.execute_sidebar_command(":pin a2 2");
    app.execute_sidebar_command(":pin a3 3");
    assert!(app.split.focus_slot(app.split.stage_slot_id()));
    app.inspect_subagent("a1", "sa-1");
    app.interaction.focused_pane = FocusedPane::Composer;
    let _ = render_mut_to_string(&mut app, 140, 32);
    assert_eq!(app.split.rendered_panes.len(), 4);

    app.handle_key_event(key(KeyCode::Esc));
    assert_eq!(app.interaction.inspected_subagent, None);
    assert_eq!(app.thread_store.active_thread_id, "a1");
    assert_eq!(app.interaction.focused_pane, FocusedPane::Composer);
    let _ = render_mut_to_string(&mut app, 140, 32);
    assert_eq!(app.split.rendered_panes.len(), 3);
}

#[test]
fn out_of_order_dispatch_id_rejected_and_sa1_sa2_sa1_keeps_nonzero_in_flight_id() {
    let mut app = build_app_with_threads(&[("a1", ThreadKind::Agent)]);
    app.thread_store.thread_subagents.insert(
        "a1".to_string(),
        vec![
            make_subagent("sa-1", "First", SubagentStatus::Running),
            make_subagent("sa-2", "Second", SubagentStatus::Running),
        ],
    );
    rebuild_tree_nodes(&mut app);

    app.inspect_subagent("a1", "sa-1");
    app.inspect_subagent("a1", "sa-2");
    app.inspect_subagent("a1", "sa-1");

    let (_, latest_id) = app
        .interaction
        .subagent_fetch_in_flight_id
        .clone()
        .expect("sa-1 -> sa-2 -> sa-1 must retain non-zero in-flight dispatch_id");
    assert!(latest_id >= 3, "expected latest_id >= 3, got {latest_id}");

    let make_snap = |title: &str| SubagentTranscriptSnapshot {
        thread_id: "a1".to_string(),
        subagent_id: "sa-1".to_string(),
        role: "First".to_string(),
        agent_type: "research".to_string(),
        model: Some("sonnet".to_string()),
        status: SubagentStatus::Running,
        started_at_ms: 1000,
        completed_at_ms: None,
        activity: None,
        has_rich_log: true,
        seq: 0,
        entries: vec![SubagentTranscriptEntry {
            kind: SubagentTranscriptEntryKind::Message,
            title: title.to_string(),
            detail: None,
            timestamp_ms: None,
        }],
        truncated: false,
    };

    app.apply_subagent_transcript_loaded_at(
        "a1",
        "sa-1",
        Some(make_snap("Fresh")),
        Some((0, 0, latest_id)),
    );
    assert_eq!(
        app.interaction
            .inspected_subagent_snapshot
            .as_ref()
            .unwrap()
            .entries[0]
            .title,
        "Fresh"
    );

    // Late out-of-order response from dispatch_id=1 must be rejected even after response arrival
    app.apply_subagent_transcript_loaded_at(
        "a1",
        "sa-1",
        Some(make_snap("Stale")),
        Some((0, 0, 1)),
    );
    assert_eq!(
        app.interaction
            .inspected_subagent_snapshot
            .as_ref()
            .unwrap()
            .entries[0]
            .title,
        "Fresh"
    );
}

#[test]
fn transient_none_rpc_response_preserves_streamed_subagent_entries() {
    let mut app = build_app_with_threads(&[("a1", ThreadKind::Agent)]);
    app.thread_store.thread_subagents.insert(
        "a1".to_string(),
        vec![make_subagent(
            "sa-1",
            "StreamWorker",
            SubagentStatus::Running,
        )],
    );
    rebuild_tree_nodes(&mut app);
    app.inspect_subagent("a1", "sa-1");

    apply_subagent_transcript_updated(
        &mut app,
        "a1",
        "sa-1",
        0,
        vec![SubagentTranscriptEntry {
            kind: SubagentTranscriptEntryKind::Message,
            title: "Streamed entry".to_string(),
            detail: Some("live output".to_string()),
            timestamp_ms: Some(10),
        }],
        false,
        true,
    );
    // Queue a fresh fetch at the current (seq=0, gen=1) watermark so a subsequent None response
    // passes the staleness check and would clobber the snapshot without the fix.
    apply_engine_event(
        &mut app,
        TuiEngineEvent::SubagentUpdated {
            thread_id: "a1".to_string(),
            subagent: make_subagent("sa-1", "StreamWorker", SubagentStatus::Running),
        },
    );

    app.apply_subagent_transcript_loaded("a1", "sa-1", None);
    let snap = app
        .interaction
        .inspected_subagent_snapshot
        .as_ref()
        .expect("None RPC failure must preserve existing streamed snapshot");
    assert_eq!(snap.entries.len(), 1);
    assert_eq!(snap.entries[0].title, "Streamed entry");
}

#[test]
fn stage_exit_subagent_inspector_in_manage_switches_thread_to_stage() {
    let mut app = build_app_with_threads(&[("a1", ThreadKind::Agent), ("a2", ThreadKind::Agent)]);
    app.thread_store.thread_subagents.insert(
        "a2".to_string(),
        vec![make_subagent(
            "sa-2",
            "StageWorker",
            SubagentStatus::Running,
        )],
    );
    rebuild_tree_nodes(&mut app);

    app.execute_sidebar_command(":pin a1 1");
    app.switch_thread("a1");
    assert!(app.split.focus_slot(app.split.stage_slot_id()));
    app.split.active_stage = Some("a2".to_string());
    app.inspect_subagent("a2", "sa-2");
    app.set_focus(FocusedPane::Tree);

    app.exit_subagent_inspector();
    assert_eq!(app.interaction.inspected_subagent, None);
    assert_eq!(app.split.focused_pane, app.split.stage_slot_id());
    assert_eq!(app.thread_store.active_thread_id, "a2");
}

#[test]
fn stage_focused_transcript_pane_guards_mutating_bindable_actions() {
    let mut app = build_app_with_threads(&[("a1", ThreadKind::Agent), ("a2", ThreadKind::Agent)]);
    app.thread_store.thread_subagents.insert(
        "a2".to_string(),
        vec![make_subagent(
            "sa-2",
            "StageWorker",
            SubagentStatus::Running,
        )],
    );
    rebuild_tree_nodes(&mut app);

    app.execute_sidebar_command(":pin a1 1");
    assert!(app.split.focus_slot(app.split.stage_slot_id()));
    app.split.active_stage = Some("a2".to_string());
    app.thread_store.active_thread_id = "a2".to_string();
    app.inspect_subagent("a2", "sa-2");
    app.apply_subagent_transcript_loaded(
        "a2",
        "sa-2",
        Some(SubagentTranscriptSnapshot {
            thread_id: "a2".to_string(),
            subagent_id: "sa-2".to_string(),
            role: "StageWorker".to_string(),
            agent_type: "research".to_string(),
            model: None,
            status: SubagentStatus::Running,
            started_at_ms: 1,
            completed_at_ms: None,
            activity: None,
            has_rich_log: true,
            seq: 0,
            entries: (0..25)
                .map(|i| SubagentTranscriptEntry {
                    kind: SubagentTranscriptEntryKind::Message,
                    title: format!("Row {i}"),
                    detail: None,
                    timestamp_ms: None,
                })
                .collect(),
            truncated: false,
        }),
    );
    let _ = render_mut_to_string(&mut app, 120, 18);

    app.ui_prefs
        .keymap
        .bind(BindableAction::NewAgent, "ctrl+f")
        .unwrap();
    app.set_focus(FocusedPane::Transcript);
    app.pending_actions.clear();

    // ctrl+f is bound to mutating NewAgent, but on Stage inspector it must be blocked by allowlist
    // and route to handle_key_subagent_inspector (full-page scroll down) without creating a thread.
    app.handle_key_event(ctrl('f'));
    assert!(!app
        .pending_actions
        .iter()
        .any(|a| matches!(a, AppAction::CreateRoot { .. })));
    assert!(app.is_subagent_inspector_visible());

    // Bound non-allowlisted key 'x' must show read-only notice rather than firing ForkThread
    app.ui_prefs
        .keymap
        .bind(BindableAction::ForkThread, "ctrl+x")
        .unwrap();
    app.handle_key_event(ctrl('x'));
    assert!(!app
        .pending_actions
        .iter()
        .any(|a| matches!(a, AppAction::ForkBranch { .. })));
    assert!(app
        .interaction
        .status_notice
        .as_deref()
        .is_some_and(|n| n.contains("read-only")));

    // Allowlisted action (ToggleZoom -> ctrl+z or EnterManageMode -> ctrl+g) still executes
    app.handle_key_event(ctrl('g'));
    assert_eq!(app.interaction.focused_pane, FocusedPane::Tree);
}

#[test]
fn reconnect_syncs_streaming_assistant_threads_with_hydrated_last_turn_and_appends_cleanly() {
    let mut app =
        build_app_with_threads(&[("a-user", ThreadKind::Agent), ("a-asst", ThreadKind::Agent)]);
    app.switch_thread("a-asst");
    app.thread_store
        .streaming_assistant_threads
        .insert("a-user".to_string());
    app.thread_store
        .streaming_assistant_threads
        .insert("a-asst".to_string());

    let session = HydratedSession {
        active_thread_id: "a-asst".to_string(),
        threads: vec![
            HydratedThread {
                id: "a-user".to_string(),
                title: "UserOnly".to_string(),
                turns: vec![HydratedTurn {
                    id: "u1".to_string(),
                    role: "user".to_string(),
                    content: "go".to_string(),
                }],
                active_user_node_id: Some("u1".to_string()),
                ..HydratedThread::default()
            },
            HydratedThread {
                id: "a-asst".to_string(),
                title: "AsstStarted".to_string(),
                turns: vec![
                    HydratedTurn {
                        id: "u2".to_string(),
                        role: "user".to_string(),
                        content: "go".to_string(),
                    },
                    HydratedTurn {
                        id: "asst-2".to_string(),
                        role: "assistant".to_string(),
                        content: "Hello".to_string(),
                    },
                ],
                active_user_node_id: Some("u2".to_string()),
                ..HydratedThread::default()
            },
        ],
    };

    apply_reconnected_session(&mut app, &session, Vec::new());

    // a-user has no assistant turn yet -> must NOT be in streaming_assistant_threads
    assert!(!app
        .thread_store
        .streaming_assistant_threads
        .contains("a-user"));
    // a-asst already hydrated an assistant turn -> MUST be in streaming_assistant_threads
    assert!(app
        .thread_store
        .streaming_assistant_threads
        .contains("a-asst"));

    // Subsequent StreamChunk on a-user emits ## Assistant header
    apply_engine_event(
        &mut app,
        TuiEngineEvent::StreamChunk {
            thread_id: "a-user".to_string(),
            content: "Started".to_string(),
        },
    );
    assert!(app
        .thread_store
        .thread_transcripts
        .get("a-user")
        .is_some_and(|t| t.contains("## Assistant\nStarted")));

    // Subsequent StreamChunk on a-asst appends directly to "Hello" without duplicate header or \n\n
    apply_engine_event(
        &mut app,
        TuiEngineEvent::StreamChunk {
            thread_id: "a-asst".to_string(),
            content: " world".to_string(),
        },
    );
    let md = &app.thread_store.active_transcript_md;
    assert!(
        md.contains("Hello world"),
        "expected 'Hello world' in:\n{md}"
    );
    assert_eq!(md.matches("## Agent (agy)").count(), 1, "{md}");
    assert_eq!(md.matches("## Assistant").count(), 0, "{md}");
}

#[test]
fn low_fixes_error_active_check_seq_zero_reset_and_has_rich_log_replace() {
    let errored = HydratedThread {
        id: "err-t".to_string(),
        status: ThreadStatus::Error,
        active_user_node_id: Some("stale-u1".to_string()),
        ..HydratedThread::default()
    };
    assert!(!hydration_thread_is_active(&errored));

    let mut app = build_app_with_threads(&[("a1", ThreadKind::Agent)]);
    app.thread_store.thread_subagents.insert(
        "a1".to_string(),
        vec![make_subagent("sa-1", "Worker", SubagentStatus::Running)],
    );
    rebuild_tree_nodes(&mut app);
    app.inspect_subagent("a1", "sa-1");

    // Incremental seq=0 followed by seq=0 with replace=true must reset cleanly
    apply_subagent_transcript_updated(
        &mut app,
        "a1",
        "sa-1",
        0,
        vec![SubagentTranscriptEntry {
            kind: SubagentTranscriptEntryKind::Message,
            title: "Initial".to_string(),
            detail: None,
            timestamp_ms: None,
        }],
        false,
        true,
    );
    assert!(
        app.interaction
            .inspected_subagent_snapshot
            .as_ref()
            .unwrap()
            .has_rich_log
    );

    apply_subagent_transcript_updated(
        &mut app,
        "a1",
        "sa-1",
        0,
        vec![SubagentTranscriptEntry {
            kind: SubagentTranscriptEntryKind::Status,
            title: "Replaced".to_string(),
            detail: None,
            timestamp_ms: None,
        }],
        true,
        false,
    );
    let snap = app
        .interaction
        .inspected_subagent_snapshot
        .as_ref()
        .unwrap();
    assert_eq!(snap.entries.len(), 1);
    assert_eq!(snap.entries[0].title, "Replaced");
    assert!(!snap.has_rich_log);
}

#[test]
fn mid_stream_fetch_reconciles_pending_deltas_and_deduplicates_by_snapshot_seq() {
    let mut app = build_app_with_threads(&[("a1", ThreadKind::Agent)]);
    app.thread_store.thread_subagents.insert(
        "a1".to_string(),
        vec![make_subagent("sa-1", "Worker", SubagentStatus::Running)],
    );
    rebuild_tree_nodes(&mut app);

    // Background update seq 1 arrived before user opened inspector.
    apply_subagent_transcript_updated(
        &mut app,
        "a1",
        "sa-1",
        1,
        vec![SubagentTranscriptEntry {
            kind: SubagentTranscriptEntryKind::Status,
            title: "Prompt".to_string(),
            detail: Some("Inspect repo".to_string()),
            timestamp_ms: None,
        }],
        false,
        true,
    );

    // User opens inspector -> FetchSubagentTranscript queued (watermark seq=1).
    app.inspect_subagent("a1", "sa-1");
    let (_, dispatch_id) = app.interaction.subagent_fetch_in_flight_id.clone().unwrap();

    // Case A: incremental delta seq=2 arrives BEFORE FetchSubagentTranscript returns (snap.seq=1).
    apply_subagent_transcript_updated(
        &mut app,
        "a1",
        "sa-1",
        2,
        vec![SubagentTranscriptEntry {
            kind: SubagentTranscriptEntryKind::Message,
            title: "Message".to_string(),
            detail: Some("Delta 2".to_string()),
            timestamp_ms: None,
        }],
        false,
        true,
    );
    let rpc_snap_at_1 = SubagentTranscriptSnapshot {
        thread_id: "a1".to_string(),
        subagent_id: "sa-1".to_string(),
        role: "Worker".to_string(),
        agent_type: "research".to_string(),
        model: None,
        status: SubagentStatus::Running,
        started_at_ms: 1000,
        completed_at_ms: None,
        activity: None,
        has_rich_log: true,
        seq: 1,
        entries: vec![SubagentTranscriptEntry {
            kind: SubagentTranscriptEntryKind::Status,
            title: "Prompt".to_string(),
            detail: Some("Inspect repo".to_string()),
            timestamp_ms: None,
        }],
        truncated: false,
    };
    app.apply_subagent_transcript_loaded_at(
        "a1",
        "sa-1",
        Some(rpc_snap_at_1),
        Some((1, 1, dispatch_id)),
    );
    let reconciled = app
        .interaction
        .inspected_subagent_snapshot
        .as_ref()
        .unwrap();
    assert_eq!(
        reconciled.entries.len(),
        2,
        "must retain seq 1 Prompt + seq 2 delta"
    );
    assert_eq!(reconciled.entries[0].title, "Prompt");
    assert_eq!(reconciled.entries[1].detail.as_deref(), Some("Delta 2"));

    // Case B: force refresh returns snap.seq=3 (already includes seq=3), and late push seq=3 arrives after -> no duplicate.
    apply_engine_event(
        &mut app,
        grein_tui::engine_port::TuiEngineEvent::SubagentUpdated {
            thread_id: "a1".to_string(),
            subagent: make_subagent("sa-1", "Worker", SubagentStatus::Running),
        },
    );
    let (_, dispatch_id_2) = app.interaction.subagent_fetch_in_flight_id.clone().unwrap();
    let rpc_snap_at_3 = SubagentTranscriptSnapshot {
        thread_id: "a1".to_string(),
        subagent_id: "sa-1".to_string(),
        role: "Worker".to_string(),
        agent_type: "research".to_string(),
        model: None,
        status: SubagentStatus::Running,
        started_at_ms: 1000,
        completed_at_ms: None,
        activity: None,
        has_rich_log: true,
        seq: 3,
        entries: vec![
            SubagentTranscriptEntry {
                kind: SubagentTranscriptEntryKind::Status,
                title: "Prompt".to_string(),
                detail: Some("Inspect repo".to_string()),
                timestamp_ms: None,
            },
            SubagentTranscriptEntry {
                kind: SubagentTranscriptEntryKind::ToolCall,
                title: "Read".to_string(),
                detail: Some("src/lib.rs".to_string()),
                timestamp_ms: None,
            },
        ],
        truncated: false,
    };
    app.apply_subagent_transcript_loaded_at(
        "a1",
        "sa-1",
        Some(rpc_snap_at_3),
        Some((2, 2, dispatch_id_2)),
    );
    apply_subagent_transcript_updated(
        &mut app,
        "a1",
        "sa-1",
        3,
        vec![SubagentTranscriptEntry {
            kind: SubagentTranscriptEntryKind::ToolCall,
            title: "Read".to_string(),
            detail: Some("src/lib.rs".to_string()),
            timestamp_ms: None,
        }],
        false,
        true,
    );
    let deduped = app
        .interaction
        .inspected_subagent_snapshot
        .as_ref()
        .unwrap();
    assert_eq!(
        deduped.entries.len(),
        2,
        "seq=3 push must be deduplicated after snap.seq=3"
    );
}
