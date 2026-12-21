use super::*;
use crate::app::AppAction;
use crate::runner::engine_events;
use crate::TuiEnginePort;

#[test]
fn engine_events_handle_daemon_disconnected_and_reconnected() {
    let mut app = App::default();
    apply_engine_event(
        &mut app,
        TuiEngineEvent::DaemonDisconnected {
            reason: "socket closed".to_string(),
        },
    );
    assert_eq!(app.daemon_disconnected.as_deref(), Some("socket closed"));
    assert_eq!(
        app.interaction.status_notice.as_deref(),
        Some("Background server disconnected (socket closed) — reconnecting...")
    );

    apply_engine_event(&mut app, TuiEngineEvent::DaemonReconnected);
    assert_eq!(app.daemon_disconnected, None);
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
fn thread_metadata_updated_refreshes_autocomplete_when_active_agent_cwd_changes() {
    let mut app = App {
        thread_store: crate::app::ThreadStore {
            active_thread_id: "r1".to_string(),
            ..Default::default()
        },
        composer: crate::app::ComposerState {
            last_autocomplete_cwd: Some("/tmp/old".to_string()),
            ..Default::default()
        },
        ..Default::default()
    };
    apply_engine_event(
        &mut app,
        TuiEngineEvent::ThreadMetadataUpdated {
            meta: vec![ThreadMeta {
                thread_id: "r1".to_string(),
                kind: grein_core::ThreadKind::Agent,
                cwd: Some("/tmp/new".to_string()),
                ..ThreadMeta::default()
            }],
        },
    );
    assert_eq!(app.composer.last_autocomplete_cwd.as_deref(), Some("/tmp/new"));
    assert_eq!(
        app.pending_actions.pop_back(),
        Some(AppAction::FetchAutocompleteContext {
            cwd: Some("/tmp/new".to_string()),
            generation: 1,
        })
    );

    apply_engine_event(
        &mut app,
        TuiEngineEvent::ThreadMetadataUpdated {
            meta: vec![ThreadMeta {
                thread_id: "r1".to_string(),
                kind: grein_core::ThreadKind::Agent,
                cwd: Some("/tmp/new".to_string()),
                ..ThreadMeta::default()
            }],
        },
    );
    assert!(app.pending_actions.is_empty());
}

#[test]
fn thread_deleted_clears_matching_pending_modals_and_agent_picker() {
    use crate::app::{
        AgentPickerModal, OverlayModal, PendingProfileEnterConfirm, PendingThreadDelete, ThreadItem,
        ThreadStore,
    };
    let mut app = App {
        thread_store: ThreadStore {
            active_thread_id: "t1".to_string(),
            threads: vec![
                ThreadItem {
                    id: "t1".to_string(),
                    title: "Keep".to_string(),
                    custom_name: None,
                    anchors: Vec::new(),
                },
                ThreadItem {
                    id: "t2".to_string(),
                    title: "Gone".to_string(),
                    custom_name: None,
                    anchors: Vec::new(),
                },
            ],
            ..Default::default()
        },
        ..Default::default()
    };
    app.modals.set_profile_enter(PendingProfileEnterConfirm {
        target_thread_id: "t2".to_string(),
        target_profile: "prod".to_string(),
        badge: "PROD".to_string(),
        badge_tone: None,
        enter_write: true,
    });
    app.modals.set_thread_delete(PendingThreadDelete {
        thread_id: "t2".to_string(),
        title: "Gone".to_string(),
    });
    app.modals.active = Some(OverlayModal::AgentPicker(AgentPickerModal {
        selected_idx: 0,
        target_thread_id: "t2".to_string(),
    }));

    apply_engine_event(
        &mut app,
        TuiEngineEvent::ThreadDeleted {
            thread_id: "t2".to_string(),
            next_active_thread_id: "t1".to_string(),
        },
    );
    assert!(app.modals.profile_enter().is_none());
    assert!(app.modals.thread_delete().is_none());
    assert!(app.agent_picker().is_none());
}

fn sample_cache_key(thread_id: &str) -> crate::app::TranscriptCacheKey {
    crate::app::TranscriptCacheKey {
        thread_id: thread_id.to_string(),
        inner_width: 80,
        truecolor: true,
        theme_fp: 1,
        content_fp: 2,
        content_len: 3,
        use_blocks: false,
        blocks_count: 0,
        show_turn_receipts: true,
        running_tool_elapsed_sec: None,
    }
}

#[test]
fn apply_hydrated_session_clears_modals_permissions_selection_snapshot_and_reverts_theme_preview() {
    use crate::app::{OverlayModal, PendingPermission, RenamePromptState, ThreadItem, ThreadStore, UrgentModal};
    use crate::render::SettingsModalHitMap;
    use crate::engine_port::{HydratedSession, HydratedThread, PtyScreenSnapshot};
    use crate::selection::{PaneSelection, SelectionPane};
    use crate::theme::{SettingsModalTab, ThemePreset};

    let mut app = App {
        thread_store: ThreadStore {
            active_thread_id: "t1".to_string(),
            threads: vec![ThreadItem {
                id: "t1".to_string(),
                title: "Keep".to_string(),
                custom_name: None,
                anchors: Vec::new(),
            }],
            ..Default::default()
        },
        ..Default::default()
    };

    app.open_theme_picker_on_tab(SettingsModalTab::Themes);
    // Preview another theme without confirming
    app.ui_prefs.theme_preset = ThemePreset::CatppuccinLatte;
    app.recompute_theme_palette();
    app.interaction.settings_modal_hit_map = Some(SettingsModalHitMap {
        popup_area: ratatui::layout::Rect::default(),
        prev_tab_rect: ratatui::layout::Rect::default(),
        next_tab_rect: ratatui::layout::Rect::default(),
        tab_rects: [
            (SettingsModalTab::Themes, ratatui::layout::Rect::default()),
            (SettingsModalTab::Colors, ratatui::layout::Rect::default()),
            (SettingsModalTab::Settings, ratatui::layout::Rect::default()),
        ],
        list_area: ratatui::layout::Rect::default(),
        scroll_offset: 0,
        item_count: 0,
    });
    app.modals
        .urgent_queue
        .push_back(UrgentModal::Permission(PendingPermission::simple("req-1", "allow?")));
    app.interaction.pane_selection = Some(PaneSelection {
        pane: SelectionPane::Transcript,
        thread_id: Some("t1".to_string()),
        anchor: (0, 0),
        focus: (0, 2),
        dragging: false,
        drag_moved: true,
        press_pos: None,
        cell_cols: None,
        selected_text: Some("hi".to_string()),
    });
    app.interaction.frozen_pty_snapshot = Some(("t1".to_string(), PtyScreenSnapshot::default()));
    app.interaction.rename_prompt = Some(RenamePromptState {
        thread_id: "t1".to_string(),
        buffer: "new".to_string(),
        cursor: 3,
    });
    app.render_cache
        .insert_base(sample_cache_key("t1"), Vec::new(), Vec::new());

    apply_hydrated_session(
        &mut app,
        &HydratedSession {
            active_thread_id: "t1".to_string(),
            threads: vec![HydratedThread {
                id: "t1".to_string(),
                title: "Keep".to_string(),
                ..HydratedThread::default()
            }],
        },
    );

    assert!(app.modals.urgent_queue.is_empty(), "hydration must clear urgent permissions");
    assert!(app.modals.active.is_none());
    assert!(app.interaction.settings_modal_hit_map.is_none());
    assert!(app.interaction.pane_selection.is_none());
    assert!(app.interaction.frozen_pty_snapshot.is_none());
    assert!(app.interaction.rename_prompt.is_none());
    assert_eq!(app.ui_prefs.theme_preset, ThemePreset::TokyoNight);
    assert!(app.render_cache.get_base(&sample_cache_key("t1")).is_none());

    // QuickSwitcher & Help overlays are also cleared on hydration
    app.open_quick_switcher();
    assert!(matches!(app.modals.active, Some(OverlayModal::QuickSwitcher(_))));
    apply_hydrated_session(
        &mut app,
        &HydratedSession {
            active_thread_id: "t1".to_string(),
            threads: vec![HydratedThread {
                id: "t1".to_string(),
                title: "Keep".to_string(),
                ..HydratedThread::default()
            }],
        },
    );
    assert!(app.modals.active.is_none());

    app.open_help_modal();
    assert!(app.modals.is_help_active());
    apply_hydrated_session(
        &mut app,
        &HydratedSession {
            active_thread_id: "t1".to_string(),
            threads: vec![HydratedThread {
                id: "t1".to_string(),
                title: "Keep".to_string(),
                ..HydratedThread::default()
            }],
        },
    );
    assert!(app.modals.active.is_none());
}

#[test]
fn thread_deleted_clears_permissions_rename_prompt_quick_switcher_render_cache_and_unread() {
    use crate::app::{PendingPermission, RenamePromptState, ThreadItem, ThreadStore, UrgentModal};
    use crate::selection::{PaneSelection, SelectionPane};

    let mut app = App {
        thread_store: ThreadStore {
            active_thread_id: "t1".to_string(),
            threads: vec![
                ThreadItem {
                    id: "t1".to_string(),
                    title: "Keep".to_string(),
                    custom_name: None,
                    anchors: Vec::new(),
                },
                ThreadItem {
                    id: "t2".to_string(),
                    title: "Gone".to_string(),
                    custom_name: None,
                    anchors: Vec::new(),
                },
            ],
            ..Default::default()
        },
        ..Default::default()
    };

    let mut perm_t2 = PendingPermission::simple("perm-2", "run?");
    perm_t2.thread_id = Some("t2".to_string());
    let mut perm_t1 = PendingPermission::simple("perm-1", "keep?");
    perm_t1.thread_id = Some("t1".to_string());
    app.modals.urgent_queue.push_back(UrgentModal::Permission(perm_t2));
    app.modals.urgent_queue.push_back(UrgentModal::Permission(perm_t1));

    app.interaction.rename_prompt = Some(RenamePromptState {
        thread_id: "t2".to_string(),
        buffer: "draft".to_string(),
        cursor: 5,
    });
    app.interaction.pane_selection = Some(PaneSelection {
        pane: SelectionPane::Transcript,
        thread_id: Some("t2".to_string()),
        anchor: (0, 0),
        focus: (0, 1),
        dragging: false,
        drag_moved: true,
        press_pos: None,
        cell_cols: None,
        selected_text: Some("x".to_string()),
    });
    app.open_quick_switcher();
    assert_eq!(app.modals.quick_switcher().unwrap().items.len(), 2);
    app.render_cache
        .insert_base(sample_cache_key("t2"), Vec::new(), Vec::new());
    app.dopamine
        .unread_badges
        .insert("t2".to_string(), crate::app::UnreadBadge::Completed);

    apply_engine_event(
        &mut app,
        TuiEngineEvent::ThreadDeleted {
            thread_id: "t2".to_string(),
            next_active_thread_id: "t1".to_string(),
        },
    );

    assert_eq!(app.modals.urgent_queue.len(), 1);
    assert!(matches!(
        app.modals.urgent_queue.front(),
        Some(UrgentModal::Permission(p)) if p.request_id == "perm-1"
    ));
    assert!(app.interaction.rename_prompt.is_none());
    assert!(app.interaction.pane_selection.is_none());
    let qs = app.modals.quick_switcher().unwrap();
    assert_eq!(qs.items.len(), 1);
    assert_eq!(qs.items[0].thread_id, "t1");
    assert!(app.render_cache.get_base(&sample_cache_key("t2")).is_none());
    assert!(!app.dopamine.unread_badges.contains_key("t2"));
}

#[test]
fn execute_clear_command_removes_render_cache_and_unread_badge() {
    use crate::app::{ActiveModal, ThreadItem, ThreadStore};

    let mut app = App {
        thread_store: ThreadStore {
            active_thread_id: "a1".to_string(),
            threads: vec![ThreadItem {
                id: "a1".to_string(),
                title: "Agent".to_string(),
                custom_name: None,
                anchors: Vec::new(),
            }],
            ..Default::default()
        },
        ..Default::default()
    };
    app.render_cache
        .insert_base(sample_cache_key("a1"), Vec::new(), Vec::new());
    app.dopamine
        .unread_badges
        .insert("a1".to_string(), crate::app::UnreadBadge::Completed);

    // Empty transcript clears immediately without confirmation
    app.execute_sidebar_command(":clear");
    assert!(app.render_cache.get_base(&sample_cache_key("a1")).is_none());
    assert!(!app.dopamine.unread_badges.contains_key("a1"));

    // Non-empty transcript routes through PendingActionConfirm before clearing
    app.pending_actions.clear();
    app.thread_store.active_transcript_md = "# User: hello\n\n## Agent (agy)\nhi\n\n".to_string();
    app.render_cache
        .insert_base(sample_cache_key("a1"), Vec::new(), Vec::new());
    app.dopamine
        .unread_badges
        .insert("a1".to_string(), crate::app::UnreadBadge::Completed);
    app.execute_sidebar_command(":clear");
    assert_eq!(app.top_modal(), Some(ActiveModal::ActionConfirm));
    assert!(app.pending_actions.is_empty());
    assert!(app.render_cache.get_base(&sample_cache_key("a1")).is_some());

    app.handle_key_event(crossterm::event::KeyEvent::new(
        crossterm::event::KeyCode::Char('y'),
        crossterm::event::KeyModifiers::NONE,
    ));
    assert_eq!(app.top_modal(), None);
    assert!(app.render_cache.get_base(&sample_cache_key("a1")).is_none());
    assert!(!app.dopamine.unread_badges.contains_key("a1"));
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::ResetThreadSession {
            thread_id: "a1".to_string(),
        })
    );
}

#[test]
fn guard3_resume_and_provider_switch_clear_thread_subagents_and_inspection() {
    use crate::app::{ThreadItem, ThreadStore};
    use crate::engine_port::{HydratedThread, SubagentSnapshot, SubagentStatus};
    use crate::runner::dispatch::RunnerLocalEvent;
    use crate::runner::dispatch_loop::RunnerDispatchState;
    use crate::runner::local_events::process_runner_local_event;
    use crate::ui::tree::TreeNode;
    use tokio::sync::mpsc;

    let mut app = App {
        thread_store: ThreadStore {
            active_thread_id: "a1".to_string(),
            threads: vec![
                ThreadItem {
                    id: "a1".to_string(),
                    title: "Agent 1".to_string(),
                    custom_name: None,
                    anchors: Vec::new(),
                },
                ThreadItem {
                    id: "a2".to_string(),
                    title: "Agent 2".to_string(),
                    custom_name: None,
                    anchors: Vec::new(),
                },
            ],
            ..Default::default()
        },
        ..Default::default()
    };
    let make_sa = |id: &str| SubagentSnapshot {
        id: id.to_string(),
        role: format!("Role {id}"),
        agent_type: "research".to_string(),
        model: Some("sonnet".to_string()),
        activity: Some("working".to_string()),
        status: SubagentStatus::Running,
        started_at_ms: 100,
        completed_at_ms: None,
    };
    app.thread_store
        .thread_subagents
        .insert("a1".to_string(), vec![make_sa("sa-1")]);
    app.thread_store
        .thread_subagents
        .insert("a2".to_string(), vec![make_sa("sa-2")]);
    app.interaction.expanded_subagent_groups.insert("a1".to_string());
    app.interaction.expanded_subagent_groups.insert("a2".to_string());
    app.inspect_subagent("a1", "sa-1");
    assert!(app.thread_store.tree.nodes.iter().any(|n| matches!(
        n,
        TreeNode::Subagent { subagent_id, .. } if subagent_id == "sa-1"
    )));

    // Resume on a1 wipes a1's subagents, expansion, and inspection, leaving a2 untouched.
    let (_tx, mut rx) = mpsc::unbounded_channel();
    let mut dispatch_state = RunnerDispatchState::default();
    process_runner_local_event(
        &mut app,
        RunnerLocalEvent::AgentSessionResumed {
            thread: HydratedThread {
                id: "a1".to_string(),
                title: "Agent 1".to_string(),
                turns: Vec::new(),
                custom_name: None,
                agent_provider: Some("claude".to_string()),
                ..HydratedThread::default()
            },
            cwd: None,
        },
        &mut rx,
        &mut dispatch_state,
    );
    assert!(!app.thread_store.thread_subagents.contains_key("a1"));
    assert!(!app.interaction.expanded_subagent_groups.contains("a1"));
    assert_eq!(app.interaction.inspected_subagent, None);
    assert!(app.thread_store.thread_subagents.contains_key("a2"));
    assert!(app.interaction.expanded_subagent_groups.contains("a2"));
    assert!(!app.thread_store.tree.nodes.iter().any(|n| matches!(
        n,
        TreeNode::Subagent { parent_thread_id, .. } if parent_thread_id == "a1"
    )));

    // Provider switch on a2 wipes a2's subagents, expansion, and inspection.
    app.inspect_subagent("a2", "sa-2");
    process_runner_local_event(
        &mut app,
        RunnerLocalEvent::ProviderSwitched {
            thread_id: "a2".to_string(),
            provider: "codex".to_string(),
        },
        &mut rx,
        &mut dispatch_state,
    );
    assert!(!app.thread_store.thread_subagents.contains_key("a2"));
    assert!(!app.interaction.expanded_subagent_groups.contains("a2"));
    assert_eq!(app.interaction.inspected_subagent, None);
    assert!(!app.thread_store.tree.nodes.iter().any(|n| matches!(
        n,
        TreeNode::Subagent { parent_thread_id, .. } if parent_thread_id == "a2"
    )));
}

#[tokio::test]
async fn runner_local_events_hydrate_subagents_and_fetch_transcript_for_inspected() {
    use crate::app::{AppAction, ThreadItem, ThreadStore};
    use crate::engine_port::{
        HydratedSession, SubagentSnapshot, SubagentStatus, SubagentTranscriptEntry,
        SubagentTranscriptEntryKind, SubagentTranscriptSnapshot, TuiEnginePort,
    };
    use crate::runner::dispatch::RunnerLocalEvent;
    use crate::runner::dispatch_loop::RunnerDispatchState;
    use crate::runner::local_events::process_runner_local_event;
    use crate::ui::tree::TreeNode;
    use std::collections::HashMap;
    use std::sync::Arc;
    use tokio::sync::mpsc;

    struct StubSubagentEngine;
    #[async_trait::async_trait]
    impl TuiEnginePort for StubSubagentEngine {
        async fn hydrate_session(&self) -> std::io::Result<HydratedSession> {
            Ok(HydratedSession {
                active_thread_id: "a1".to_string(),
                threads: Vec::new(),
            })
        }
        async fn send_turn(&self, _tid: &str, _p: &str) -> std::io::Result<()> {
            Ok(())
        }
        async fn fork_thread(&self, _tid: &str, _a: &str) -> std::io::Result<String> {
            Ok(String::new())
        }
        async fn merge_thread(&self, _s: &str, _t: &str) -> std::io::Result<()> {
            Ok(())
        }
        async fn resolve_permission(&self, _r: &str, _a: bool) -> std::io::Result<()> {
            Ok(())
        }
        async fn subscribe_events(
            &self,
        ) -> std::io::Result<mpsc::UnboundedReceiver<TuiEngineEvent>> {
            let (_tx, rx) = mpsc::unbounded_channel();
            Ok(rx)
        }
        async fn subagent_transcript(
            &self,
            thread_id: &str,
            subagent_id: &str,
        ) -> std::io::Result<Option<SubagentTranscriptSnapshot>> {
            Ok(Some(SubagentTranscriptSnapshot {
                thread_id: thread_id.to_string(),
                subagent_id: subagent_id.to_string(),
                role: "Explorer".to_string(),
                agent_type: "research".to_string(),
                model: Some("sonnet".to_string()),
                status: SubagentStatus::Running,
                started_at_ms: 100,
                completed_at_ms: None,
                activity: Some("reading".to_string()),
                has_rich_log: true, seq: 0,
                entries: vec![SubagentTranscriptEntry {
                    kind: SubagentTranscriptEntryKind::Message,
                    title: "Loaded from RPC".to_string(),
                    detail: None,
                    timestamp_ms: Some(150),
                }],
                truncated: false,
            }))
        }
    }

    let mut app = App {
        thread_store: ThreadStore {
            active_thread_id: "a1".to_string(),
            threads: vec![ThreadItem {
                id: "a1".to_string(),
                title: "Agent 1".to_string(),
                custom_name: None,
                anchors: Vec::new(),
            }],
            ..Default::default()
        },
        ..Default::default()
    };
    let mut subagents = HashMap::new();
    subagents.insert(
        "a1".to_string(),
        vec![SubagentSnapshot {
            id: "sa-1".to_string(),
            role: "Explorer".to_string(),
            agent_type: "research".to_string(),
            model: Some("sonnet".to_string()),
            activity: Some("reading".to_string()),
            status: SubagentStatus::Running,
            started_at_ms: 100,
            completed_at_ms: None,
        }],
    );

    let (_ev_tx, mut ev_rx) = mpsc::unbounded_channel();
    let mut state = RunnerDispatchState::default();
    process_runner_local_event(
        &mut app,
        RunnerLocalEvent::SubagentsListed { subagents },
        &mut ev_rx,
        &mut state,
    );
    assert!(app.thread_store.tree.nodes.iter().any(|n| matches!(
        n,
        TreeNode::Subagent { subagent_id, .. } if subagent_id == "sa-1"
    )));

    app.inspect_subagent("a1", "sa-1");
    assert!(matches!(
        app.pending_actions.front(),
        Some(AppAction::FetchSubagentTranscript {
            thread_id,
            subagent_id,
        }) if thread_id == "a1" && subagent_id == "sa-1"
    ));

    let engine: Arc<dyn TuiEnginePort> = Arc::new(StubSubagentEngine);
    let prefs = Arc::clone(&app.services.preferences);
    let (local_tx, mut local_rx) = mpsc::unbounded_channel();
    let (err_tx, _err_rx) = mpsc::unbounded_channel();
    let (pty_tx, _pty_rx) = mpsc::unbounded_channel();
    let ports = crate::runner::dispatch_loop::RunnerDispatchPorts {
        engine,
        preferences: prefs,
        local_ev_tx: local_tx,
        err_tx,
        pty_write_tx: pty_tx,
        mouse_capture: None,
    };
    crate::runner::dispatch_loop::drain_pending_actions(&mut app, &ports, &mut state);

    let local_ev = tokio::time::timeout(std::time::Duration::from_secs(1), local_rx.recv())
        .await
        .expect("transcript loaded event")
        .expect("channel open");
    process_runner_local_event(&mut app, local_ev, &mut ev_rx, &mut state);

    let loaded = app
        .interaction
        .inspected_subagent_snapshot
        .as_ref()
        .expect("inspected_subagent_snapshot populated");
    assert_eq!(loaded.subagent_id, "sa-1");
    assert_eq!(loaded.entries[0].title, "Loaded from RPC");
}

#[test]
fn provider_switched_and_agent_options_error_bound_retries_and_clear_state() {
    use crate::app::ThreadItem;
    use crate::engine_port::AgentSlashCommand;
    use crate::runner::dispatch::RunnerLocalEvent;
    use crate::runner::dispatch_loop::{RunnerDispatchState, MAX_AGENT_OPTIONS_RETRIES};
    use crate::runner::local_events::process_runner_local_event;
    use crate::runner::maybe_queue_active_agent_options;
    use tokio::sync::mpsc;

    let mut app = App::new();
    app.thread_store.active_thread_id = "t-1".to_string();
    app.thread_store.threads.push(ThreadItem {
        id: "t-1".to_string(),
        title: "Main".to_string(),
        custom_name: None,
        anchors: Vec::new(),
    });
    let mut state = RunnerDispatchState::default();
    let (_ev_tx, mut ev_rx) = mpsc::unbounded_channel();

    state.requested_agent_options.insert("t-1".to_string());
    app.thread_store.thread_commands.insert(
        "t-1".to_string(),
        vec![AgentSlashCommand {
            name: "agy-skill".to_string(),
            description: "[skill] Agy".to_string(),
            arg_hint: None,
        }],
    );

    process_runner_local_event(
        &mut app,
        RunnerLocalEvent::ProviderSwitched {
            thread_id: "t-1".to_string(),
            provider: "claude".to_string(),
        },
        &mut ev_rx,
        &mut state,
    );
    assert!(!state.requested_agent_options.contains("t-1"));
    assert!(!state.agent_options_retries.contains_key("t-1"));
    assert!(!app.thread_store.thread_commands.contains_key("t-1"));

    // Simulate persistent FetchAgentOptions failures: immediate re-queue is suppressed by backoff.
    for attempt in 1..=MAX_AGENT_OPTIONS_RETRIES {
        maybe_queue_active_agent_options(&mut app, &mut state);
        assert_eq!(
            app.pending_actions.pop_back(),
            Some(AppAction::FetchAgentOptions {
                thread_id: "t-1".to_string(),
            }),
            "expected attempt {attempt} to queue"
        );
        process_runner_local_event(
            &mut app,
            RunnerLocalEvent::AgentOptionsFetchFailed {
                thread_id: "t-1".to_string(),
            },
            &mut ev_rx,
            &mut state,
        );
        assert!(!state.requested_agent_options.contains("t-1"));
        assert!(state
            .agent_options_retries
            .get("t-1")
            .is_some_and(|&(n, t)| n == attempt && t > std::time::Instant::now()));

        // Must NOT spin-loop immediately during backoff cooldown.
        maybe_queue_active_agent_options(&mut app, &mut state);
        assert!(
            app.pending_actions.is_empty(),
            "attempt {attempt} must respect backoff cooldown"
        );

        // Expire cooldown deterministically.
        state.agent_options_retries.get_mut("t-1").unwrap().1 =
            std::time::Instant::now() - std::time::Duration::from_secs(1);
    }

    // Once MAX_AGENT_OPTIONS_RETRIES is exhausted, even expired cooldown does not re-queue.
    maybe_queue_active_agent_options(&mut app, &mut state);
    assert!(app.pending_actions.is_empty());

    // Switching provider resets retry counter so hydration runs again.
    process_runner_local_event(
        &mut app,
        RunnerLocalEvent::ProviderSwitched {
            thread_id: "t-1".to_string(),
            provider: "agy".to_string(),
        },
        &mut ev_rx,
        &mut state,
    );
    maybe_queue_active_agent_options(&mut app, &mut state);
    assert_eq!(
        app.pending_actions.pop_back(),
        Some(AppAction::FetchAgentOptions {
            thread_id: "t-1".to_string(),
        })
    );
}

#[tokio::test]
async fn drain_pending_actions_sa1_sa2_sa1_assigns_nonzero_dispatch_ids() {
    use std::sync::Arc;
    use tokio::sync::mpsc;

    use crate::app::ThreadItem;
    use crate::engine_port::{SubagentTranscriptSnapshot, TuiEnginePort};
    use crate::runner::dispatch::RunnerLocalEvent;
    use crate::runner::dispatch_loop::{
        drain_pending_actions, RunnerDispatchPorts, RunnerDispatchState,
    };

    struct StubEngine;
    #[async_trait::async_trait]
    impl TuiEnginePort for StubEngine {
        async fn hydrate_session(&self) -> std::io::Result<crate::engine_port::HydratedSession> {
            unimplemented!()
        }
        async fn send_turn(&self, _: &str, _: &str) -> std::io::Result<()> {
            unimplemented!()
        }
        async fn fork_thread(&self, _: &str, _: &str) -> std::io::Result<String> {
            unimplemented!()
        }
        async fn merge_thread(&self, _: &str, _: &str) -> std::io::Result<()> {
            unimplemented!()
        }
        async fn resolve_permission(&self, _: &str, _: bool) -> std::io::Result<()> {
            unimplemented!()
        }
        async fn subscribe_events(
            &self,
        ) -> std::io::Result<mpsc::UnboundedReceiver<TuiEngineEvent>> {
            let (_tx, rx) = mpsc::unbounded_channel();
            Ok(rx)
        }
        async fn subagent_transcript(
            &self,
            thread_id: &str,
            subagent_id: &str,
        ) -> std::io::Result<Option<SubagentTranscriptSnapshot>> {
            Ok(Some(SubagentTranscriptSnapshot {
                thread_id: thread_id.to_string(),
                subagent_id: subagent_id.to_string(),
                role: "Worker".to_string(),
                agent_type: "research".to_string(),
                model: None,
                status: crate::engine_port::SubagentStatus::Running,
                started_at_ms: 0,
                completed_at_ms: None,
                activity: None,
                has_rich_log: true, seq: 0,
                entries: Vec::new(),
                truncated: false,
            }))
        }
    }

    let mut app = App {
        thread_store: crate::app::ThreadStore {
            active_thread_id: "a1".to_string(),
            threads: vec![ThreadItem {
                id: "a1".to_string(),
                title: "Agent".to_string(),
                custom_name: None,
                anchors: Vec::new(),
            }],
            ..Default::default()
        },
        ..Default::default()
    };

    app.inspect_subagent("a1", "sa-1");
    app.inspect_subagent("a1", "sa-2");
    app.inspect_subagent("a1", "sa-1");

    let (local_ev_tx, mut local_ev_rx) = mpsc::unbounded_channel();
    let (err_tx, _err_rx) = mpsc::unbounded_channel();
    let (pty_write_tx, _pty_rx) = mpsc::unbounded_channel();
    let ports = RunnerDispatchPorts {
        engine: Arc::new(StubEngine),
        preferences: Arc::clone(&app.services.preferences),
        local_ev_tx,
        err_tx,
        pty_write_tx,
        mouse_capture: None,
    };
    let mut dispatch_state = RunnerDispatchState::default();
    drain_pending_actions(&mut app, &ports, &mut dispatch_state);

    let mut ids = Vec::new();
    for _ in 0..2 {
        let ev = tokio::time::timeout(std::time::Duration::from_secs(1), local_ev_rx.recv())
            .await
            .expect("transcript loaded")
            .expect("open");
        if let RunnerLocalEvent::SubagentTranscriptLoaded {
            subagent_id,
            dispatch_id,
            ..
        } = ev
        {
            assert!(dispatch_id > 0, "dispatch_id must never be 0 for {subagent_id}");
            ids.push((subagent_id, dispatch_id));
        }
    }
    assert_eq!(ids.len(), 2);
}

#[test]
fn apply_user_turn_started_prunes_terminal_subagents_while_preserving_running() {
    use crate::app::{ThreadItem, ThreadStore};
    use crate::engine_port::{SubagentSnapshot, SubagentStatus};

    let sa = |id: &str, status: SubagentStatus| SubagentSnapshot {
        id: id.to_string(),
        role: id.to_string(),
        agent_type: "research".to_string(),
        model: None,
        activity: None,
        status,
        started_at_ms: 10,
        completed_at_ms: (status != SubagentStatus::Running).then_some(20),
    };
    let mut app = App {
        thread_store: ThreadStore {
            active_thread_id: "a1".to_string(),
            threads: vec![ThreadItem {
                id: "a1".to_string(),
                title: "Agent 1".to_string(),
                custom_name: None,
                anchors: Vec::new(),
            }],
            ..Default::default()
        },
        ..Default::default()
    };
    app.thread_store.thread_subagents.insert(
        "a1".to_string(),
        vec![sa("sa-run", SubagentStatus::Running), sa("sa-done", SubagentStatus::Completed)],
    );
    app.inspect_subagent("a1", "sa-done");

    engine_events::apply_user_turn_started(
        &mut app, "a1".to_string(), None, "u1".to_string(), "next".to_string(), 0, true,
    );
    assert_eq!(app.interaction.inspected_subagent, None);
    let ids = |a: &App| -> Vec<String> {
        a.thread_store.thread_subagents.get("a1").into_iter().flatten().map(|s| s.id.clone()).collect()
    };
    assert_eq!(ids(&app), vec!["sa-run"]);

    app.thread_store.thread_subagents.get_mut("a1").unwrap().push(sa("sa-fail", SubagentStatus::Failed));
    engine_events::apply_user_turn_started(
        &mut app, "a1".to_string(), None, "u1".to_string(), "next".to_string(), 0, false,
    );
    assert_eq!(ids(&app), vec!["sa-run"]);
}

struct StubDismissEngine {
    one: std::sync::Arc<std::sync::Mutex<Vec<(String, String)>>>,
    all: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    fail: bool,
    listed: std::collections::HashMap<String, Vec<crate::engine_port::SubagentSnapshot>>,
}
#[async_trait::async_trait]
impl TuiEnginePort for StubDismissEngine {
    async fn hydrate_session(&self) -> std::io::Result<crate::engine_port::HydratedSession> { unimplemented!() }
    async fn send_turn(&self, _: &str, _: &str) -> std::io::Result<()> { unimplemented!() }
    async fn fork_thread(&self, _: &str, _: &str) -> std::io::Result<String> { unimplemented!() }
    async fn merge_thread(&self, _: &str, _: &str) -> std::io::Result<()> { unimplemented!() }
    async fn resolve_permission(&self, _: &str, _: bool) -> std::io::Result<()> { unimplemented!() }
    async fn subscribe_events(&self) -> std::io::Result<tokio::sync::mpsc::UnboundedReceiver<TuiEngineEvent>> { Ok(tokio::sync::mpsc::unbounded_channel().1) }
    async fn list_subagents(&self) -> std::io::Result<std::collections::HashMap<String, Vec<crate::engine_port::SubagentSnapshot>>> { Ok(self.listed.clone()) }
    async fn dismiss_subagent(&self, t: &str, s: &str) -> std::io::Result<bool> {
        self.one.lock().unwrap().push((t.into(), s.into()));
        if self.fail { Err(std::io::Error::other("dismiss rejected")) } else { Ok(true) }
    }
    async fn dismiss_terminal_subagents(&self, t: &str) -> std::io::Result<usize> {
        self.all.lock().unwrap().push(t.into());
        if self.fail { Err(std::io::Error::other("dismiss all rejected")) } else { Ok(1) }
    }
}

async fn run_dismiss_actions(fail: bool, listed: std::collections::HashMap<String, Vec<crate::engine_port::SubagentSnapshot>>, actions: Vec<AppAction>) -> (Vec<(String, String)>, Vec<String>, tokio::sync::mpsc::UnboundedReceiver<crate::runner::dispatch::RunnerLocalEvent>) {
    use std::sync::{Arc, Mutex};
    let (one, all) = (Arc::new(Mutex::new(Vec::new())), Arc::new(Mutex::new(Vec::new())));
    let engine: Arc<dyn TuiEnginePort> = Arc::new(StubDismissEngine { one: Arc::clone(&one), all: Arc::clone(&all), fail, listed });
    let mut app = App::default();
    app.pending_actions.extend(actions);
    let ((local_ev_tx, local_ev_rx), (err_tx, _), (pty_write_tx, _)) = (tokio::sync::mpsc::unbounded_channel(), tokio::sync::mpsc::unbounded_channel(), tokio::sync::mpsc::unbounded_channel());
    let ports = crate::runner::dispatch_loop::RunnerDispatchPorts { engine, preferences: Arc::clone(&app.services.preferences), local_ev_tx, err_tx, pty_write_tx, mouse_capture: None };
    let mut state = crate::runner::dispatch_loop::RunnerDispatchState::default();
    crate::runner::dispatch_loop::drain_pending_actions(&mut app, &ports, &mut state);
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    let one_res = one.lock().unwrap().clone();
    let all_res = all.lock().unwrap().clone();
    (one_res, all_res, local_ev_rx)
}

#[tokio::test]
async fn dispatch_dismiss_subagent_actions_invoke_engine_port() {
    let (one, all, _) = run_dismiss_actions(false, Default::default(), vec![
        AppAction::DismissSubagent { thread_id: "t1".into(), subagent_id: "sa-1".into() },
        AppAction::DismissTerminalSubagents { thread_id: "t2".into() },
    ]).await;
    assert_eq!(one.as_slice(), &[("t1".to_string(), "sa-1".to_string())]);
    assert_eq!(all.as_slice(), &["t2".to_string()]);
}

#[tokio::test]
async fn dismiss_subagent_error_emits_notice_and_resyncs_subagents() {
    use crate::engine_port::{SubagentSnapshot, SubagentStatus};
    use crate::runner::dispatch::RunnerLocalEvent;
    let mut listed = std::collections::HashMap::new();
    listed.insert("t1".to_string(), vec![SubagentSnapshot { id: "sa-1".into(), role: "R".into(), agent_type: "research".into(), model: None, activity: None, status: SubagentStatus::Completed, started_at_ms: 1, completed_at_ms: Some(2) }]);
    let (_, _, mut rx) = run_dismiss_actions(true, listed, vec![AppAction::DismissSubagent { thread_id: "t1".into(), subagent_id: "sa-1".into() }]).await;
    let ev1 = tokio::time::timeout(std::time::Duration::from_secs(1), rx.recv()).await.unwrap().unwrap();
    let ev2 = tokio::time::timeout(std::time::Duration::from_secs(1), rx.recv()).await.unwrap().unwrap();
    assert!(matches!(ev1, RunnerLocalEvent::StatusNotice(ref m) if m.contains("Could not dismiss subagent")));
    assert!(matches!(ev2, RunnerLocalEvent::SubagentsListed { ref subagents } if subagents.contains_key("t1")));
}

#[test]
fn subagent_removed_clears_watermark_and_expanded_groups_when_only_running_remains() {
    use crate::engine_port::{SubagentSnapshot, SubagentStatus};
    let sa = |id: &str, status: SubagentStatus| SubagentSnapshot { id: id.into(), role: id.into(), agent_type: "research".into(), model: None, activity: None, status, started_at_ms: 10, completed_at_ms: None };
    let mut app = App::default();
    app.thread_store.thread_subagents.insert("a1".into(), vec![sa("sa-run", SubagentStatus::Running), sa("sa-done", SubagentStatus::Completed)]);
    app.interaction.expanded_subagent_groups.insert("a1".into());
    app.interaction.subagent_fetch_watermark = Some((("a1".into(), "sa-done".into()), 1, 1));
    apply_engine_event(&mut app, TuiEngineEvent::SubagentRemoved { thread_id: "a1".into(), subagent_id: "sa-done".into() });
    assert_eq!(app.interaction.subagent_fetch_watermark, None);
    assert!(!app.interaction.expanded_subagent_groups.contains("a1"));
    assert_eq!(app.thread_store.thread_subagents.get("a1").map(Vec::len), Some(1));
}
