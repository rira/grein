use super::*;
use crate::app::{ThreadItem, ThreadStore};
use crate::engine_port::EnqueueTurnResult;
use crate::runner::dispatch_loop::PendingLocalUserTurn;
use crate::transcript::{TranscriptBlock, UserTurnStatus};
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
    assert_eq!(
        blocks.len(),
        1,
        "image-only local turn must dedupe: {blocks:?}"
    );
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
    assert_eq!(
        blocks.len(),
        2,
        "unconfirmed image-only turn must dedupe: {blocks:?}"
    );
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
        !app.thread_store
            .active_transcript_md
            .contains("queued behind remote"),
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
    assert!(!app
        .thread_store
        .active_transcript_md
        .contains("second queued"));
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
        !app.thread_store
            .active_transcript_md
            .contains("# User: will fail"),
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
        .start_tool_call(
            Some("tc-1".to_string()),
            "bash",
            Some("sleep 30".to_string()),
            Some(100),
        );
    app.set_typed_notice(
        crate::app::render_cache::StatusNoticeKind::Warning,
        "Cancelling [Main]: \"slow prompt\"".to_string(),
        Some(std::time::Duration::from_secs(10)),
    );

    apply_runner_error(
        &mut app,
        Some("t1".to_string()),
        "runner crashed".to_string(),
    );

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

#[cfg(test)]
#[path = "local_events_queue_part2_tests.rs"]
mod part2;
