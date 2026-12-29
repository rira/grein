use std::sync::Arc;

use tokio::sync::mpsc;

use super::dispatch::RunnerLocalEvent;
use super::reconnect::{
    apply_autocomplete_context_loaded, apply_reconnected_session, dispatch_fork_branch,
    handle_daemon_disconnected, handle_daemon_reconnected,
};
use crate::app::{App, AppAction, FocusedPane, SidebarView};
use crate::engine_port::{
    HydratedSession, HydratedThread, HydratedTurn, ThreadMeta, TuiEngineEvent, TuiEnginePort,
};
use grein_core::{ImageAttachment, ThreadKind};

fn img(label: &str) -> ImageAttachment {
    ImageAttachment {
        mime_type: "image/png".to_string(),
        data_base64: "AAAA".to_string(),
        label: Some(label.to_string()),
    }
}

#[test]
fn daemon_disconnected_sets_state_and_notice_and_reconnected_clears_and_queues_hydrate() {
    let mut app = App::default();
    handle_daemon_disconnected(&mut app, "broken pipe".to_string());
    assert_eq!(app.daemon_disconnected.as_deref(), Some("broken pipe"));
    assert_eq!(
        app.interaction.status_notice.as_deref(),
        Some("Background server disconnected (broken pipe) — reconnecting...")
    );
    assert!(app.has_active_animation());

    handle_daemon_reconnected(&mut app);
    assert_eq!(app.daemon_disconnected, None);
    assert!(!app.has_active_animation());
    assert_eq!(
        app.interaction.status_notice.as_deref(),
        Some("Reconnected to background server")
    );
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::HydrateSession)
    );
}

#[test]
fn reconnect_preserves_active_thread_draft_attachments_focus_and_sidebar_view() {
    let mut app = App {
        thread_store: crate::app::ThreadStore {
            active_thread_id: "thread-b".to_string(),
            ..Default::default()
        },
        composer: crate::app::ComposerState {
            input_buffer: "draft on B".to_string(),
            cursor_position: 5,
            pending_attachments: vec![img("b.png")],
            ..Default::default()
        },
        interaction: crate::app::InteractionState {
            focused_pane: FocusedPane::Transcript,
            ..Default::default()
        },
        worktree_panel: crate::app::WorktreePanelState {
            sidebar_view: SidebarView::Worktrees,
            ..Default::default()
        },
        ..Default::default()
    };
    app.thread_store
        .collapsed_threads
        .insert("thread-c".to_string());
    app.thread_store
        .last_visited_child
        .insert("thread-a".to_string(), "thread-b".to_string());
    app.thread_store
        .thread_pending_attachments
        .insert("thread-a".to_string(), vec![img("a.png")]);
    app.thread_store
        .thread_drafts
        .insert("thread-a".to_string(), "draft on A".to_string());

    let session = HydratedSession {
        active_thread_id: "thread-a".to_string(),
        threads: vec![
            HydratedThread {
                id: "thread-a".to_string(),
                title: "Thread A".to_string(),
                custom_name: None,
                agent_provider: None,
                turns: vec![HydratedTurn {
                    id: "turn-a".to_string(),
                    role: "user".to_string(),
                    content: "msg on A".to_string(),
                }],
                ..HydratedThread::default()
            },
            HydratedThread {
                id: "thread-b".to_string(),
                title: "Thread B".to_string(),
                custom_name: None,
                agent_provider: None,
                turns: vec![HydratedTurn {
                    id: "turn-b".to_string(),
                    role: "user".to_string(),
                    content: "msg on B".to_string(),
                }],
                ..HydratedThread::default()
            },
            HydratedThread {
                id: "thread-c".to_string(),
                title: "Thread C".to_string(),
                custom_name: None,
                agent_provider: None,
                turns: Vec::new(),
                ..HydratedThread::default()
            },
            HydratedThread {
                id: "term-1".to_string(),
                title: "Terminal 1".to_string(),
                custom_name: None,
                agent_provider: None,
                turns: Vec::new(),
                ..HydratedThread::default()
            },
            HydratedThread {
                id: "term-2".to_string(),
                title: "Terminal 2".to_string(),
                custom_name: None,
                agent_provider: None,
                turns: Vec::new(),
                ..HydratedThread::default()
            },
        ],
    };
    let meta = vec![
        ThreadMeta {
            thread_id: "thread-a".to_string(),
            kind: ThreadKind::Agent,
            cwd: Some("/repo-a".to_string()),
            ..ThreadMeta::default()
        },
        ThreadMeta {
            thread_id: "thread-b".to_string(),
            parent_thread_id: Some("thread-a".to_string()),
            kind: ThreadKind::Agent,
            cwd: Some("/repo-b".to_string()),
            ..ThreadMeta::default()
        },
        ThreadMeta {
            thread_id: "term-1".to_string(),
            kind: ThreadKind::Terminal,
            cwd: Some("/repo-a".to_string()),
            ..ThreadMeta::default()
        },
        ThreadMeta {
            thread_id: "term-2".to_string(),
            kind: ThreadKind::Terminal,
            cwd: Some("/repo-b".to_string()),
            ..ThreadMeta::default()
        },
    ];

    apply_reconnected_session(&mut app, &session, meta);

    assert_eq!(app.thread_store.active_thread_id, "thread-b");
    assert!(app.thread_store.active_transcript_md.contains("msg on B"));
    assert!(!app.thread_store.active_transcript_md.contains("msg on A"));
    assert_eq!(app.composer.input_buffer, "draft on B");
    assert_eq!(app.composer.cursor_position, 5);
    assert_eq!(app.composer.pending_attachments, vec![img("b.png")]);
    assert_eq!(
        app.thread_store.thread_pending_attachments.get("thread-a"),
        Some(&vec![img("a.png")])
    );
    assert_eq!(
        app.thread_store
            .thread_drafts
            .get("thread-a")
            .map(String::as_str),
        Some("draft on A")
    );
    assert_eq!(app.interaction.focused_pane, FocusedPane::Transcript);
    assert_eq!(app.worktree_panel.sidebar_view, SidebarView::Worktrees);
    assert!(app.thread_store.collapsed_threads.contains("thread-c"));
    assert_eq!(
        app.thread_store
            .last_visited_child
            .get("thread-a")
            .map(String::as_str),
        Some("thread-b")
    );
    assert!(app
        .pending_actions
        .iter()
        .any(|a| matches!(a, AppAction::PtySnapshot { thread_id, .. } if thread_id == "term-1")));
    assert!(app
        .pending_actions
        .iter()
        .any(|a| matches!(a, AppAction::PtySnapshot { thread_id, .. } if thread_id == "term-2")));
    assert!(app.pending_actions.iter().any(|a| matches!(
        a,
        AppAction::FetchAutocompleteContext { cwd: Some(c), .. } if c == "/repo-b"
    )));
}

#[test]
fn reconnect_preserves_split_layout_pins_stage_and_prunes_deleted_threads() {
    use crate::split::{SlotAssignment, SlotId, SplitLayout};

    let mut app = App {
        thread_store: crate::app::ThreadStore {
            active_thread_id: "thread-b".to_string(),
            ..Default::default()
        },
        ..Default::default()
    };
    app.split
        .pin_with_assignment(
            "thread-a",
            SlotAssignment {
                layout: SplitLayout::TwoEqual,
                pin_slot: 0,
                stage_slot: 1,
            },
        )
        .unwrap();
    app.split
        .pin_with_assignment(
            "thread-deleted",
            SlotAssignment {
                layout: SplitLayout::ThreeLeftOneRightTwo,
                pin_slot: 2,
                stage_slot: 1,
            },
        )
        .unwrap();
    app.split.active_stage = Some("thread-b".to_string());
    app.split.focus_slot(SlotId::Slot1);

    let session = HydratedSession {
        active_thread_id: "thread-a".to_string(),
        threads: vec![
            HydratedThread {
                id: "thread-a".to_string(),
                title: "Thread A".to_string(),
                custom_name: None,
                agent_provider: None,
                turns: Vec::new(),
                ..HydratedThread::default()
            },
            HydratedThread {
                id: "thread-b".to_string(),
                title: "Thread B".to_string(),
                custom_name: None,
                agent_provider: None,
                turns: Vec::new(),
                ..HydratedThread::default()
            },
        ],
    };

    apply_reconnected_session(&mut app, &session, Vec::new());

    assert_eq!(app.thread_store.active_thread_id, "thread-b");
    assert_eq!(app.split.pinned, vec!["thread-a".to_string()]);
    assert_eq!(app.split.layout, SplitLayout::TwoEqual);
    assert_eq!(app.split.stage_slot, 1);
    assert_eq!(app.split.focused_pane, SlotId::Slot1);
}

#[test]
fn reconnect_aligns_focus_when_previously_active_focused_pin_was_deleted() {
    use crate::split::{SlotAssignment, SlotId, SplitLayout};

    let mut app = App {
        thread_store: crate::app::ThreadStore {
            active_thread_id: "thread-a".to_string(),
            ..Default::default()
        },
        ..Default::default()
    };
    app.split
        .pin_with_assignment(
            "thread-a",
            SlotAssignment {
                layout: SplitLayout::TwoEqual,
                pin_slot: 0,
                stage_slot: 1,
            },
        )
        .unwrap();
    app.split
        .pin_with_assignment(
            "thread-b",
            SlotAssignment {
                layout: SplitLayout::ThreeLeftOneRightTwo,
                pin_slot: 1,
                stage_slot: 2,
            },
        )
        .unwrap();
    app.split.active_stage = Some("thread-c".to_string());
    app.split.focus_slot(SlotId::Slot1);

    let session = HydratedSession {
        active_thread_id: "thread-b".to_string(),
        threads: vec![
            HydratedThread {
                id: "thread-b".to_string(),
                title: "Thread B".to_string(),
                custom_name: None,
                agent_provider: None,
                turns: Vec::new(),
                ..HydratedThread::default()
            },
            HydratedThread {
                id: "thread-c".to_string(),
                title: "Thread C".to_string(),
                custom_name: None,
                agent_provider: None,
                turns: Vec::new(),
                ..HydratedThread::default()
            },
        ],
    };

    apply_reconnected_session(&mut app, &session, Vec::new());

    assert_eq!(app.thread_store.active_thread_id, "thread-b");
    assert_eq!(app.split.focused_thread_id(), Some("thread-b"));
}

#[test]
fn reconnect_clears_stale_draft_when_prev_active_thread_no_longer_exists() {
    let mut app = App {
        thread_store: crate::app::ThreadStore {
            active_thread_id: "deleted-thread".to_string(),
            ..Default::default()
        },
        composer: crate::app::ComposerState {
            input_buffer: "stale draft".to_string(),
            pending_attachments: vec![img("stale.png")],
            ..Default::default()
        },
        ..Default::default()
    };
    app.thread_store
        .thread_drafts
        .insert("thread-a".to_string(), "draft on A".to_string());

    let session = HydratedSession {
        active_thread_id: "thread-a".to_string(),
        threads: vec![HydratedThread {
            id: "thread-a".to_string(),
            title: "Thread A".to_string(),
            custom_name: None,
            agent_provider: None,
            turns: Vec::new(),
            ..HydratedThread::default()
        }],
    };

    apply_reconnected_session(&mut app, &session, Vec::new());

    assert_eq!(app.thread_store.active_thread_id, "thread-a");
    assert_eq!(app.composer.input_buffer, "draft on A");
    assert!(app.composer.pending_attachments.is_empty());
}

#[test]
fn autocomplete_context_loaded_discards_stale_cwd_responses() {
    let mut app = App {
        thread_store: crate::app::ThreadStore {
            active_thread_id: "thread-b".to_string(),
            ..Default::default()
        },
        composer: crate::app::ComposerState {
            autocomplete_workspace_files: vec!["b.rs".to_string()],
            ..Default::default()
        },
        ..Default::default()
    };
    app.thread_store.thread_meta.insert(
        "thread-b".to_string(),
        ThreadMeta {
            thread_id: "thread-b".to_string(),
            kind: ThreadKind::Agent,
            cwd: Some("/repo-b".to_string()),
            ..ThreadMeta::default()
        },
    );

    apply_autocomplete_context_loaded(
        &mut app,
        Some("/repo-a".to_string()),
        0,
        vec!["old prompt".to_string()],
        vec!["a.rs".to_string()],
    );
    assert_eq!(app.composer.autocomplete_workspace_files, vec!["b.rs"]);

    apply_autocomplete_context_loaded(
        &mut app,
        Some("/repo-b".to_string()),
        0,
        vec!["new prompt".to_string()],
        vec!["b2.rs".to_string()],
    );
    assert_eq!(app.composer.autocomplete_workspace_files, vec!["b2.rs"]);
    assert_eq!(app.composer.autocomplete_recent_prompts, vec!["new prompt"]);
    assert_eq!(
        app.composer.last_autocomplete_cwd.as_deref(),
        Some("/repo-b")
    );
}

#[test]
fn autocomplete_context_loaded_discards_stale_generation_even_for_matching_cwd() {
    let mut app = App::new();
    app.thread_store.threads = vec![
        crate::app::ThreadItem {
            id: "thread-a".to_string(),
            title: "A".to_string(),
            custom_name: None,
            anchors: Vec::new(),
        },
        crate::app::ThreadItem {
            id: "thread-b".to_string(),
            title: "B".to_string(),
            custom_name: None,
            anchors: Vec::new(),
        },
    ];
    app.thread_store.thread_meta.insert(
        "thread-a".to_string(),
        ThreadMeta {
            thread_id: "thread-a".to_string(),
            kind: ThreadKind::Agent,
            cwd: Some("/repo-a".to_string()),
            ..ThreadMeta::default()
        },
    );
    app.thread_store.thread_meta.insert(
        "thread-b".to_string(),
        ThreadMeta {
            thread_id: "thread-b".to_string(),
            kind: ThreadKind::Agent,
            cwd: Some("/repo-b".to_string()),
            ..ThreadMeta::default()
        },
    );
    app.thread_store.active_thread_id = "thread-a".to_string();
    app.queue_autocomplete_context_fetch(Some("/repo-a".to_string()));
    let gen_1 = app.composer.autocomplete_context_generation;
    assert_eq!(gen_1, 1);

    app.switch_thread("thread-b");
    let gen_2 = app.composer.autocomplete_context_generation;
    assert_eq!(gen_2, 2);

    app.switch_thread("thread-a");
    let gen_3 = app.composer.autocomplete_context_generation;
    assert_eq!(gen_3, 3);
    assert_eq!(
        app.pending_actions.back(),
        Some(&AppAction::FetchAutocompleteContext {
            cwd: Some("/repo-a".to_string()),
            generation: 3,
        })
    );

    apply_autocomplete_context_loaded(
        &mut app,
        Some("/repo-a".to_string()),
        gen_1,
        vec!["stale prompt".to_string()],
        vec!["stale_a.rs".to_string()],
    );
    assert!(app.composer.autocomplete_workspace_files.is_empty());

    apply_autocomplete_context_loaded(
        &mut app,
        Some("/repo-b".to_string()),
        gen_2,
        vec!["b prompt".to_string()],
        vec!["b.rs".to_string()],
    );
    assert!(app.composer.autocomplete_workspace_files.is_empty());

    apply_autocomplete_context_loaded(
        &mut app,
        Some("/repo-a".to_string()),
        gen_3,
        vec!["fresh prompt".to_string()],
        vec!["fresh_a.rs".to_string()],
    );
    assert_eq!(
        app.composer.autocomplete_workspace_files,
        vec!["fresh_a.rs"]
    );
    assert_eq!(
        app.composer.autocomplete_recent_prompts,
        vec!["fresh prompt"]
    );
}

struct ForkMockEngine;

#[async_trait::async_trait]
impl TuiEnginePort for ForkMockEngine {
    async fn hydrate_session(&self) -> std::io::Result<HydratedSession> {
        unreachable!()
    }
    async fn send_turn(&self, _thread_id: &str, _prompt: &str) -> std::io::Result<()> {
        Ok(())
    }
    async fn fork_thread(&self, _thread_id: &str, _anchor_id: &str) -> std::io::Result<String> {
        Ok("fork-1".to_string())
    }
    async fn merge_thread(&self, _source_id: &str, _target_id: &str) -> std::io::Result<()> {
        Ok(())
    }
    async fn resolve_permission(&self, _request_id: &str, _approved: bool) -> std::io::Result<()> {
        Ok(())
    }
    async fn subscribe_events(&self) -> std::io::Result<mpsc::UnboundedReceiver<TuiEngineEvent>> {
        let (_tx, rx) = mpsc::unbounded_channel();
        Ok(rx)
    }
    async fn thread_metadata(&self) -> Result<Vec<ThreadMeta>, String> {
        Ok(Vec::new())
    }
}

#[tokio::test]
async fn dispatch_fork_branch_emits_optimistic_cwd_before_thread_created() {
    let engine: Arc<dyn TuiEnginePort> = Arc::new(ForkMockEngine);
    let (local_tx, mut local_rx) = mpsc::unbounded_channel();
    let (err_tx, _err_rx) = mpsc::unbounded_channel();
    dispatch_fork_branch(
        engine,
        "root-1".to_string(),
        Some("Fork".to_string()),
        Some("/repo-parent".to_string()),
        Some("/repo-parent".to_string()),
        local_tx,
        err_tx,
        false,
    );
    let first = local_rx.recv().await.expect("first local event");
    let second = local_rx.recv().await.expect("second local event");
    match first {
        RunnerLocalEvent::OptimisticThreadMeta(meta) => {
            assert_eq!(meta.thread_id, "fork-1");
            assert_eq!(meta.cwd.as_deref(), Some("/repo-parent"));
            assert_eq!(meta.workspace_root.as_deref(), Some("/repo-parent"));
        }
        _ => panic!("expected OptimisticThreadMeta before ThreadCreated"),
    }
    match second {
        RunnerLocalEvent::Engine(TuiEngineEvent::ThreadCreated { thread }) => {
            assert_eq!(thread.id, "fork-1");
        }
        _ => panic!("expected ThreadCreated second"),
    }
}

#[test]
fn apply_hydrated_session_clears_authoritative_meta_ids_and_rebuilds_thread_index() {
    use crate::runner::engine_events::apply_hydrated_session;
    let mut app = App::default();
    app.thread_store
        .authoritative_meta_ids
        .insert("stale-id".to_string());
    app.thread_store
        .thread_index
        .insert("stale-id".to_string(), 99);

    apply_hydrated_session(
        &mut app,
        &HydratedSession {
            active_thread_id: "h2".to_string(),
            threads: vec![
                HydratedThread {
                    id: "h1".to_string(),
                    title: "H1".to_string(),
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "h2".to_string(),
                    title: "H2".to_string(),
                    ..HydratedThread::default()
                },
            ],
        },
    );

    assert!(app.thread_store.authoritative_meta_ids.is_empty());
    assert_eq!(app.thread_store.thread_index.get("stale-id"), None);
    assert_eq!(app.thread_store.thread_index.get("h1"), Some(&0));
    assert_eq!(app.thread_store.thread_index.get("h2"), Some(&1));
}

#[test]
fn hydrated_active_thread_with_stale_last_activity_resolves_to_stalled() {
    use crate::render::live_phase::{
        resolve_live_thread_phase_at, LiveThreadPhase, DEFAULT_TURN_STALL_THRESHOLD_MS,
    };
    use crate::runner::engine_events::apply_hydrated_session;

    let now_ms = 5_000_000u64;
    let twenty_min_ago = now_ms - 20 * 60 * 1000;
    let mut app = App::default();
    apply_hydrated_session(
        &mut app,
        &HydratedSession {
            active_thread_id: "t-stale".to_string(),
            threads: vec![HydratedThread {
                id: "t-stale".to_string(),
                title: "Stale Turn".to_string(),
                active_user_node_id: Some("u-stale".to_string()),
                turn_started_at_ms: Some(twenty_min_ago - 60_000),
                last_activity_at_ms: Some(twenty_min_ago),
                ..HydratedThread::default()
            }],
        },
    );

    const {
        assert!(DEFAULT_TURN_STALL_THRESHOLD_MS <= 20 * 60 * 1000);
    }
    assert_eq!(
        app.thread_store.thread_last_acp_activity_ms.get("t-stale"),
        Some(&twenty_min_ago)
    );
    assert_eq!(
        resolve_live_thread_phase_at(&app, "t-stale", now_ms),
        LiveThreadPhase::Stalled { silent_s: 1200 }
    );
}

#[test]
fn reconnect_runtime_snapshot_preserves_acp_activity_monotonically() {
    let mut app = App::default();
    app.thread_store.active_thread_id = "t-active".to_string();
    app.thread_store
        .thread_statuses
        .insert("t-active".to_string(), "waiting".to_string());
    app.thread_store
        .thread_last_acp_activity_ms
        .insert("t-active".to_string(), 900_000);

    let session = HydratedSession {
        active_thread_id: "t-active".to_string(),
        threads: vec![HydratedThread {
            id: "t-active".to_string(),
            title: "Active".to_string(),
            active_user_node_id: Some("u-active".to_string()),
            turn_started_at_ms: Some(100_000),
            last_activity_at_ms: Some(500_000),
            ..HydratedThread::default()
        }],
    };

    apply_reconnected_session(&mut app, &session, Vec::new());
    assert_eq!(
        app.thread_store.thread_last_acp_activity_ms.get("t-active"),
        Some(&900_000)
    );

    let newer_session = HydratedSession {
        active_thread_id: "t-active".to_string(),
        threads: vec![HydratedThread {
            id: "t-active".to_string(),
            title: "Active".to_string(),
            active_user_node_id: Some("u-active".to_string()),
            turn_started_at_ms: Some(100_000),
            last_activity_at_ms: Some(1_200_000),
            ..HydratedThread::default()
        }],
    };

    apply_reconnected_session(&mut app, &newer_session, Vec::new());
    assert_eq!(
        app.thread_store.thread_last_acp_activity_ms.get("t-active"),
        Some(&1_200_000)
    );
}

#[test]
fn apply_resumed_thread_preserves_active_activity_timestamps() {
    let mut app = App::default();
    let now_ms = crate::status::now_epoch_ms();
    let twenty_min_ago = now_ms.saturating_sub(20 * 60 * 1000);
    let started = twenty_min_ago.saturating_sub(60_000);
    crate::runner::engine_events::apply_resumed_thread(
        &mut app,
        HydratedThread {
            id: "t-1".to_string(),
            title: "Resumed Stalled".to_string(),
            active_user_node_id: Some("u-1".to_string()),
            turn_started_at_ms: Some(started),
            last_activity_at_ms: Some(twenty_min_ago),
            ..HydratedThread::default()
        },
        None,
    );
    assert_eq!(
        app.thread_store.thread_turn_started_ms.get("t-1"),
        Some(&started)
    );
    assert_eq!(
        app.thread_store.thread_last_acp_activity_ms.get("t-1"),
        Some(&twenty_min_ago)
    );
    assert_eq!(
        crate::render::live_phase::resolve_live_thread_phase_at(&app, "t-1", now_ms),
        crate::render::live_phase::LiveThreadPhase::Stalled { silent_s: 1200 }
    );
}

#[test]
fn apply_resumed_thread_overwrites_stale_status_purges_permissions_and_clears_plan() {
    use crate::app::{PendingPermission, PermissionUiMeta};
    use crate::engine_port::{PlanEntry, PlanEntryStatus, ThreadStatus};

    let mut app = App::default();
    app.thread_store
        .thread_statuses
        .insert("t-1".to_string(), "streaming".to_string());
    app.push_permission_with_meta(
        PendingPermission {
            request_id: "perm-1".to_string(),
            description: "run cmd".to_string(),
            thread_id: Some("t-1".to_string()),
            tool_name: Some("shell".to_string()),
            options: Vec::new(),
            selected_idx: 0,
        },
        PermissionUiMeta::default(),
    );
    app.thread_store.thread_plans.insert(
        "t-1".to_string(),
        vec![PlanEntry {
            content: "step".to_string(),
            status: PlanEntryStatus::Pending,
            priority: None,
        }],
    );
    app.thread_store
        .thread_plan_collapsed
        .insert("t-1".to_string(), true);

    crate::runner::engine_events::apply_resumed_thread(
        &mut app,
        HydratedThread {
            id: "t-1".to_string(),
            title: "Resumed Idle".to_string(),
            status: ThreadStatus::Idle,
            ..HydratedThread::default()
        },
        None,
    );

    assert_eq!(
        app.thread_store
            .thread_statuses
            .get("t-1")
            .map(String::as_str),
        Some("idle")
    );
    assert!(!app.modals.has_permission_id("perm-1"));
    assert!(!app.thread_store.thread_plans.contains_key("t-1"));
    assert!(!app.thread_store.thread_plan_collapsed.contains_key("t-1"));
}

#[test]
fn apply_hydrated_session_and_reconnect_clear_trace_inspector() {
    use crate::app::trace_inspector::TraceInspectorState;

    let mut app = App::default();
    app.interaction.trace_inspector = Some(TraceInspectorState::new("deleted-thread"));

    let session = HydratedSession {
        active_thread_id: "t-keep".to_string(),
        threads: vec![HydratedThread {
            id: "t-keep".to_string(),
            title: "Keep".to_string(),
            ..HydratedThread::default()
        }],
    };

    super::engine_events::apply_hydrated_session(&mut app, &session);
    assert!(app.interaction.trace_inspector.is_none());

    app.interaction.trace_inspector = Some(TraceInspectorState::new("deleted-thread"));
    apply_reconnected_session(&mut app, &session, Vec::new());
    assert!(app.interaction.trace_inspector.is_none());
}
