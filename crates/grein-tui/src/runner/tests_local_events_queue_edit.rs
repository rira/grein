use std::sync::Arc;

use tokio::sync::mpsc;

use crate::app::{App, ThreadItem, ThreadStore};
use crate::engine_port::{EnqueueTurnResult, HydratedSession, TuiEngineEvent, TuiEnginePort};
use crate::runner::dispatch::RunnerLocalEvent;
use crate::runner::dispatch_loop::RunnerDispatchState;
use crate::runner::local_events::process_runner_local_event;

fn build_queue_test_app(thread_id: &str) -> App {
    let mut app = App {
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
    };
    app.thread_store
        .thread_statuses
        .insert(thread_id.to_string(), "streaming".to_string());
    app
}

fn make_queued(id: &str, content: &str) -> crate::engine_port::QueuedTurnSummary {
    crate::engine_port::QueuedTurnSummary {
        queue_id: id.to_string(),
        content: content.to_string(),
        attachment_count: 0,
        created_at_ms: 1,
    }
}

#[test]
fn edit_queued_prompt_transient_failure_rolls_back_queue_and_restores_draft() {
    let mut app = build_queue_test_app("t1");
    app.thread_store
        .thread_queued_turns
        .insert("t1".to_string(), vec![make_queued("q-1", "v1")]);
    assert!(app.begin_edit_queued_prompt("t1", "q-1"));
    app.submit_composer_prompt("v2");
    assert_eq!(app.thread_store.thread_queued_turns["t1"][0].content, "v2");

    let mut state = RunnerDispatchState::default();
    let (_e_tx, mut e_rx) = mpsc::unbounded_channel();
    process_runner_local_event(
        &mut app,
        RunnerLocalEvent::QueuedPromptEditFailed {
            thread_id: "t1".to_string(),
            queue_id: "q-1".to_string(),
            prompt: "v2".to_string(),
            err: "rpc timeout".to_string(),
        },
        &mut e_rx,
        &mut state,
    );

    assert_eq!(app.thread_store.thread_queued_turns["t1"][0].content, "v1");
    assert_eq!(app.composer.input_buffer, "v2");
    assert!(app.composer.pending_edit_originals.is_empty());
    assert!(app
        .interaction
        .status_notice
        .as_deref()
        .is_some_and(|n| n.contains("kept edits as draft")));
}

#[test]
fn edit_queued_prompt_repeat_edit_failure_rolls_back_to_committed_v2() {
    let mut app = build_queue_test_app("t1");
    app.thread_store
        .thread_queued_turns
        .insert("t1".to_string(), vec![make_queued("q-1", "v1")]);
    let mut state = RunnerDispatchState::default();
    let (_e_tx, mut e_rx) = mpsc::unbounded_channel();

    assert!(app.begin_edit_queued_prompt("t1", "q-1"));
    app.submit_composer_prompt("v2");
    process_runner_local_event(
        &mut app,
        RunnerLocalEvent::QueuedPromptEditSucceeded {
            thread_id: "t1".to_string(),
            queue_id: "q-1".to_string(),
        },
        &mut e_rx,
        &mut state,
    );
    assert!(app.composer.pending_edit_originals.is_empty());

    assert!(app.begin_edit_queued_prompt("t1", "q-1"));
    app.submit_composer_prompt("v3");
    process_runner_local_event(
        &mut app,
        RunnerLocalEvent::QueuedPromptEditFailed {
            thread_id: "t1".to_string(),
            queue_id: "q-1".to_string(),
            prompt: "v3".to_string(),
            err: "socket closed".to_string(),
        },
        &mut e_rx,
        &mut state,
    );

    assert_eq!(app.thread_store.thread_queued_turns["t1"][0].content, "v2");
    assert_eq!(app.composer.input_buffer, "v3");
}

#[tokio::test]
async fn edit_queued_prompt_local_pending_rekeys_and_rolls_back_on_transient_failure() {
    use std::io;
    struct FailEditEngine;

    #[async_trait::async_trait]
    impl TuiEnginePort for FailEditEngine {
        async fn hydrate_session(&self) -> io::Result<HydratedSession> {
            Ok(HydratedSession {
                active_thread_id: "t1".to_string(),
                threads: Vec::new(),
            })
        }
        async fn send_turn(&self, _thread_id: &str, _prompt: &str) -> io::Result<()> {
            Ok(())
        }
        async fn fork_thread(&self, _thread_id: &str, _anchor_id: &str) -> io::Result<String> {
            Ok("f".to_string())
        }
        async fn merge_thread(&self, _source_id: &str, _target_id: &str) -> io::Result<()> {
            Ok(())
        }
        async fn resolve_permission(&self, _request_id: &str, _approved: bool) -> io::Result<()> {
            Ok(())
        }
        async fn subscribe_events(&self) -> io::Result<mpsc::UnboundedReceiver<TuiEngineEvent>> {
            Ok(mpsc::unbounded_channel().1)
        }
        async fn enqueue_thread_turn(
            &self,
            _thread_id: &str,
            _prompt: &str,
            _attachments: &[grein_core::ImageAttachment],
        ) -> io::Result<EnqueueTurnResult> {
            Ok(EnqueueTurnResult {
                started: false,
                queue_id: "q-1".to_string(),
            })
        }
        async fn edit_queued_turn(
            &self,
            _thread_id: &str,
            _queue_id: &str,
            _prompt: &str,
        ) -> io::Result<()> {
            Err(io::Error::other("transient rpc error"))
        }
    }

    let engine: Arc<dyn TuiEnginePort> = Arc::new(FailEditEngine);
    let mut app = build_queue_test_app("t1");
    app.thread_store
        .thread_statuses
        .insert("t1".to_string(), "streaming".to_string());
    let (local_ev_tx, mut local_ev_rx) = mpsc::unbounded_channel();
    let (err_tx, _err_rx) = mpsc::unbounded_channel();
    let (pty_write_tx, _pty_write_rx) = mpsc::channel(16);
    let ports = crate::runner::dispatch_loop::RunnerDispatchPorts {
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
    let lid = app.thread_store.thread_queued_turns["t1"][0]
        .queue_id
        .clone();
    assert!(app.begin_edit_queued_prompt("t1", &lid));
    app.submit_composer_prompt("edited");
    crate::runner::dispatch_loop::drain_pending_actions(&mut app, &ports, &mut state);

    let enqueued_ev = tokio::time::timeout(std::time::Duration::from_secs(2), local_ev_rx.recv())
        .await
        .expect("PromptEnqueued timeout")
        .expect("PromptEnqueued channel open");
    process_runner_local_event(&mut app, enqueued_ev, &mut e_rx, &mut state);
    assert!(app
        .composer
        .pending_edit_originals
        .contains_key(&("t1".to_string(), "q-1".to_string())));

    crate::runner::dispatch_loop::drain_pending_actions(&mut app, &ports, &mut state);
    let failed_ev = tokio::time::timeout(std::time::Duration::from_secs(2), local_ev_rx.recv())
        .await
        .expect("QueuedPromptEditFailed timeout")
        .expect("QueuedPromptEditFailed channel open");
    process_runner_local_event(&mut app, failed_ev, &mut e_rx, &mut state);

    assert_eq!(
        app.thread_store.thread_queued_turns["t1"][0].content,
        "original"
    );
    assert_eq!(app.composer.input_buffer, "edited");
    assert!(app.composer.pending_edit_originals.is_empty());
}

#[test]
fn edit_queued_prompt_failure_while_editing_another_item_stashes_to_thread_drafts() {
    let mut app = build_queue_test_app("t1");
    app.thread_store.thread_queued_turns.insert(
        "t1".to_string(),
        vec![make_queued("q-1", "first"), make_queued("q-2", "second")],
    );
    app.set_focus(crate::app::FocusedPane::Composer);
    assert!(app.begin_edit_queued_prompt("t1", "q-1"));
    app.submit_composer_prompt("edit1");
    assert!(app.begin_edit_queued_prompt("t1", "q-2"));

    let mut state = RunnerDispatchState::default();
    let (_e_tx, mut e_rx) = mpsc::unbounded_channel();
    process_runner_local_event(
        &mut app,
        RunnerLocalEvent::QueuedPromptEditFailed {
            thread_id: "t1".to_string(),
            queue_id: "q-1".to_string(),
            prompt: "edit1".to_string(),
            err: "offline".to_string(),
        },
        &mut e_rx,
        &mut state,
    );

    assert_eq!(app.composer.input_buffer, "second");
    assert_eq!(
        app.composer
            .editing_queued
            .as_ref()
            .map(|e| e.queue_id.as_str()),
        Some("q-2")
    );
    assert_eq!(
        app.thread_store.thread_drafts.get("t1").map(String::as_str),
        Some("edit1")
    );
    assert_eq!(
        app.thread_store.thread_queued_turns["t1"][0].content,
        "first"
    );

    assert!(app.handle_key_event(crossterm::event::KeyEvent::new(
        crossterm::event::KeyCode::Esc,
        crossterm::event::KeyModifiers::NONE,
    )));
    assert!(app.composer.editing_queued.is_none());
    assert_eq!(app.composer.input_buffer, "edit1");
    assert!(!app.thread_store.thread_drafts.contains_key("t1"));
}

#[test]
fn user_turn_started_clears_stale_editing_queued_preserving_draft() {
    let mut app = build_queue_test_app("t1");
    app.thread_store
        .thread_queued_turns
        .insert("t1".to_string(), vec![make_queued("q-1", "first")]);
    assert!(app.begin_edit_queued_prompt("t1", "q-1"));
    app.composer.input_buffer = "my edits".to_string();

    crate::runner::engine_events::apply_engine_event(
        &mut app,
        TuiEngineEvent::UserTurnStarted {
            thread_id: "t1".to_string(),
            queue_id: Some("q-1".to_string()),
            user_node_id: "u-1".to_string(),
            content: "first".to_string(),
            attachment_count: 0,
        },
    );
    assert!(app.composer.editing_queued.is_none());
    assert_eq!(app.composer.input_buffer, "my edits");
}

#[test]
fn turn_queue_updated_clears_stale_editing_queued_preserving_draft() {
    let mut app = build_queue_test_app("t1");
    app.thread_store
        .thread_queued_turns
        .insert("t1".to_string(), vec![make_queued("q-2", "second")]);
    assert!(app.begin_edit_queued_prompt("t1", "q-2"));
    app.composer.input_buffer = "draft two".to_string();

    crate::runner::engine_events::apply_engine_event(
        &mut app,
        TuiEngineEvent::TurnQueueUpdated {
            thread_id: "t1".to_string(),
            queued: Vec::new(),
            paused: false,
        },
    );
    assert!(app.composer.editing_queued.is_none());
    assert_eq!(app.composer.input_buffer, "draft two");
}

#[test]
fn switch_thread_consumes_thread_draft_so_queued_edit_exit_never_resurrects_sent_draft() {
    let mut app = build_queue_test_app("t1");
    app.thread_store.threads.push(crate::app::ThreadItem {
        id: "t2".to_string(),
        title: "Second".to_string(),
        custom_name: None,
        anchors: Vec::new(),
    });
    app.thread_store
        .thread_queued_turns
        .insert("t1".to_string(), vec![make_queued("q-1", "queued item")]);
    app.set_focus(crate::app::FocusedPane::Composer);
    app.composer.input_buffer = "old".to_string();
    app.switch_thread("t2");
    app.switch_thread("t1");
    assert_eq!(app.composer.input_buffer, "old");
    assert!(!app.thread_store.thread_drafts.contains_key("t1"));

    let p = std::mem::take(&mut app.composer.input_buffer);
    app.submit_composer_prompt(p);
    assert!(app.composer.input_buffer.is_empty());
    assert!(app.begin_edit_queued_prompt("t1", "q-1"));
    assert!(app.handle_key_event(crossterm::event::KeyEvent::new(
        crossterm::event::KeyCode::Esc,
        crossterm::event::KeyModifiers::NONE,
    )));
    assert!(app.composer.editing_queued.is_none());
    assert!(app.composer.input_buffer.is_empty());
}

#[test]
fn queued_prompt_popped_while_editing_another_item_stashes_without_corrupting_edit_buffer() {
    let mut app = build_queue_test_app("t1");
    app.thread_store.thread_queued_turns.insert(
        "t1".to_string(),
        vec![make_queued("q-1", "first"), make_queued("q-2", "second")],
    );
    app.set_focus(crate::app::FocusedPane::Composer);
    assert!(app.begin_edit_queued_prompt("t1", "q-2"));

    let mut state = RunnerDispatchState::default();
    let (_e_tx, mut e_rx) = mpsc::unbounded_channel();
    process_runner_local_event(
        &mut app,
        RunnerLocalEvent::QueuedPromptPopped {
            thread_id: "t1".to_string(),
            removed: crate::engine_port::RemovedQueuedTurn {
                queue_id: "q-1".to_string(),
                content: "edited q1".to_string(),
                attachments: Vec::new(),
            },
        },
        &mut e_rx,
        &mut state,
    );

    assert_eq!(app.composer.input_buffer, "second");
    assert_eq!(
        app.composer
            .editing_queued
            .as_ref()
            .map(|e| e.queue_id.as_str()),
        Some("q-2")
    );
    assert_eq!(
        app.thread_store.thread_drafts.get("t1").map(String::as_str),
        Some("edited q1")
    );

    assert!(app.handle_key_event(crossterm::event::KeyEvent::new(
        crossterm::event::KeyCode::Esc,
        crossterm::event::KeyModifiers::NONE,
    )));
    assert!(app.composer.editing_queued.is_none());
    assert_eq!(app.composer.input_buffer, "edited q1");
    assert!(!app.thread_store.thread_drafts.contains_key("t1"));
}

#[test]
fn stale_editing_queued_transition_restores_stashed_thread_draft() {
    let mut app = build_queue_test_app("t1");
    app.thread_store
        .thread_queued_turns
        .insert("t1".to_string(), vec![make_queued("q-2", "second")]);
    assert!(app.begin_edit_queued_prompt("t1", "q-2"));
    app.composer.input_buffer = "my q2 edit".to_string();
    app.thread_store
        .thread_drafts
        .insert("t1".to_string(), "stashed q1".to_string());

    crate::runner::engine_events::apply_engine_event(
        &mut app,
        TuiEngineEvent::TurnQueueUpdated {
            thread_id: "t1".to_string(),
            queued: Vec::new(),
            paused: false,
        },
    );
    assert!(app.composer.editing_queued.is_none());
    assert_eq!(app.composer.input_buffer, "stashed q1\n\nmy q2 edit");
    assert!(!app.thread_store.thread_drafts.contains_key("t1"));
}

#[test]
fn deferred_edit_and_deferred_pop_rolls_back_optimistic_local_pending_item() {
    let mut app = build_queue_test_app("t1");
    app.submit_composer_prompt("v1");
    let lid = app.thread_store.thread_queued_turns["t1"][0]
        .queue_id
        .clone();
    assert!(app.begin_edit_queued_prompt("t1", &lid));
    app.submit_composer_prompt("v2");
    assert_eq!(app.thread_store.thread_queued_turns["t1"][0].content, "v2");

    let mut state = RunnerDispatchState::default();
    state
        .deferred_edits
        .insert(lid.clone(), ("t1".to_string(), "v2".to_string()));
    state.deferred_pops.insert(lid.clone(), "t1".to_string());
    let (_e_tx, mut e_rx) = mpsc::unbounded_channel();

    process_runner_local_event(
        &mut app,
        RunnerLocalEvent::PromptEnqueued {
            thread_id: "t1".to_string(),
            local_id: Some(lid),
            result: EnqueueTurnResult {
                started: false,
                queue_id: "q-srv".to_string(),
            },
        },
        &mut e_rx,
        &mut state,
    );

    assert_eq!(app.thread_store.thread_queued_turns["t1"][0].content, "v1");
    assert!(app.composer.pending_edit_originals.is_empty());
}

#[test]
fn submit_steer_prompt_restores_stashed_draft_without_attaching_stashed_images_to_steer() {
    let mut app = build_queue_test_app("t1");
    app.thread_store
        .thread_queued_turns
        .insert("t1".to_string(), vec![make_queued("q-1", "queued")]);
    assert!(app.begin_edit_queued_prompt("t1", "q-1"));
    let att = grein_core::ImageAttachment {
        mime_type: "image/png".to_string(),
        data_base64: "AAAA".to_string(),
        label: None,
    };
    app.thread_store
        .thread_drafts
        .insert("t1".to_string(), "stashed text".to_string());
    app.thread_store
        .thread_pending_attachments
        .insert("t1".to_string(), vec![att.clone()]);

    app.composer.input_buffer.clear();
    app.submit_steer_prompt("steer now");
    let action = app.pending_actions.pop_front();
    assert!(matches!(
        action,
        Some(crate::app::AppAction::SteerPrompt { ref prompt, ref attachments, .. })
            if prompt == "steer now" && attachments.is_empty()
    ));
    assert!(app.composer.editing_queued.is_none());
    assert_eq!(app.composer.input_buffer, "stashed text");
    assert_eq!(app.composer.pending_attachments, vec![att]);
}

#[test]
fn reconnect_while_editing_queued_preserves_stashed_draft_and_attachments() {
    let mut app = build_queue_test_app("t1");
    app.thread_store
        .thread_queued_turns
        .insert("t1".to_string(), vec![make_queued("q-1", "queued")]);
    assert!(app.begin_edit_queued_prompt("t1", "q-1"));
    app.composer.input_buffer = "editing".to_string();
    let att = grein_core::ImageAttachment {
        mime_type: "image/png".to_string(),
        data_base64: "BBBB".to_string(),
        label: None,
    };
    app.thread_store
        .thread_drafts
        .insert("t1".to_string(), "stashed".to_string());
    app.thread_store
        .thread_pending_attachments
        .insert("t1".to_string(), vec![att.clone()]);

    let session = HydratedSession {
        active_thread_id: "t1".to_string(),
        threads: vec![crate::engine_port::HydratedThread {
            id: "t1".to_string(),
            title: "Main".to_string(),
            ..Default::default()
        }],
    };
    crate::runner::apply_reconnected_session(&mut app, &session, Vec::new());

    assert!(app.composer.editing_queued.is_none());
    assert_eq!(app.composer.input_buffer, "stashed\n\nediting");
    assert_eq!(app.composer.pending_attachments, vec![att]);
}
