use super::*;
use crate::app::{ThreadItem, ThreadStore};
use crate::engine_port::{
    EnqueueTurnResult, HydratedSession, QueuedTurnSummary, RemovedQueuedTurn, TuiEnginePort,
};
use crate::runner::dispatch_loop::PendingLocalUserTurn;
use crate::transcript::{TranscriptBlock, UserTurnStatus};
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc;

#[test]
fn image_only_prompt_dedupes_against_placeholder_and_avoids_double_suffix() {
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
    let att = grein_core::ImageAttachment {
        mime_type: "image/png".to_string(),
        data_base64: "AQID".to_string(),
        label: None,
    };
    app.composer.pending_attachments = vec![att.clone(), att];
    app.submit_composer_prompt("");
    let (_tx, mut rx) = mpsc::unbounded_channel();
    let mut state = RunnerDispatchState::default();
    state
        .pending_local_user_turns
        .entry("t1".to_string())
        .or_default()
        .push_back(PendingLocalUserTurn {
            queue_id: None,
            raw_prompt: String::new(),
            attachment_count: 2,
        });

    process_runner_local_event(
        &mut app,
        RunnerLocalEvent::TurnEnqueueConfirmed {
            thread_id: "t1".to_string(),
            raw_prompt: String::new(),
            attachment_count: 2,
            result: EnqueueTurnResult {
                queue_id: "q-img".to_string(),
                started: true,
            },
        },
        &mut rx,
        &mut state,
    );
    process_streamed_engine_event(
        &mut app,
        TuiEngineEvent::UserTurnStarted {
            thread_id: "t1".to_string(),
            queue_id: Some("q-img".to_string()),
            user_node_id: "u-img".to_string(),
            content: "[2 image attachment(s)]".to_string(),
            attachment_count: 2,
        },
        &mut state,
    );

    let blocks = &app.thread_store.thread_blocks.get("t1").unwrap().blocks;
    assert_eq!(blocks.len(), 1, "image-only local turn must dedupe: {blocks:?}");
    assert!(matches!(
        &blocks[0],
        TranscriptBlock::UserTurn {
            content,
            node_id: Some(nid),
            status: UserTurnStatus::Active,
        } if content == "[2 image attachment(s)]" && nid == "u-img"
    ));

    // Also when UserTurnStarted arrives before TurnEnqueueConfirmed (matching empty raw_prompt):
    let att2 = grein_core::ImageAttachment {
        mime_type: "image/png".to_string(),
        data_base64: "BAUG".to_string(),
        label: None,
    };
    app.thread_store
        .thread_statuses
        .insert("t1".to_string(), "idle".to_string());
    app.composer.pending_attachments = vec![att2];
    app.submit_composer_prompt("");
    state
        .pending_local_user_turns
        .entry("t1".to_string())
        .or_default()
        .push_back(PendingLocalUserTurn {
            queue_id: None,
            raw_prompt: String::new(),
            attachment_count: 1,
        });
    process_streamed_engine_event(
        &mut app,
        TuiEngineEvent::UserTurnStarted {
            thread_id: "t1".to_string(),
            queue_id: None,
            user_node_id: "u-img-2".to_string(),
            content: "[1 image attachment(s)]".to_string(),
            attachment_count: 1,
        },
        &mut state,
    );
    let blocks = &app.thread_store.thread_blocks.get("t1").unwrap().blocks;
    assert_eq!(blocks.len(), 2, "unconfirmed image-only turn must dedupe: {blocks:?}");
    assert!(matches!(
        &blocks[1],
        TranscriptBlock::UserTurn {
            content,
            node_id: Some(nid),
            status: UserTurnStatus::Active,
        } if content == "[1 image attachment(s)]" && nid == "u-img-2"
    ));
}

#[test]
fn turn_enqueue_confirmed_not_started_cleans_markdown_and_empty_blocks_sync() {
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
    app.submit_composer_prompt("queued behind remote");
    let (_tx, mut rx) = mpsc::unbounded_channel();
    let mut state = RunnerDispatchState::default();
    state
        .pending_local_user_turns
        .entry("t1".to_string())
        .or_default()
        .push_back(PendingLocalUserTurn {
            queue_id: None,
            raw_prompt: "queued behind remote".to_string(),
            attachment_count: 0,
        });

    process_runner_local_event(
        &mut app,
        RunnerLocalEvent::TurnEnqueueConfirmed {
            thread_id: "t1".to_string(),
            raw_prompt: "queued behind remote".to_string(),
            attachment_count: 0,
            result: EnqueueTurnResult {
                queue_id: "q-1".to_string(),
                started: false,
            },
        },
        &mut rx,
        &mut state,
    );

    assert!(app.thread_store.thread_blocks.get("t1").unwrap().is_empty());
    assert!(
        !app.thread_store.active_transcript_md.contains("queued behind remote"),
        "active_transcript_md retained phantom prompt: {}",
        app.thread_store.active_transcript_md
    );
    assert!(
        !app.thread_store
            .thread_transcripts
            .get("t1")
            .is_some_and(|s| s.contains("queued behind remote")),
        "thread_transcripts retained phantom prompt"
    );
    assert!(app.has_synchronized_blocks("t1", &app.thread_store.active_transcript_md));

    // When thread already has prior turns, started: false removes only the unconfirmed user turn.
    app.thread_store
        .thread_statuses
        .insert("t1".to_string(), "idle".to_string());
    app.submit_composer_prompt("first");
    app.apply_agent_response("reply");
    app.thread_store
        .thread_statuses
        .insert("t1".to_string(), "idle".to_string());
    app.submit_composer_prompt("second queued");
    state
        .pending_local_user_turns
        .entry("t1".to_string())
        .or_default()
        .push_back(PendingLocalUserTurn {
            queue_id: None,
            raw_prompt: "second queued".to_string(),
            attachment_count: 0,
        });
    process_runner_local_event(
        &mut app,
        RunnerLocalEvent::TurnEnqueueConfirmed {
            thread_id: "t1".to_string(),
            raw_prompt: "second queued".to_string(),
            attachment_count: 0,
            result: EnqueueTurnResult {
                queue_id: "q-2".to_string(),
                started: false,
            },
        },
        &mut rx,
        &mut state,
    );
    assert!(app.thread_store.active_transcript_md.contains("first"));
    assert!(app.thread_store.active_transcript_md.contains("reply"));
    assert!(!app.thread_store.active_transcript_md.contains("second queued"));
    assert!(app.has_synchronized_blocks("t1", &app.thread_store.active_transcript_md));
}

#[test]
fn turn_dispatch_failed_clears_active_user_turns_and_unconfirmed_turn() {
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
    app.submit_composer_prompt("will fail");
    let (_tx, mut rx) = mpsc::unbounded_channel();
    let mut state = RunnerDispatchState::default();
    state
        .pending_local_user_turns
        .entry("t1".to_string())
        .or_default()
        .push_back(PendingLocalUserTurn {
            queue_id: None,
            raw_prompt: "will fail".to_string(),
            attachment_count: 0,
        });

    process_runner_local_event(
        &mut app,
        RunnerLocalEvent::TurnDispatchFailed {
            thread_id: "t1".to_string(),
            raw_prompt: "will fail".to_string(),
            attachment_count: 0,
            err: "daemon down".to_string(),
        },
        &mut rx,
        &mut state,
    );

    let blocks = &app.thread_store.thread_blocks.get("t1").unwrap().blocks;
    assert!(
        !blocks.iter().any(|b| matches!(
            b,
            TranscriptBlock::UserTurn {
                status: UserTurnStatus::Active,
                ..
            }
        )),
        "active user turn status must not linger after TurnDispatchFailed: {blocks:?}"
    );
    assert!(
        !app.thread_store.active_transcript_md.contains("# User: will fail"),
        "unconfirmed user markdown must be cleaned up: {}",
        app.thread_store.active_transcript_md
    );

    app.thread_store
        .thread_blocks
        .get_mut("t1")
        .unwrap()
        .push_user_with_status("confirmed", Some("u-1".to_string()), UserTurnStatus::Active);
    apply_runner_error(&mut app, Some("t1".to_string()), "late error".to_string());
    let blocks_after = &app.thread_store.thread_blocks.get("t1").unwrap().blocks;
    assert!(
        !blocks_after.iter().any(|b| matches!(
            b,
            TranscriptBlock::UserTurn {
                status: UserTurnStatus::Active,
                ..
            }
        )),
        "apply_runner_error must clear active user turns: {blocks_after:?}"
    );
}

#[test]
fn apply_runner_error_clears_cancelling_state_notice_and_unfinished_tools() {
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
    app.thread_store
        .cancelling_threads
        .insert("t1".to_string(), "slow prompt".to_string());
    app.thread_store
        .cancelling_threads
        .insert("t2".to_string(), "other thread".to_string());
    app.thread_store
        .thread_active_tool
        .insert("t1".to_string(), Some("bash".to_string()));
    app.thread_store
        .thread_active_tools
        .insert("t1".to_string(), vec![Default::default()]);
    app.thread_store
        .thread_blocks
        .entry("t1".to_string())
        .or_default()
        .start_tool_call(Some("tc-1".to_string()), "bash", Some("sleep 30".to_string()), Some(100));
    app.set_typed_notice(
        crate::app::render_cache::StatusNoticeKind::Warning,
        "Cancelling [Main]: \"slow prompt\"".to_string(),
        Some(std::time::Duration::from_secs(10)),
    );

    apply_runner_error(&mut app, Some("t1".to_string()), "runner crashed".to_string());

    assert!(
        !app.thread_store.cancelling_threads.contains_key("t1"),
        "target thread must be removed from cancelling_threads"
    );
    assert!(
        app.thread_store.cancelling_threads.contains_key("t2"),
        "unrelated thread cancelling_threads must remain intact"
    );
    assert_eq!(
        app.interaction.status_notice.as_deref(),
        Some("Error: runner crashed")
    );
    let blocks = &app.thread_store.thread_blocks["t1"].blocks;
    assert!(
        blocks.iter().any(|b| matches!(
            b,
            TranscriptBlock::ToolCall {
                completed: true,
                live_status: Some(st),
                ..
            } if st == "cancelled"
        )),
        "unfinished tool blocks must close cleanly on runner error: {blocks:?}"
    );
}

#[test]
fn turn_completed_preserves_unconfirmed_pending_local_turn_for_next_prompt() {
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
    app.submit_composer_prompt("second prompt");
    let mut state = RunnerDispatchState::default();
    state
        .pending_local_user_turns
        .entry("t1".to_string())
        .or_default()
        .push_back(PendingLocalUserTurn {
            queue_id: None,
            raw_prompt: "second prompt".to_string(),
            attachment_count: 0,
        });

    process_streamed_engine_event(
        &mut app,
        TuiEngineEvent::TurnCompleted {
            thread_id: "t1".to_string(),
            billed_tokens: None,
        },
        &mut state,
    );
    assert!(
        state.pending_local_user_turns.contains_key("t1"),
        "TurnCompleted must preserve queue_id.is_none() pending dedupe entry"
    );

    process_streamed_engine_event(
        &mut app,
        TuiEngineEvent::UserTurnStarted {
            thread_id: "t1".to_string(),
            queue_id: Some("q-2".to_string()),
            user_node_id: "u-2".to_string(),
            content: "second prompt".to_string(),
            attachment_count: 0,
        },
        &mut state,
    );
    let user_turns = app
        .thread_store
        .thread_blocks
        .get("t1")
        .unwrap()
        .blocks
        .iter()
        .filter(|b| matches!(b, TranscriptBlock::UserTurn { .. }))
        .count();
    assert_eq!(user_turns, 1, "second prompt must dedupe cleanly");
}

#[tokio::test]
async fn deferred_pop_on_local_pending_in_flight_dedupe_draft_guard_and_pruning() {
    #[derive(Default)]
    struct PopCalls {
        removed: Vec<(String, String)>,
    }

    struct StubQueuePort {
        calls: Arc<Mutex<PopCalls>>,
        fail_remove: Arc<Mutex<bool>>,
    }

    #[async_trait::async_trait]
    impl TuiEnginePort for StubQueuePort {
        async fn hydrate_session(&self) -> std::io::Result<HydratedSession> {
            Ok(HydratedSession {
                active_thread_id: "t1".to_string(),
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
        async fn enqueue_thread_turn(
            &self,
            _thread_id: &str,
            _prompt: &str,
            _attachments: &[grein_core::ImageAttachment],
        ) -> std::io::Result<EnqueueTurnResult> {
            Ok(EnqueueTurnResult {
                queue_id: "q-server-1".to_string(),
                started: false,
            })
        }
        async fn remove_queued_turn(
            &self,
            thread_id: &str,
            queue_id: &str,
        ) -> std::io::Result<RemovedQueuedTurn> {
            self.calls
                .lock()
                .unwrap()
                .removed
                .push((thread_id.to_string(), queue_id.to_string()));
            if *self.fail_remove.lock().unwrap() {
                return Err(std::io::Error::other("remove failed"));
            }
            Ok(RemovedQueuedTurn {
                queue_id: queue_id.to_string(),
                content: "queued msg".to_string(),
                attachments: Vec::new(),
            })
        }
    }

    let calls = Arc::new(Mutex::new(PopCalls::default()));
    let fail_remove = Arc::new(Mutex::new(false));
    let engine: Arc<dyn TuiEnginePort> = Arc::new(StubQueuePort {
        calls: Arc::clone(&calls),
        fail_remove: Arc::clone(&fail_remove),
    });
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
    app.thread_store
        .thread_statuses
        .insert("t1".to_string(), "streaming".to_string());
    let (local_ev_tx, mut local_ev_rx) = mpsc::unbounded_channel();
    let (err_tx, _err_rx) = mpsc::unbounded_channel();
    let (pty_write_tx, _pty_write_rx) = mpsc::unbounded_channel();
    let ports = super::super::dispatch_loop::RunnerDispatchPorts {
        engine,
        preferences: Arc::clone(&app.services.preferences),
        local_ev_tx,
        err_tx,
        pty_write_tx,
        mouse_capture: None,
    };
    let mut state = RunnerDispatchState::default();
    let (_e_tx, mut e_rx) = mpsc::unbounded_channel();

    // 1. Submit while busy -> local-pending-1; immediately pop before PromptEnqueued arrives.
    app.submit_composer_prompt("queued msg");
    assert!(app.pop_latest_queued_prompt_for_active());
    super::super::dispatch_loop::drain_pending_actions(&mut app, &ports, &mut state);
    tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    assert!(
        calls.lock().unwrap().removed.is_empty(),
        "must defer pop until local-pending-* maps to server queue_id: {:?}",
        calls.lock().unwrap().removed
    );

    // Drain PromptEnqueued -> triggers deferred pop with server queue_id "q-server-1"
    while let Ok(ev) = local_ev_rx.try_recv() {
        process_runner_local_event(&mut app, ev, &mut e_rx, &mut state);
    }
    super::super::dispatch_loop::drain_pending_actions(&mut app, &ports, &mut state);
    tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    assert_eq!(
        calls.lock().unwrap().removed,
        vec![("t1".to_string(), "q-server-1".to_string())]
    );

    // 2. Duplicate pop while q-server-1 is in flight must be ignored
    app.thread_store.thread_queued_turns.insert(
        "t1".to_string(),
        vec![QueuedTurnSummary {
            queue_id: "q-server-1".to_string(),
            content: "queued msg".to_string(),
            attachment_count: 0,
            created_at_ms: 1,
        }],
    );
    app.pending_actions.push_back(AppAction::PopQueuedPrompt {
        thread_id: "t1".to_string(),
        queue_id: "q-server-1".to_string(),
    });
    super::super::dispatch_loop::drain_pending_actions(&mut app, &ports, &mut state);
    tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    assert_eq!(calls.lock().unwrap().removed.len(), 1);

    // 3. Non-destructive draft merge in QueuedPromptPopped when user typed while RPC was in flight
    app.composer.input_buffer = "active draft".to_string();
    while let Ok(ev) = local_ev_rx.try_recv() {
        process_runner_local_event(&mut app, ev, &mut e_rx, &mut state);
    }
    assert_eq!(app.composer.input_buffer, "queued msg\n\nactive draft");
    assert!(app
        .interaction
        .status_notice
        .as_deref()
        .is_some_and(|n| n.contains("Combined recalled prompt")));
    assert!(state.local_to_server_queue_ids.is_empty());

    // 4. QueuedPromptPopFailed clears in_flight_pop_queue_ids so retry works
    app.composer.input_buffer.clear();
    *fail_remove.lock().unwrap() = true;
    app.pending_actions.push_back(AppAction::PopQueuedPrompt {
        thread_id: "t1".to_string(),
        queue_id: "q-retry".to_string(),
    });
    super::super::dispatch_loop::drain_pending_actions(&mut app, &ports, &mut state);
    tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    while let Ok(ev) = local_ev_rx.try_recv() {
        process_runner_local_event(&mut app, ev, &mut e_rx, &mut state);
    }
    assert!(!state.in_flight_pop_queue_ids.contains("q-retry"));
    assert!(app
        .interaction
        .status_notice
        .as_deref()
        .is_some_and(|n| n.contains("Failed to recall queued prompt")));

    // 5. Pruning local_to_server_queue_ids on UserTurnStarted, ThreadDeleted, and SessionHydrated
    state
        .local_to_server_queue_ids
        .insert("local-a".into(), ("t1".into(), "srv-a".into()));
    process_streamed_engine_event(
        &mut app,
        TuiEngineEvent::UserTurnStarted {
            thread_id: "t1".to_string(),
            queue_id: Some("srv-a".to_string()),
            user_node_id: "u-a".to_string(),
            content: "hi".to_string(),
            attachment_count: 0,
        },
        &mut state,
    );
    assert!(!state.local_to_server_queue_ids.contains_key("local-a"));

    state
        .local_to_server_queue_ids
        .insert("local-b".into(), ("t1".into(), "srv-b".into()));
    state
        .deferred_pops
        .insert("local-c".into(), "t1".into());
    process_streamed_engine_event(
        &mut app,
        TuiEngineEvent::ThreadDeleted {
            thread_id: "t1".to_string(),
            next_active_thread_id: String::new(),
        },
        &mut state,
    );
    assert!(state.local_to_server_queue_ids.is_empty());
    assert!(state.deferred_pops.is_empty());

    state
        .local_to_server_queue_ids
        .insert("local-d".into(), ("t2".into(), "srv-d".into()));
    process_runner_local_event(
        &mut app,
        RunnerLocalEvent::SessionHydrated {
            session: HydratedSession {
                active_thread_id: String::new(),
                threads: Vec::new(),
            },
            meta: Vec::new(),
        },
        &mut e_rx,
        &mut state,
    );
    assert!(state.local_to_server_queue_ids.is_empty());
}

fn build_queue_test_app(thread_id: &str) -> App {
    App {
        thread_store: ThreadStore {
            active_thread_id: thread_id.to_string(),
            threads: vec![ThreadItem {
                id: thread_id.to_string(),
                title: "Main".to_string(),
                custom_name: None,
                anchors: Vec::new(),
            }],
            ..Default::default()
        },
        ..Default::default()
    }
}

#[test]
fn queued_prompt_popped_combines_draft_when_user_typed_during_in_flight_pop() {
    let mut app = build_queue_test_app("t1");
    let mut state = RunnerDispatchState::default();
    let (_e_tx, mut e_rx) = mpsc::unbounded_channel();
    app.composer.input_buffer = "typing while pop ran".to_string();

    process_runner_local_event(
        &mut app,
        RunnerLocalEvent::QueuedPromptPopped {
            thread_id: "t1".to_string(),
            removed: RemovedQueuedTurn {
                queue_id: "q-1".to_string(),
                content: "recalled queued text".to_string(),
                attachments: Vec::new(),
            },
        },
        &mut e_rx,
        &mut state,
    );

    assert_eq!(
        app.composer.input_buffer,
        "recalled queued text\n\ntyping while pop ran"
    );
    assert!(app
        .interaction
        .status_notice
        .as_deref()
        .is_some_and(|n| n.contains("Combined recalled prompt")));
}

#[test]
fn turn_enqueue_confirmed_not_started_resets_optimistic_streaming_when_no_active_turn() {
    let mut app = build_queue_test_app("t1");
    let mut state = RunnerDispatchState::default();
    let (_e_tx, mut e_rx) = mpsc::unbounded_channel();
    app.submit_composer_prompt("hello");
    assert_eq!(
        app.thread_store.thread_statuses.get("t1").map(String::as_str),
        Some("streaming")
    );

    process_runner_local_event(
        &mut app,
        RunnerLocalEvent::TurnEnqueueConfirmed {
            thread_id: "t1".to_string(),
            raw_prompt: "hello".to_string(),
            attachment_count: 0,
            result: EnqueueTurnResult {
                queue_id: "q-paused".to_string(),
                started: false,
            },
        },
        &mut e_rx,
        &mut state,
    );

    assert_eq!(
        app.thread_store.thread_statuses.get("t1").map(String::as_str),
        Some("idle")
    );
    assert!(!app.thread_store.thread_turn_started_ms.contains_key("t1"));
}

#[test]
fn identical_back_to_back_enqueue_actions_claim_distinct_local_ids() {
    let mut app = build_queue_test_app("t1");
    app.thread_store
        .thread_statuses
        .insert("t1".to_string(), "streaming".to_string());
    app.submit_composer_prompt("same prompt");
    app.submit_composer_prompt("same prompt");
    let queued = app
        .thread_store
        .thread_queued_turns
        .get("t1")
        .expect("queued turns");
    assert_eq!(queued.len(), 2);
    assert_ne!(queued[0].queue_id, queued[1].queue_id);

    let mut state = RunnerDispatchState::default();
    let items = app.thread_store.thread_queued_turns.get("t1").unwrap();
    let first_claim = items
        .iter()
        .find(|item| {
            item.queue_id.starts_with("local-pending-")
                && !state.claimed_local_queue_ids.contains(&item.queue_id)
                && !state.local_to_server_queue_ids.contains_key(&item.queue_id)
                && item.content == "same prompt"
        })
        .unwrap()
        .queue_id
        .clone();
    state.claimed_local_queue_ids.insert(first_claim.clone());
    let second_claim = items
        .iter()
        .find(|item| {
            item.queue_id.starts_with("local-pending-")
                && !state.claimed_local_queue_ids.contains(&item.queue_id)
                && !state.local_to_server_queue_ids.contains_key(&item.queue_id)
                && item.content == "same prompt"
        })
        .unwrap()
        .queue_id
        .clone();
    assert_ne!(first_claim, second_claim);
}

#[tokio::test]
async fn edit_queued_prompt_defers_local_pending_and_restores_draft_on_not_found() {
    struct StubEditPort {
        edits: Arc<Mutex<Vec<(String, String, String)>>>,
        not_found: Arc<Mutex<bool>>,
    }

    #[async_trait::async_trait]
    impl TuiEnginePort for StubEditPort {
        async fn hydrate_session(&self) -> std::io::Result<HydratedSession> {
            Ok(HydratedSession {
                active_thread_id: "t1".to_string(),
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
        async fn enqueue_thread_turn(
            &self,
            _thread_id: &str,
            _prompt: &str,
            _attachments: &[grein_core::ImageAttachment],
        ) -> std::io::Result<EnqueueTurnResult> {
            Ok(EnqueueTurnResult {
                queue_id: "q-srv-edit".to_string(),
                started: false,
            })
        }
        async fn edit_queued_turn(
            &self,
            thread_id: &str,
            queue_id: &str,
            prompt: &str,
        ) -> std::io::Result<()> {
            self.edits
                .lock()
                .unwrap()
                .push((thread_id.to_string(), queue_id.to_string(), prompt.to_string()));
            if *self.not_found.lock().unwrap() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    "queued turn not found",
                ));
            }
            Ok(())
        }
    }

    let edits = Arc::new(Mutex::new(Vec::new()));
    let not_found = Arc::new(Mutex::new(false));
    let engine: Arc<dyn TuiEnginePort> = Arc::new(StubEditPort {
        edits: Arc::clone(&edits),
        not_found: Arc::clone(&not_found),
    });
    let mut app = build_queue_test_app("t1");
    app.thread_store
        .thread_statuses
        .insert("t1".to_string(), "streaming".to_string());
    let (local_ev_tx, mut local_ev_rx) = mpsc::unbounded_channel();
    let (err_tx, _err_rx) = mpsc::unbounded_channel();
    let (pty_write_tx, _pty_write_rx) = mpsc::unbounded_channel();
    let ports = super::super::dispatch_loop::RunnerDispatchPorts {
        engine,
        preferences: Arc::clone(&app.services.preferences),
        local_ev_tx,
        err_tx,
        pty_write_tx,
        mouse_capture: None,
    };
    let mut state = RunnerDispatchState::default();
    let (_e_tx, mut e_rx) = mpsc::unbounded_channel();

    app.submit_composer_prompt("original");
    let lid = app.thread_store.thread_queued_turns["t1"][0].queue_id.clone();
    assert!(app.begin_edit_queued_prompt("t1", &lid));
    app.composer.input_buffer = "edited".to_string();
    app.submit_composer_prompt("edited");
    assert_eq!(app.thread_store.thread_queued_turns["t1"][0].content, "edited");

    super::super::dispatch_loop::drain_pending_actions(&mut app, &ports, &mut state);
    tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    assert!(edits.lock().unwrap().is_empty(), "must defer edit until server queue_id arrives");

    while let Ok(ev) = local_ev_rx.try_recv() {
        process_runner_local_event(&mut app, ev, &mut e_rx, &mut state);
    }
    super::super::dispatch_loop::drain_pending_actions(&mut app, &ports, &mut state);
    tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    assert_eq!(
        *edits.lock().unwrap(),
        vec![("t1".to_string(), "q-srv-edit".to_string(), "edited".to_string())]
    );

    *not_found.lock().unwrap() = true;
    app.pending_actions.push_back(AppAction::EditQueuedPrompt {
        thread_id: "t1".to_string(),
        queue_id: "q-srv-edit".to_string(),
        prompt: "edited again".to_string(),
    });
    super::super::dispatch_loop::drain_pending_actions(&mut app, &ports, &mut state);
    tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    while let Ok(ev) = local_ev_rx.try_recv() {
        process_runner_local_event(&mut app, ev, &mut e_rx, &mut state);
    }
    assert_eq!(app.composer.input_buffer, "edited again");
    assert_eq!(
        app.interaction.status_notice.as_deref(),
        Some("Queued turn already started — kept edits as draft")
    );
}


#[path = "local_events_queue_edit_tests.rs"]
mod edit_tests;
