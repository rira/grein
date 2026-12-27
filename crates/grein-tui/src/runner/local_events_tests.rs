use super::*;
use crate::app::{FocusedPane, PasteModalTag, PasteTarget};
use tokio::sync::mpsc;

#[test]
fn overlapping_clipboard_paste_tokens_do_not_clear_newer_deadline() {
    let mut app = App::new();
    app.thread_store.active_thread_id = "a1".to_string();
    app.interaction.focused_pane = FocusedPane::Composer;
    let target = app.capture_paste_target();

    let (_tx, mut rx) = mpsc::unbounded_channel();
    let mut state = RunnerDispatchState {
        paste_token_seq: 2,
        paste_deadline: Some((
            2,
            tokio::time::Instant::now() + std::time::Duration::from_millis(50),
        )),
        ..RunnerDispatchState::default()
    };

    process_runner_local_event(
        &mut app,
        RunnerLocalEvent::ClipboardPasted {
            token: 1,
            target: Some(PasteTarget {
                target_thread_id: "a1".to_string(),
                target_pane: FocusedPane::Composer,
                modal_tag: PasteModalTag::None,
                generation: target.generation,
            }),
            prefer_image: false,
            primary: false,
            image: None,
            text: Some("first".to_string()),
            err: None,
        },
        &mut rx,
        &mut state,
    );
    assert!(
        matches!(state.paste_deadline, Some((2, _))),
        "stale token 1 completion must not clear active deadline for token 2"
    );

    process_runner_local_event(
        &mut app,
        RunnerLocalEvent::ClipboardPasted {
            token: 2,
            target: Some(target),
            prefer_image: false,
            primary: false,
            image: None,
            text: Some("second".to_string()),
            err: None,
        },
        &mut rx,
        &mut state,
    );
    assert!(state.paste_deadline.is_none());
    assert_eq!(app.composer.input_buffer, "firstsecond");
}

#[tokio::test]
async fn save_chrome_visibility_without_preference_repo_emits_error_notice() {
    use crate::engine_port::{HydratedSession, TuiEnginePort};
    use std::sync::Arc;

    struct StubEngine;
    #[async_trait::async_trait]
    impl TuiEnginePort for StubEngine {
        async fn hydrate_session(&self) -> std::io::Result<HydratedSession> {
            Ok(HydratedSession {
                active_thread_id: String::new(),
                threads: Vec::new(),
            })
        }
        async fn thread_metadata(&self) -> Result<Vec<ThreadMeta>, String> {
            Ok(Vec::new())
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
    }

    let app = App::new();
    let engine: Arc<dyn TuiEnginePort> = Arc::new(StubEngine);
    let prefs = Arc::clone(&app.services.preferences);
    let (local_tx, mut local_rx) = mpsc::unbounded_channel();
    let res = super::super::dispatch_prefs::try_dispatch_pref_action(
        &engine,
        &prefs,
        &None,
        AppAction::SaveChromeVisibility {
            prefs: grein_core::ChromeVisibilityPrefs::default(),
        },
        &local_tx,
    );
    assert!(res.is_ok());
    let ev = tokio::time::timeout(std::time::Duration::from_millis(500), local_rx.recv())
        .await
        .expect("SaveChromeVisibility without preference_repo must emit a StatusNotice instead of silently dropping")
        .expect("channel open");
    assert!(matches!(ev, RunnerLocalEvent::StatusNotice(msg) if msg.contains("chrome visibility")));
}

#[tokio::test]
async fn concurrent_native_clipboard_copies_run_in_dispatch_order() {
    use crate::clipboard::ClipboardPort;
    use crate::engine_port::{HydratedSession, TuiEnginePort};
    use std::sync::{Arc, Mutex};

    struct OrderedClipboard {
        writes: Arc<Mutex<Vec<String>>>,
        first_started_tx: tokio::sync::mpsc::UnboundedSender<()>,
        first_release_rx: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
    }

    impl ClipboardPort for OrderedClipboard {
        fn copy(&self, text: &str) -> Result<String, String> {
            self.copy_native_only(text)
        }
        fn copy_native_only(&self, text: &str) -> Result<String, String> {
            if text == "first" {
                let _ = self.first_started_tx.send(());
                if let Some(rx) = self.first_release_rx.lock().unwrap().take() {
                    let _ = rx.recv_timeout(std::time::Duration::from_secs(2));
                }
            }
            self.writes.lock().unwrap().push(text.to_string());
            Ok("mock".to_string())
        }
        fn copy_osc52_only(&self, _text: &str) -> bool {
            true
        }
        fn read_clipboard(&self) -> Result<String, String> {
            Ok(String::new())
        }
        fn read_primary(&self) -> Result<String, String> {
            Ok(String::new())
        }
    }

    struct StubEngine;
    #[async_trait::async_trait]
    impl TuiEnginePort for StubEngine {
        async fn hydrate_session(&self) -> std::io::Result<HydratedSession> {
            Ok(HydratedSession {
                active_thread_id: String::new(),
                threads: Vec::new(),
            })
        }
        async fn thread_metadata(&self) -> Result<Vec<ThreadMeta>, String> {
            Ok(Vec::new())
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
    }

    let writes = Arc::new(Mutex::new(Vec::new()));
    let (first_started_tx, mut first_started_rx) = mpsc::unbounded_channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let clip = Arc::new(OrderedClipboard {
        writes: Arc::clone(&writes),
        first_started_tx,
        first_release_rx: Mutex::new(Some(release_rx)),
    });

    let mut app = App::with_services(crate::app::TuiServices::default().with_clipboard(clip));
    let engine: Arc<dyn TuiEnginePort> = Arc::new(StubEngine);
    let (local_ev_tx, _local_ev_rx) = mpsc::unbounded_channel();
    let (err_tx, _err_rx) = mpsc::unbounded_channel();
    let (pty_write_tx, _pty_write_rx) = mpsc::channel(16);
    let ports = super::super::dispatch_loop::RunnerDispatchPorts {
        engine: Arc::clone(&engine),
        preferences: Arc::clone(&app.services.preferences),
        local_ev_tx,
        err_tx,
        pty_write_tx,
        mouse_capture: None,
    };
    let mut state = RunnerDispatchState::default();

    app.pending_actions.push_back(AppAction::CopyToClipboard {
        kind: "msg".to_string(),
        text: "first".to_string(),
        osc52_copied: true,
    });
    app.pending_actions.push_back(AppAction::CopyToClipboard {
        kind: "msg".to_string(),
        text: "second".to_string(),
        osc52_copied: true,
    });
    super::super::dispatch_loop::drain_pending_actions(&mut app, &ports, &mut state);

    tokio::time::timeout(std::time::Duration::from_secs(1), first_started_rx.recv())
        .await
        .expect("first copy started")
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(40)).await;
    assert!(
        writes.lock().unwrap().is_empty(),
        "second native copy must wait for first native copy to finish: {:?}",
        *writes.lock().unwrap()
    );
    assert!(app.services.clipboard.copy_osc52_only("osc52"));

    release_tx.send(()).unwrap();
    for h in state.clipboard_tasks {
        let _ = h.await;
    }
    assert_eq!(
        *writes.lock().unwrap(),
        vec!["first".to_string(), "second".to_string()]
    );
}

#[test]
fn optimistic_thread_meta_kind_after_thread_created_syncs_group_focus() {
    use crate::app::{FocusedPane, ThreadItem, ThreadStore};
    use crate::engine_port::HydratedThread;

    let mut app = App {
        thread_store: ThreadStore {
            active_thread_id: "r1".to_string(),
            threads: vec![ThreadItem {
                id: "r1".to_string(),
                title: "Root".to_string(),
                custom_name: None,
                anchors: Vec::new(),
            }],
            ..Default::default()
        },
        ..Default::default()
    };
    let (_tx, mut rx) = mpsc::unbounded_channel();
    let mut state = RunnerDispatchState::default();

    process_runner_local_event(
        &mut app,
        RunnerLocalEvent::Engine(TuiEngineEvent::ThreadCreated {
            thread: HydratedThread {
                id: "g1".to_string(),
                title: "Group".to_string(),
                ..HydratedThread::default()
            },
        }),
        &mut rx,
        &mut state,
    );
    app.thread_store.thread_meta.insert(
        "g1".to_string(),
        ThreadMeta {
            thread_id: "g1".to_string(),
            kind: grein_core::ThreadKind::Agent,
            ..ThreadMeta::default()
        },
    );
    app.set_focus(FocusedPane::Composer);

    process_runner_local_event(
        &mut app,
        RunnerLocalEvent::OptimisticThreadMeta(ThreadMeta {
            thread_id: "g1".to_string(),
            kind: grein_core::ThreadKind::Group,
            parent_thread_id: Some("r1".to_string()),
            ..ThreadMeta::default()
        }),
        &mut rx,
        &mut state,
    );

    assert_eq!(
        app.thread_store.thread_meta.get("g1").map(|m| m.kind),
        Some(grein_core::ThreadKind::Group)
    );
    assert_eq!(app.interaction.focused_pane, FocusedPane::Tree);
}

#[test]
fn delayed_streamed_thread_merged_after_merge_fallback_does_not_duplicate_landmark() {
    use crate::app::{ThreadItem, ThreadStore};

    let mut app = App {
        thread_store: ThreadStore {
            active_thread_id: "r1".to_string(),
            threads: vec![
                ThreadItem {
                    id: "r1".to_string(),
                    title: "Root".to_string(),
                    custom_name: None,
                    anchors: Vec::new(),
                },
                ThreadItem {
                    id: "b1".to_string(),
                    title: "Branch".to_string(),
                    custom_name: None,
                    anchors: Vec::new(),
                },
            ],
            ..Default::default()
        },
        ..Default::default()
    };
    let (_tx, mut rx) = mpsc::unbounded_channel();
    let mut state = RunnerDispatchState::default();
    state.pending_local_merges.insert("b1".to_string(), 1);

    process_runner_local_event(
        &mut app,
        RunnerLocalEvent::MergeFallback {
            thread_id: "b1".to_string(),
            target_thread_id: "r1".to_string(),
            summary: Some("done".to_string()),
        },
        &mut rx,
        &mut state,
    );

    process_streamed_engine_event(
        &mut app,
        TuiEngineEvent::ThreadMerged {
            thread_id: "b1".to_string(),
            target_thread_id: "r1".to_string(),
            summary: "done".to_string(),
            source_title: None,
            git_branch: None,
            diff_stats: None,
        },
        &mut state,
    );

    let root_md = app
        .thread_store
        .thread_transcripts
        .get("r1")
        .map(String::as_str)
        .unwrap_or("");
    assert_eq!(
        root_md.matches("done").count(),
        1,
        "duplicate join landmark appended into root transcript:\n{root_md}"
    );
}

#[test]
fn multi_instance_user_turn_started_dedupes_local_and_appends_remote_and_syncs_transcript() {
    use crate::app::{ThreadItem, ThreadStore};
    use crate::engine_port::HydratedTurn;
    use crate::runner::dispatch_loop::PendingLocalUserTurn;
    use crate::transcript::{TranscriptBlock, UserTurnStatus};

    let mut app = App {
        thread_store: ThreadStore {
            active_thread_id: "t1".to_string(),
            threads: vec![ThreadItem {
                id: "t1".to_string(),
                title: "Main".to_string(),
                custom_name: None,
                anchors: Vec::new(),
            }],
            ..Default::default()
        },
        ..Default::default()
    };
    app.submit_composer_prompt("hello local");
    let mut state = RunnerDispatchState::default();
    state
        .pending_local_user_turns
        .entry("t1".to_string())
        .or_default()
        .push_back(PendingLocalUserTurn {
            queue_id: None,
            raw_prompt: "hello local".to_string(),
            attachment_count: 0,
        });

    // Matching UserTurnStarted must dedupe and bind node_id + Active
    process_streamed_engine_event(
        &mut app,
        TuiEngineEvent::UserTurnStarted {
            thread_id: "t1".to_string(),
            queue_id: Some("q-local".to_string()),
            user_node_id: "u-local".to_string(),
            content: "hello local".to_string(),
            attachment_count: 0,
        },
        &mut state,
    );
    let blocks = &app.thread_store.thread_blocks.get("t1").unwrap().blocks;
    assert_eq!(blocks.len(), 1);
    assert!(matches!(
        &blocks[0],
        TranscriptBlock::UserTurn {
            content,
            node_id: Some(nid),
            status: UserTurnStatus::Active,
        } if content == "hello local" && nid == "u-local"
    ));

    // Remote UserTurnStarted (from Screen 2) must mark prior turn Completed and append new Active turn
    process_streamed_engine_event(
        &mut app,
        TuiEngineEvent::UserTurnStarted {
            thread_id: "t1".to_string(),
            queue_id: Some("q-remote".to_string()),
            user_node_id: "u-remote".to_string(),
            content: "from screen 2".to_string(),
            attachment_count: 2,
        },
        &mut state,
    );
    let blocks = &app.thread_store.thread_blocks.get("t1").unwrap().blocks;
    assert_eq!(blocks.len(), 2);
    assert!(matches!(
        &blocks[0],
        TranscriptBlock::UserTurn {
            status: UserTurnStatus::Completed,
            ..
        }
    ));
    assert!(matches!(
        &blocks[1],
        TranscriptBlock::UserTurn {
            content,
            node_id: Some(nid),
            status: UserTurnStatus::Active,
        } if content == "from screen 2\n[2 image attachment(s)]" && nid == "u-remote"
    ));
    assert!(app
        .thread_store
        .active_transcript_md
        .contains("from screen 2"));

    // ThreadTranscriptUpdated syncs turns while preserving active_user_node_id
    process_streamed_engine_event(
        &mut app,
        TuiEngineEvent::ThreadTranscriptUpdated {
            thread_id: "t1".to_string(),
            turns: vec![
                HydratedTurn {
                    id: "u-local".to_string(),
                    role: "user".to_string(),
                    content: "hello local".to_string(),
                },
                HydratedTurn {
                    id: "a-1".to_string(),
                    role: "assistant".to_string(),
                    content: "reply 1".to_string(),
                },
                HydratedTurn {
                    id: "u-remote".to_string(),
                    role: "user".to_string(),
                    content: "from screen 2".to_string(),
                },
            ],
        },
        &mut state,
    );
    let synced_blocks = &app.thread_store.thread_blocks.get("t1").unwrap().blocks;
    assert_eq!(synced_blocks.len(), 3);
    assert!(matches!(
        &synced_blocks[2],
        TranscriptBlock::UserTurn {
            node_id: Some(nid),
            status: UserTurnStatus::Active,
            ..
        } if nid == "u-remote"
    ));
    assert!(app.thread_store.active_transcript_md.contains("reply 1"));
}

#[test]
fn queued_prompt_popped_restores_composer_without_polluting_history() {
    use crate::app::{ThreadItem, ThreadStore};
    use crate::engine_port::{QueuedTurnSummary, RemovedQueuedTurn};

    let mut app = App {
        thread_store: ThreadStore {
            active_thread_id: "t1".to_string(),
            threads: vec![ThreadItem {
                id: "t1".to_string(),
                title: "Main".to_string(),
                custom_name: None,
                anchors: Vec::new(),
            }],
            ..Default::default()
        },
        ..Default::default()
    };
    app.thread_store.thread_queued_turns.insert(
        "t1".to_string(),
        vec![QueuedTurnSummary {
            queue_id: "q-1".to_string(),
            content: "recalled text".to_string(),
            attachment_count: 1,
            created_at_ms: 1,
        }],
    );
    let (_tx, mut rx) = mpsc::unbounded_channel();
    let mut state = RunnerDispatchState::default();
    let att = grein_core::ImageAttachment {
        mime_type: "image/png".to_string(),
        data_base64: "AQID".to_string(),
        label: None,
    };

    process_runner_local_event(
        &mut app,
        RunnerLocalEvent::QueuedPromptPopped {
            thread_id: "t1".to_string(),
            removed: RemovedQueuedTurn {
                queue_id: "q-1".to_string(),
                content: "recalled text".to_string(),
                attachments: vec![att.clone()],
            },
        },
        &mut rx,
        &mut state,
    );

    assert_eq!(app.composer.input_buffer, "recalled text");
    assert_eq!(app.composer.pending_attachments, vec![att]);
    assert!(!app.thread_store.thread_queued_turns.contains_key("t1"));
    assert!(
        app.composer.composer_history.entries().is_empty(),
        "popping a queued prompt must not prematurely add it to ComposerHistory"
    );
}

#[test]
fn snapshot_local_events_pin_restore_diff_refresh_and_fork_exit_focus() {
    use crate::app::{FocusedPane, ThreadItem, ThreadStore};
    use grein_core::{
        RestoreSnapshotResult, RewindAndForkResult, SnapshotBackend, SnapshotDiffSummary,
        SnapshotId, SnapshotTrigger, ThreadId, ThreadKind, WorkspaceSnapshot,
    };

    let tid = ThreadId::new_v7();
    let t_str = tid.to_string();
    let fork_tid = ThreadId::new_v7();
    let fork_str = fork_tid.to_string();

    let make_snap = |snap_tid: ThreadId, pinned: bool| WorkspaceSnapshot {
        id: SnapshotId::new_v7(),
        thread_id: snap_tid,
        node_id: None,
        turn_id: None,
        tool_call_id: None,
        tool_name: None,
        trigger: SnapshotTrigger::Manual,
        label: Some("cp".to_string()),
        workspace_root: "/repo".to_string(),
        worktree_path: "/repo".to_string(),
        backend: SnapshotBackend::GitTree,
        git_ref: None,
        commit_oid: None,
        tree_oid: None,
        base_head_oid: None,
        base_branch: None,
        shadow_path: None,
        files_changed: 1,
        insertions: 1,
        deletions: 0,
        pinned,
        created_at_ms: 100,
    };

    let snap = make_snap(tid, false);
    let safety = make_snap(tid, false);
    let mut app = App {
        thread_store: ThreadStore {
            active_thread_id: t_str.clone(),
            threads: vec![ThreadItem {
                id: t_str.clone(),
                title: "Main".to_string(),
                custom_name: None,
                anchors: Vec::new(),
            }],
            ..Default::default()
        },
        ..Default::default()
    };
    app.thread_store.thread_meta.insert(
        t_str.clone(),
        ThreadMeta {
            thread_id: t_str.clone(),
            kind: ThreadKind::Agent,
            ..Default::default()
        },
    );
    app.apply_snapshots_loaded(&t_str, vec![snap.clone()]);
    app.open_snapshots_timeline(Some(&t_str), Some(snap.id));
    app.pending_actions.clear();

    let (_tx, mut rx) = mpsc::unbounded_channel();
    let mut state = RunnerDispatchState::default();

    // 1. SnapshotPinUpdated toggles pinned and sets status notice
    process_runner_local_event(
        &mut app,
        RunnerLocalEvent::SnapshotPinUpdated {
            thread_id: t_str.clone(),
            snapshot_id: snap.id,
            pinned: true,
        },
        &mut rx,
        &mut state,
    );
    assert!(app.snapshots_for_thread(&t_str)[0].pinned);
    assert_eq!(
        app.interaction.status_notice.as_deref(),
        Some("Checkpoint pinned")
    );

    // 2. SnapshotRestored clears stale diff_preview and refreshes PreviewSnapshotDiff if show_diff is true
    if let Some(ref mut tl) = app.interaction.snapshots_timeline {
        tl.show_diff = true;
        tl.diff_preview = Some(SnapshotDiffSummary {
            snapshot_id: snap.id,
            compare_to_snapshot_id: None,
            files_changed: 1,
            insertions: 1,
            deletions: 0,
            diff_text: "+stale".to_string(),
            truncated: false,
        });
    }
    process_runner_local_event(
        &mut app,
        RunnerLocalEvent::SnapshotRestored(Box::new(RestoreSnapshotResult {
            snapshot: snap.clone(),
            safety_snapshot: Some(safety),
            files_restored: 1,
            files_removed: 0,
            conversation_restored: false,
            summary: "Restored 1 file".to_string(),
        })),
        &mut rx,
        &mut state,
    );
    {
        let tl = app.interaction.snapshots_timeline.as_ref().unwrap();
        assert!(tl.diff_preview.is_none());
        assert_eq!(tl.diff_loading, Some(snap.id));
    }
    assert!(app.pending_actions.iter().any(|a| matches!(
        a,
        AppAction::PreviewSnapshotDiff { snapshot_id, .. } if *snapshot_id == snap.id
    )));
    app.pending_actions.clear();

    // 3. SnapshotRewoundAndForked closes timeline and restores focus (even before ThreadCreated arrives)
    process_runner_local_event(
        &mut app,
        RunnerLocalEvent::SnapshotRewoundAndForked(Box::new(RewindAndForkResult {
            snapshot: snap,
            thread_id: fork_tid,
            title: "Forked".to_string(),
            worktree_path: "/repo-wt".to_string(),
            branch_name: Some("fork-wt".to_string()),
        })),
        &mut rx,
        &mut state,
    );
    assert!(!app.is_snapshots_visible());
    assert_eq!(app.interaction.focused_pane, FocusedPane::Composer);
    assert!(app.pending_actions.iter().any(|a| matches!(
        a,
        AppAction::ListSnapshots { thread_id } if thread_id == &fork_str
    )));
}

#[tokio::test]
async fn dispatch_snapshots_handles_pin_and_optimistic_thread_created_on_fork() {
    use crate::engine_port::{HydratedSession, TuiEnginePort};
    use grein_core::{
        RewindAndForkRequest, RewindAndForkResult, SnapshotBackend, SnapshotId, SnapshotTrigger,
        ThreadId, WorkspaceSnapshot,
    };
    use std::sync::Arc;

    struct StubSnapEngine {
        fork_tid: ThreadId,
        snap: WorkspaceSnapshot,
    }
    #[async_trait::async_trait]
    impl TuiEnginePort for StubSnapEngine {
        async fn hydrate_session(&self) -> std::io::Result<HydratedSession> {
            Ok(HydratedSession {
                active_thread_id: String::new(),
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
        async fn set_snapshot_pinned(
            &self,
            _snapshot_id: &SnapshotId,
            _pinned: bool,
        ) -> Result<bool, String> {
            Ok(true)
        }
        async fn rewind_and_fork_snapshot(
            &self,
            _req: RewindAndForkRequest,
        ) -> Result<RewindAndForkResult, String> {
            Ok(RewindAndForkResult {
                snapshot: self.snap.clone(),
                thread_id: self.fork_tid,
                title: "Rewind Branch".to_string(),
                worktree_path: "/tmp/wt".to_string(),
                branch_name: Some("rewind-wt".to_string()),
            })
        }
    }

    let tid = ThreadId::new_v7();
    let fork_tid = ThreadId::new_v7();
    let snap = WorkspaceSnapshot {
        id: SnapshotId::new_v7(),
        thread_id: tid,
        node_id: None,
        turn_id: None,
        tool_call_id: None,
        tool_name: None,
        trigger: SnapshotTrigger::Manual,
        label: None,
        workspace_root: "/repo".to_string(),
        worktree_path: "/repo".to_string(),
        backend: SnapshotBackend::GitTree,
        git_ref: None,
        commit_oid: None,
        tree_oid: None,
        base_head_oid: None,
        base_branch: None,
        shadow_path: None,
        files_changed: 0,
        insertions: 0,
        deletions: 0,
        pinned: false,
        created_at_ms: 100,
    };
    let engine: Arc<dyn TuiEnginePort> = Arc::new(StubSnapEngine {
        fork_tid,
        snap: snap.clone(),
    });
    let (tx, mut rx) = mpsc::unbounded_channel();

    assert!(
        super::super::dispatch_snapshots::try_dispatch_snapshot_action(
            &engine,
            AppAction::SetSnapshotPinned {
                thread_id: tid.to_string(),
                snapshot_id: snap.id,
                pinned: true,
            },
            &tx,
        )
        .is_ok()
    );
    let ev = rx.recv().await.expect("pin updated");
    assert!(matches!(
        ev,
        RunnerLocalEvent::SnapshotPinUpdated { snapshot_id, pinned: true, .. } if snapshot_id == snap.id
    ));

    assert!(
        super::super::dispatch_snapshots::try_dispatch_snapshot_action(
            &engine,
            AppAction::RewindAndForkSnapshot {
                snapshot_id: snap.id,
                title: None,
            },
            &tx,
        )
        .is_ok()
    );
    let mut saw_thread_created = false;
    let mut saw_forked = false;
    for _ in 0..3 {
        match rx.recv().await.expect("fork events") {
            RunnerLocalEvent::Engine(TuiEngineEvent::ThreadCreated { thread })
                if thread.id == fork_tid.to_string() =>
            {
                saw_thread_created = true;
            }
            RunnerLocalEvent::SnapshotRewoundAndForked(res) if res.thread_id == fork_tid => {
                saw_forked = true;
            }
            _ => {}
        }
    }
    assert!(saw_thread_created && saw_forked);
}
