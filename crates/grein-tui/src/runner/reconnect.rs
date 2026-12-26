use std::sync::Arc;

use tokio::sync::mpsc;

use crate::app::render_cache::{is_reconnect_timed_out, StatusNoticeKind};
use crate::app::{App, AppAction};
use crate::engine_port::{HydratedSession, ThreadMeta, TuiEngineEvent, TuiEnginePort};

use super::dispatch::{poll_metadata_for_stream_state, poll_metadata_to_local, RunnerLocalEvent};
use super::engine_events::{apply_hydrated_session, apply_thread_metadata};
use super::transcript_sync::prune_split_for_threads;
use super::tree_order::rebuild_tree_nodes;

fn sanitize_disconnect_reason(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect();
    let collapsed: Vec<&str> = cleaned.split_whitespace().collect();
    if collapsed.is_empty() {
        "connection lost".to_string()
    } else {
        collapsed.join(" ")
    }
}

pub fn handle_daemon_disconnected(app: &mut App, reason: String) {
    let sanitized = sanitize_disconnect_reason(&reason);
    let msg = if is_reconnect_timed_out(&sanitized) {
        format!("Background server disconnected ({sanitized})")
    } else {
        format!("Background server disconnected ({sanitized}) — reconnecting...")
    };
    app.daemon_disconnected = Some(sanitized);
    app.set_typed_notice(StatusNoticeKind::Warning, msg, None);
}

pub fn handle_daemon_reconnected(app: &mut App) {
    app.daemon_disconnected = None;
    app.pending_actions.push_back(AppAction::HydrateSession);
    app.interaction.status_notice = Some("Reconnected to background server".to_string());
}

pub(super) fn dispatch_hydrate_session(
    engine: Arc<dyn TuiEnginePort>,
    local_ev_tx: mpsc::UnboundedSender<RunnerLocalEvent>,
) {
    tokio::spawn(async move {
        match engine.hydrate_session().await {
            Ok(session) => {
                let active_tid = session.active_thread_id.clone();
                let (meta_res, subagents_res, races_res, snaps_res) = tokio::join!(
                    engine.thread_metadata(),
                    engine.list_subagents(),
                    engine.list_races(),
                    engine.list_snapshots((!active_tid.is_empty()).then_some(active_tid.as_str())),
                );
                let meta = meta_res.unwrap_or_default();
                let _ = local_ev_tx.send(RunnerLocalEvent::SessionHydrated { session, meta });
                if let Ok(subagents) = subagents_res {
                    let _ = local_ev_tx.send(RunnerLocalEvent::SubagentsListed { subagents });
                }
                if let Ok(races) = races_res {
                    let _ = local_ev_tx.send(RunnerLocalEvent::RacesListed(races));
                }
                if !active_tid.is_empty() {
                    if let Ok(snapshots) = snaps_res {
                        let _ = local_ev_tx.send(RunnerLocalEvent::SnapshotsLoaded {
                            thread_id: active_tid,
                            snapshots,
                        });
                    }
                }
            }
            Err(err) => {
                let _ = local_ev_tx.send(RunnerLocalEvent::StatusNotice(format!(
                    "Reconnect hydration failed: {err}"
                )));
            }
        }
    });
}

#[allow(clippy::too_many_arguments)]
pub(super) fn dispatch_fork_branch(
    engine: Arc<dyn TuiEnginePort>,
    source_thread_id: String,
    title: Option<String>,
    parent_cwd: Option<String>,
    parent_workspace_root: Option<String>,
    local_ev_tx: mpsc::UnboundedSender<RunnerLocalEvent>,
    err_tx: mpsc::UnboundedSender<(Option<String>, String)>,
    skip_metadata_poll: bool,
) {
    tokio::spawn(async move {
        match engine.fork_branch(&source_thread_id, title.as_deref()).await {
            Ok(thread) => {
                let optimistic = ThreadMeta {
                    thread_id: thread.id.clone(),
                    parent_thread_id: Some(source_thread_id),
                    inherited_turn_count: 0,
                    merged: false,
                    kind: grein_core::ThreadKind::Agent,
                    cwd: parent_cwd,
                    git_branch: None,
                    git_remote: None,
                    git_dirty: 0,
                    custom_name: thread.custom_name.clone(),
                    agent_provider: thread.agent_provider.clone(),
                    workspace_root: parent_workspace_root,
                    ..ThreadMeta::default()
                };
                let _ = local_ev_tx.send(RunnerLocalEvent::OptimisticThreadMeta(optimistic));
                let _ = local_ev_tx.send(RunnerLocalEvent::Engine(
                    TuiEngineEvent::ThreadCreated { thread },
                ));
                poll_metadata_for_stream_state(engine.as_ref(), &local_ev_tx, skip_metadata_poll)
                    .await;
            }
            Err(err) => {
                let _ = err_tx.send((Some(source_thread_id), err.to_string()));
            }
        }
    });
}

pub(super) fn dispatch_fetch_autocomplete_context(
    engine: Arc<dyn TuiEnginePort>,
    cwd: Option<String>,
    generation: u64,
    local_ev_tx: mpsc::UnboundedSender<RunnerLocalEvent>,
) {
    tokio::spawn(async move {
        let (prompts_res, files_res) = tokio::join!(
            engine.list_recent_user_prompts(200),
            engine.list_workspace_files(cwd.as_deref()),
        );
        let _ = local_ev_tx.send(RunnerLocalEvent::AutocompleteContextLoaded {
            cwd,
            generation,
            prompts: prompts_res.unwrap_or_default(),
            files: files_res.unwrap_or_default(),
        });
    });
}

pub(super) fn dispatch_set_thread_cwd(
    engine: Arc<dyn TuiEnginePort>,
    thread_id: String,
    path: String,
    local_ev_tx: mpsc::UnboundedSender<RunnerLocalEvent>,
) {
    tokio::spawn(async move {
        match engine.set_thread_cwd(&thread_id, &path).await {
            Ok(resolved) => {
                let _ = local_ev_tx.send(RunnerLocalEvent::StatusNotice(format!(
                    "Working directory: {resolved}"
                )));
                poll_metadata_to_local(engine.as_ref(), &local_ev_tx).await;
                let (prompts_res, files_res) = tokio::join!(
                    engine.list_recent_user_prompts(200),
                    engine.list_workspace_files(Some(&resolved)),
                );
                let _ = local_ev_tx.send(RunnerLocalEvent::AutocompleteContextLoaded {
                    cwd: Some(resolved),
                    generation: 0,
                    prompts: prompts_res.unwrap_or_default(),
                    files: files_res.unwrap_or_default(),
                });
            }
            Err(err) => {
                let _ = local_ev_tx.send(RunnerLocalEvent::StatusNotice(format!(
                    "cd failed: {err}"
                )));
            }
        }
    });
}

pub(super) fn apply_autocomplete_context_loaded(
    app: &mut App,
    cwd: Option<String>,
    generation: u64,
    prompts: Vec<String>,
    files: Vec<String>,
) {
    if generation != app.composer.autocomplete_context_generation
        || cwd != app.effective_thread_cwd(&app.thread_store.active_thread_id)
    {
        return;
    }
    app.composer.last_autocomplete_cwd = cwd;
    app.composer.composer_history.seed_from_recent(&prompts);
    app.composer.autocomplete_recent_prompts = prompts;
    app.composer.autocomplete_workspace_files = files;
    app.sync_composer_completion();
}

pub fn apply_reconnected_session(
    app: &mut App,
    session: &HydratedSession,
    meta: Vec<ThreadMeta>,
) {
    let prev_active_id = app.thread_store.active_thread_id.clone();
    let prev_input = app.composer.input_buffer.clone();
    let prev_cursor = app.composer.cursor_position;
    let prev_focused_pane = app.interaction.focused_pane;
    let prev_sidebar_view = app.worktree_panel.sidebar_view;
    let prev_collapsed_threads = app.thread_store.collapsed_threads.clone();
    let prev_last_visited_child = app.thread_store.last_visited_child.clone();
    let prev_pending_attachments = app.composer.pending_attachments.clone();
    let prev_thread_pending_attachments = app.thread_store.thread_pending_attachments.clone();
    let was_editing_queued = app
        .composer
        .editing_queued
        .as_ref()
        .is_some_and(|e| e.thread_id == prev_active_id);
    let prev_split = app.split.clone();
    let live_runtime = super::engine_events::ReconnectRuntimeSnapshot::capture(app);

    apply_hydrated_session(app, session);
    if !meta.is_empty() {
        let _ = apply_thread_metadata(app, meta, false);
    } else {
        app.thread_store.rebuild_thread_index();
    }
    live_runtime.restore(app, session);

    app.worktree_panel.sidebar_view = prev_sidebar_view;
    app.thread_store.collapsed_threads = prev_collapsed_threads
        .into_iter()
        .filter(|id| app.thread_store.contains_thread(id))
        .collect();
    app.thread_store.last_visited_child = prev_last_visited_child
        .into_iter()
        .filter(|(k, v)| {
            app.thread_store.contains_thread(k) && app.thread_store.contains_thread(v)
        })
        .collect();
    app.thread_store.thread_pending_attachments = prev_thread_pending_attachments
        .into_iter()
        .filter(|(id, _)| app.thread_store.contains_thread(id))
        .collect();

    if !prev_active_id.is_empty() && app.thread_store.contains_thread(&prev_active_id) {
        if prev_active_id == app.thread_store.active_thread_id {
            app.composer.input_buffer = prev_input;
            app.composer.cursor_position = prev_cursor.min(app.composer.input_buffer.len());
            app.composer.pending_attachments = prev_pending_attachments;
            if was_editing_queued {
                app.restore_stashed_thread_draft(&prev_active_id);
            } else {
                app.thread_store.thread_drafts.remove(&prev_active_id);
                app.thread_store.thread_pending_attachments.remove(&prev_active_id);
            }
        } else {
            let hydrated_active = app.thread_store.active_thread_id.clone();
            app.composer.input_buffer = app
                .thread_store.thread_drafts
                .remove(&hydrated_active)
                .unwrap_or_default();
            app.composer.pending_attachments = app
                .thread_store.thread_pending_attachments
                .remove(&hydrated_active)
                .unwrap_or_default();
            let merged_input = if was_editing_queued {
                match app.thread_store.thread_drafts.remove(&prev_active_id) {
                    Some(stashed) if !stashed.is_empty() && !prev_input.is_empty() => {
                        format!("{stashed}\n\n{prev_input}")
                    }
                    Some(stashed) if !stashed.is_empty() => stashed,
                    _ => prev_input,
                }
            } else {
                prev_input
            };
            app.thread_store.thread_drafts.insert(prev_active_id.clone(), merged_input);
            if was_editing_queued {
                if !prev_pending_attachments.is_empty() {
                    app.thread_store
                        .thread_pending_attachments
                        .entry(prev_active_id.clone())
                        .or_default()
                        .extend(prev_pending_attachments);
                }
            } else if prev_pending_attachments.is_empty() {
                app.thread_store.thread_pending_attachments.remove(&prev_active_id);
            } else {
                app.thread_store.thread_pending_attachments
                    .insert(prev_active_id.clone(), prev_pending_attachments);
            }
            app.switch_thread(&prev_active_id);
            app.composer.cursor_position = if was_editing_queued {
                app.composer.input_buffer.len()
            } else {
                prev_cursor.min(app.composer.input_buffer.len())
            };
        }
        app.interaction.focused_pane = prev_focused_pane;
        app.sync_focus_for_active_thread();
        rebuild_tree_nodes(app);
        app.select_active_thread_in_tree();
    } else {
        let hydrated_active = app.thread_store.active_thread_id.clone();
        app.composer.input_buffer = app
            .thread_store.thread_drafts
            .remove(&hydrated_active)
            .unwrap_or_default();
        app.composer.cursor_position = app.composer.input_buffer.len();
        app.composer.pending_attachments = app
            .thread_store.thread_pending_attachments
            .remove(&hydrated_active)
            .unwrap_or_default();
        rebuild_tree_nodes(app);
        app.select_active_thread_in_tree();
    }

    app.split = prune_split_for_threads(
        prev_split,
        &app.thread_store.threads,
        &app.thread_store.active_thread_id,
    );

    if app.daemon_disconnected.is_none() {
        app.interaction.status_notice = Some("Reconnected to background server".to_string());
    }
    let active = app.thread_store.active_thread_id.clone();
    app.maybe_request_pty_snapshot(&active);
    let terminal_ids: Vec<String> = app
        .thread_store.threads
        .iter()
        .filter(|t| app.is_terminal_thread(&t.id))
        .map(|t| t.id.clone())
        .collect();
    for tid in terminal_ids {
        app.maybe_request_pty_snapshot(&tid);
    }
    let cwd = app.effective_thread_cwd(&active);
    if cwd != app.composer.last_autocomplete_cwd {
        app.composer.autocomplete_workspace_files.clear();
        app.composer.composer_completion = None;
    }
    app.composer.last_autocomplete_cwd = cwd.clone();
    let already_queued = app.pending_actions.iter().any(|a| {
        matches!(
            a,
            AppAction::FetchAutocompleteContext { cwd: q, generation }
                if q == &cwd && *generation == app.composer.autocomplete_context_generation
        )
    });
    if !already_queued {
        app.queue_autocomplete_context_fetch(cwd);
    }
}

pub(super) fn dispatch_create_root_with_profile(
    engine: Arc<dyn TuiEnginePort>,
    title: Option<String>,
    cwd: Option<String>,
    profile_id: Option<String>,
    local_ev_tx: mpsc::UnboundedSender<RunnerLocalEvent>,
    err_tx: mpsc::UnboundedSender<(Option<String>, String)>,
    skip_metadata_poll: bool,
) {
    tokio::spawn(async move {
        match engine
            .create_root_with_profile(title.as_deref(), cwd.as_deref(), profile_id.as_deref())
            .await
        {
            Ok(thread) => {
                if cwd.is_some() || profile_id.is_some() {
                    let optimistic = ThreadMeta {
                        thread_id: thread.id.clone(),
                        kind: grein_core::ThreadKind::Agent,
                        cwd: cwd.clone(),
                        workspace_root: cwd,
                        custom_name: thread.custom_name.clone(),
                        agent_provider: thread.agent_provider.clone(),
                        profile_id,
                        ..ThreadMeta::default()
                    };
                    let _ = local_ev_tx.send(RunnerLocalEvent::OptimisticThreadMeta(optimistic));
                }
                let _ = local_ev_tx.send(RunnerLocalEvent::Engine(
                    TuiEngineEvent::ThreadCreated { thread },
                ));
                poll_metadata_for_stream_state(engine.as_ref(), &local_ev_tx, skip_metadata_poll)
                    .await;
            }
            Err(err) => {
                let _ = err_tx.send((None, err.to_string()));
            }
        }
    });
}

pub(super) fn dispatch_set_default_profile(
    engine: Arc<dyn TuiEnginePort>,
    profile_id: String,
    local_ev_tx: mpsc::UnboundedSender<RunnerLocalEvent>,
) {
    tokio::spawn(async move {
        if let Err(err) = engine.set_default_profile(&profile_id).await {
            let _ = local_ev_tx.send(RunnerLocalEvent::StatusNotice(format!(
                "Set default profile failed: {err}"
            )));
            return;
        }
        if let Ok(profiles) = engine.list_profiles().await {
            if !profiles.is_empty() {
                let _ = local_ev_tx.send(RunnerLocalEvent::ProfilesListed(profiles));
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{FocusedPane, SidebarView};
    use crate::engine_port::{HydratedThread, HydratedTurn};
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
        assert_eq!(app.pending_actions.pop_front(), Some(AppAction::HydrateSession));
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
        app.thread_store.collapsed_threads.insert("thread-c".to_string());
        app.thread_store.last_visited_child
            .insert("thread-a".to_string(), "thread-b".to_string());
        app.thread_store.thread_pending_attachments
            .insert("thread-a".to_string(), vec![img("a.png")]);
        app.thread_store.thread_drafts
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
            app.thread_store.thread_drafts.get("thread-a").map(String::as_str),
            Some("draft on A")
        );
        assert_eq!(app.interaction.focused_pane, FocusedPane::Transcript);
        assert_eq!(app.worktree_panel.sidebar_view, SidebarView::Worktrees);
        assert!(app.thread_store.collapsed_threads.contains("thread-c"));
        assert_eq!(
            app.thread_store.last_visited_child.get("thread-a").map(String::as_str),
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
        app.thread_store.thread_drafts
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
        assert_eq!(app.composer.last_autocomplete_cwd.as_deref(), Some("/repo-b"));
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

        // Switch repo A -> repo B -> repo A before gen 1 resolves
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

        // Stale gen 1 arrives for /repo-a after switching back -> must be discarded!
        apply_autocomplete_context_loaded(
            &mut app,
            Some("/repo-a".to_string()),
            gen_1,
            vec!["stale prompt".to_string()],
            vec!["stale_a.rs".to_string()],
        );
        assert!(app.composer.autocomplete_workspace_files.is_empty());

        // Stale gen 2 arrives for /repo-b -> must be discarded!
        apply_autocomplete_context_loaded(
            &mut app,
            Some("/repo-b".to_string()),
            gen_2,
            vec!["b prompt".to_string()],
            vec!["b.rs".to_string()],
        );
        assert!(app.composer.autocomplete_workspace_files.is_empty());

        // Current gen 3 arrives for /repo-a -> must be applied!
        apply_autocomplete_context_loaded(
            &mut app,
            Some("/repo-a".to_string()),
            gen_3,
            vec!["fresh prompt".to_string()],
            vec!["fresh_a.rs".to_string()],
        );
        assert_eq!(app.composer.autocomplete_workspace_files, vec!["fresh_a.rs"]);
        assert_eq!(app.composer.autocomplete_recent_prompts, vec!["fresh prompt"]);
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
        async fn subscribe_events(
            &self,
        ) -> std::io::Result<mpsc::UnboundedReceiver<TuiEngineEvent>> {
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
        app.thread_store.thread_index.insert("stale-id".to_string(), 99);

        apply_hydrated_session(
            &mut app,
            &HydratedSession {
                active_thread_id: "h2".to_string(),
                threads: vec![
                    HydratedThread { id: "h1".to_string(), title: "H1".to_string(), ..HydratedThread::default() },
                    HydratedThread { id: "h2".to_string(), title: "H2".to_string(), ..HydratedThread::default() },
                ],
            },
        );

        assert!(app.thread_store.authoritative_meta_ids.is_empty());
        assert_eq!(app.thread_store.thread_index.get("stale-id"), None);
        assert_eq!(app.thread_store.thread_index.get("h1"), Some(&0));
        assert_eq!(app.thread_store.thread_index.get("h2"), Some(&1));
    }
}
