use super::*;
use crate::app::{render_cache::compute_transcript_cache_key, ThreadItem};
use crate::engine_port::TuiEngineEvent;
use crate::runner::{apply_engine_event, apply_hydrated_session};
use crate::theme::{ThemePalette, ThemePreset};
use crate::transcript::UserTurnStatus;

fn setup_active_app() -> App {
    let mut app = App::default();
    app.thread_store.active_thread_id = "a1".to_string();
    app.thread_store.threads = vec![
        ThreadItem {
            id: "a1".to_string(),
            title: "Agent One".to_string(),
            custom_name: None,
            anchors: Vec::new(),
        },
        ThreadItem {
            id: "a2".to_string(),
            title: "Agent Two".to_string(),
            custom_name: None,
            anchors: Vec::new(),
        },
    ];
    app.thread_store
        .thread_statuses
        .insert("a1".to_string(), "streaming".to_string());
    app.thread_store
        .thread_statuses
        .insert("a2".to_string(), "idle".to_string());
    app
}

#[test]
fn turn_cancelled_clears_runtime_finalizes_tools_pushes_marker_and_suppresses_done_notifications() {
    let mut app = setup_active_app();
    apply_engine_event(
        &mut app,
        TuiEngineEvent::UserTurnStarted {
            thread_id: "a1".to_string(),
            queue_id: None,
            user_node_id: "u1".to_string(),
            content: "/unknown".to_string(),
            attachment_count: 0,
        },
    );
    app.thread_store
        .thread_turn_started_ms
        .insert("a1".to_string(), now_epoch_ms().saturating_sub(1500));
    apply_engine_event(
        &mut app,
        TuiEngineEvent::ThoughtChunk {
            thread_id: "a1".to_string(),
            content: "thinking...".to_string(),
        },
    );
    apply_engine_event(
        &mut app,
        TuiEngineEvent::StreamChunk {
            thread_id: "a1".to_string(),
            content: "Partial reply".to_string(),
        },
    );
    apply_engine_event(
        &mut app,
        TuiEngineEvent::ToolInvoked {
            thread_id: "a1".to_string(),
            tool_name: "read_file".to_string(),
            tool_call_id: Some("tc-1".to_string()),
            summary: Some("src/main.rs".to_string()),
            started_at_ms: Some(100),
        },
    );
    app.thread_store
        .cancelling_threads
        .insert("a1".to_string(), "/unknown".to_string());
    app.set_typed_notice(
        StatusNoticeKind::Warning,
        "Cancelling [Agent One]: \"/unknown\"".to_string(),
        Some(std::time::Duration::from_secs(10)),
    );

    apply_engine_event(
        &mut app,
        TuiEngineEvent::TurnCancelled {
            thread_id: "a1".to_string(),
            stop_reason: Some("cancelled".to_string()),
            billed_tokens: Some(42),
        },
    );

    assert!(!app.thread_store.cancelling_threads.contains_key("a1"));
    assert!(!app.thread_store.streaming_assistant_threads.contains("a1"));
    assert!(!app.thread_store.thread_thoughts.contains_key("a1"));
    assert!(!app.thread_store.thread_active_tool.contains_key("a1"));
    assert!(!app.thread_store.thread_active_tools.contains_key("a1"));
    assert!(!app.thread_store.thread_turn_started_ms.contains_key("a1"));
    assert_eq!(
        app.thread_store
            .thread_statuses
            .get("a1")
            .map(String::as_str),
        Some("idle")
    );

    let blocks = &app.thread_store.thread_blocks["a1"].blocks;
    assert!(matches!(
        blocks.first(),
        Some(TranscriptBlock::UserTurn {
            status: UserTurnStatus::Completed,
            ..
        })
    ));
    assert!(blocks.iter().any(|b| matches!(
        b,
        TranscriptBlock::ToolCall {
            completed: true,
            live_status: Some(st),
            ..
        } if st == "cancelled"
    )));
    assert!(blocks
        .iter()
        .any(|b| matches!(b, TranscriptBlock::TurnCancelled { .. })));

    let notice = app.status_notice().expect("timed cancel toast expected");
    assert_eq!(notice.kind, StatusNoticeKind::Warning);
    assert_eq!(notice.text, "⊘ Cancelled [Agent One]");
    assert!(notice.expires_at.is_some());
    assert!(!notice.text.contains("Done"));
    assert!(!notice.text.contains("completed with no output"));
    assert_eq!(app.effective_unread_badge("a1"), None);
}

#[test]
fn turn_cancelled_on_background_thread_suppresses_completed_badge_and_gates_empty_short_marker() {
    let mut app = setup_active_app();
    app.thread_store
        .thread_statuses
        .insert("a2".to_string(), "streaming".to_string());
    app.thread_store
        .thread_turn_started_ms
        .insert("a2".to_string(), now_epoch_ms());

    apply_engine_event(
        &mut app,
        TuiEngineEvent::TurnCancelled {
            thread_id: "a2".to_string(),
            stop_reason: None,
            billed_tokens: None,
        },
    );

    assert_eq!(
        app.thread_store
            .thread_statuses
            .get("a2")
            .map(String::as_str),
        Some("idle")
    );
    assert_eq!(app.effective_unread_badge("a2"), None);
    let has_marker = app.thread_store.thread_blocks.get("a2").is_some_and(|tb| {
        tb.blocks
            .iter()
            .any(|b| matches!(b, TranscriptBlock::TurnCancelled { .. }))
    });
    assert!(
        !has_marker,
        "sub-200ms cancel with no output/tools should not push TurnCancelled marker"
    );

    // Long-running background cancel (>200ms) pushes TurnCancelled marker, still no Completed badge
    app.thread_store
        .thread_statuses
        .insert("a2".to_string(), "streaming".to_string());
    app.thread_store
        .thread_turn_started_ms
        .insert("a2".to_string(), now_epoch_ms().saturating_sub(1500));
    apply_engine_event(
        &mut app,
        TuiEngineEvent::TurnCancelled {
            thread_id: "a2".to_string(),
            stop_reason: Some("user_abort".to_string()),
            billed_tokens: None,
        },
    );
    assert_eq!(app.effective_unread_badge("a2"), None);
    let has_marker_long = app.thread_store.thread_blocks.get("a2").is_some_and(|tb| {
        tb.blocks
            .iter()
            .any(|b| matches!(b, TranscriptBlock::TurnCancelled { .. }))
    });
    assert!(
        has_marker_long,
        "long cancel should push TurnCancelled marker"
    );
}

#[test]
fn turn_completed_and_thread_error_clear_only_matching_thread_cancelling_state() {
    let mut app = setup_active_app();
    app.thread_store
        .cancelling_threads
        .insert("a1".to_string(), "fix auth".to_string());
    app.set_typed_notice(
        StatusNoticeKind::Warning,
        "Cancelling [Agent One]: \"fix auth\"".to_string(),
        Some(std::time::Duration::from_secs(10)),
    );

    // Unrelated thread a2 completing must NOT clear a1's cancelling state or notice
    apply_engine_event(
        &mut app,
        TuiEngineEvent::TurnCompleted {
            thread_id: "a2".to_string(),
            billed_tokens: None,
        },
    );
    assert!(app.thread_store.cancelling_threads.contains_key("a1"));
    assert_eq!(
        app.interaction.status_notice.as_deref(),
        Some("Cancelling [Agent One]: \"fix auth\"")
    );

    // Matching thread a1 completing clears its cancelling state and stale notice
    apply_engine_event(
        &mut app,
        TuiEngineEvent::TurnCompleted {
            thread_id: "a1".to_string(),
            billed_tokens: None,
        },
    );
    assert!(!app.thread_store.cancelling_threads.contains_key("a1"));
    assert!(app.interaction.status_notice.is_none());

    // Background ThreadError for a2 clears a2 cancelling state without clearing a1's notice
    app.thread_store
        .cancelling_threads
        .insert("a1".to_string(), "keep me".to_string());
    app.thread_store
        .cancelling_threads
        .insert("a2".to_string(), "drop me".to_string());
    app.set_typed_notice(
        StatusNoticeKind::Warning,
        "Cancelling [Agent One]: \"keep me\"".to_string(),
        Some(std::time::Duration::from_secs(10)),
    );
    apply_engine_event(
        &mut app,
        TuiEngineEvent::ThreadError {
            thread_id: "a2".to_string(),
            message: "boom".to_string(),
        },
    );
    assert!(!app.thread_store.cancelling_threads.contains_key("a2"));
    assert!(app.thread_store.cancelling_threads.contains_key("a1"));
    assert_eq!(
        app.interaction.status_notice.as_deref(),
        Some("Cancelling [Agent One]: \"keep me\"")
    );
}

#[test]
fn cancelling_threads_cleared_on_session_hydrated_and_thread_deleted() {
    let mut app = setup_active_app();
    app.thread_store
        .cancelling_threads
        .insert("a1".to_string(), "p1".to_string());
    app.thread_store
        .cancelling_threads
        .insert("a2".to_string(), "p2".to_string());

    apply_engine_event(
        &mut app,
        TuiEngineEvent::ThreadDeleted {
            thread_id: "a2".to_string(),
            next_active_thread_id: "a1".to_string(),
        },
    );
    assert!(!app.thread_store.cancelling_threads.contains_key("a2"));
    assert!(app.thread_store.cancelling_threads.contains_key("a1"));

    apply_hydrated_session(
        &mut app,
        &crate::engine_port::HydratedSession {
            active_thread_id: String::new(),
            threads: Vec::new(),
        },
    );
    assert!(app.thread_store.cancelling_threads.is_empty());
}

#[test]
fn turn_cancelled_transcript_block_renders_without_heavy_cross_and_updates_cache_key() {
    let mut app = setup_active_app();
    app.thread_store
        .thread_blocks
        .entry("a1".to_string())
        .or_default()
        .push_user_with_status("run job", Some("u1".to_string()), UserTurnStatus::Completed);
    app.thread_store
        .thread_blocks
        .entry("a1".to_string())
        .or_default()
        .start_tool_call(
            Some("t1".into()),
            "bash",
            Some("cargo test".into()),
            Some(10),
        );
    app.thread_store
        .thread_blocks
        .get_mut("a1")
        .unwrap()
        .cancel_unfinished_tools();
    sync_thread_blocks_md(&mut app, "a1");

    let key_before = compute_transcript_cache_key(&app, "a1", 80, true, 1000);
    app.thread_store
        .thread_blocks
        .get_mut("a1")
        .unwrap()
        .push_turn_cancelled(None, 1400);
    sync_thread_blocks_md(&mut app, "a1");
    let key_after = compute_transcript_cache_key(&app, "a1", 80, true, 1000);
    assert_ne!(key_before, key_after);

    let theme = ThemePalette::from_preset(ThemePreset::TokyoNight);
    let rendered = app.thread_store.thread_blocks["a1"]
        .render_lines_with_theme(80, &theme)
        .iter()
        .map(|l| {
            l.spans
                .iter()
                .map(|s| s.content.as_ref())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(rendered.contains("⊘ Cancelled · 1.4s"), "{rendered}");
    assert!(
        !rendered.contains('\u{2716}'),
        "must never use heavy cross: {rendered}"
    );
    let plain = app.thread_store.thread_blocks["a1"].full_plain_text();
    assert!(plain.contains("⊘ Cancelled · 1.4s"), "{plain}");
    assert!(
        plain.contains("⊘ bash"),
        "cancelled tool must use ⊘ glyph in plain text: {plain}"
    );
    assert!(
        !plain.contains("✓ bash"),
        "cancelled tool must not use ✓ glyph in plain text: {plain}"
    );
    assert!(
        !plain.contains('\u{2716}'),
        "plain text must not contain heavy cross: {plain}"
    );
}

#[test]
fn thread_status_changed_idle_and_error_clear_cancelling_streaming_and_notice() {
    let mut app = setup_active_app();
    for terminal_status in ["idle", "error"] {
        app.thread_store
            .cancelling_threads
            .insert("a1".to_string(), "fix bug".to_string());
        app.thread_store
            .cancelling_threads
            .insert("a2".to_string(), "keep a2".to_string());
        app.thread_store
            .streaming_assistant_threads
            .insert("a1".to_string());
        app.set_typed_notice(
            StatusNoticeKind::Warning,
            "Cancelling [Agent One]: \"fix bug\"".to_string(),
            Some(std::time::Duration::from_secs(10)),
        );

        apply_engine_event(
            &mut app,
            TuiEngineEvent::ThreadStatusChanged {
                thread_id: "a1".to_string(),
                status: terminal_status.to_string(),
            },
        );

        assert!(
            !app.thread_store.cancelling_threads.contains_key("a1"),
            "status={terminal_status} must clear cancelling_threads for a1"
        );
        assert!(
            !app.thread_store.streaming_assistant_threads.contains("a1"),
            "status={terminal_status} must clear streaming_assistant_threads for a1"
        );
        assert!(
            app.interaction.status_notice.is_none(),
            "status={terminal_status} must clear stale cancelling notice for a1"
        );
        assert!(app.thread_store.cancelling_threads.contains_key("a2"));
    }
}

#[test]
fn user_turn_started_clears_stale_cancelling_state_across_all_paths() {
    let mut app = setup_active_app();
    app.thread_store
        .cancelling_threads
        .insert("a1".to_string(), "old turn".to_string());
    super::super::apply_user_turn_started(
        &mut app,
        "a1".to_string(),
        None,
        "u-new".to_string(),
        "new turn".to_string(),
        0,
        false,
    );
    assert!(!app.thread_store.cancelling_threads.contains_key("a1"));

    // Early-return matched_local path must also clear cancelling_threads
    app.thread_store
        .thread_blocks
        .entry("a1".to_string())
        .or_default()
        .push_user_with_status("pending local", None, UserTurnStatus::Active);
    app.thread_store
        .cancelling_threads
        .insert("a1".to_string(), "stale".to_string());
    super::super::apply_user_turn_started(
        &mut app,
        "a1".to_string(),
        None,
        "u-local".to_string(),
        "pending local".to_string(),
        0,
        true,
    );
    assert!(!app.thread_store.cancelling_threads.contains_key("a1"));

    // Early-return duplicate user_node_id path must also clear cancelling_threads
    app.thread_store
        .cancelling_threads
        .insert("a1".to_string(), "stale 2".to_string());
    super::super::apply_user_turn_started(
        &mut app,
        "a1".to_string(),
        None,
        "u-local".to_string(),
        "pending local".to_string(),
        0,
        false,
    );
    assert!(!app.thread_store.cancelling_threads.contains_key("a1"));
}

#[test]
fn turn_cancelled_purges_permissions_promotes_next_and_preserves_persistent_error_notice() {
    let mut app = setup_active_app();
    let mut p_a1_urgent = PendingPermission::simple("req-a1-u", "Allow a1 urgent?");
    p_a1_urgent.thread_id = Some("a1".to_string());
    let mut p_a2_urgent = PendingPermission::simple("req-a2-u", "Allow a2 urgent?");
    p_a2_urgent.thread_id = Some("a2".to_string());
    let mut p_a1_def = PendingPermission::simple("req-a1-d", "Allow a1 deferred?");
    p_a1_def.thread_id = Some("a1".to_string());
    let mut p_a2_def = PendingPermission::simple("req-a2-d", "Allow a2 deferred?");
    p_a2_def.thread_id = Some("a2".to_string());

    app.modals.push_permission(p_a1_urgent);
    app.modals.push_permission(p_a2_urgent);
    app.modals.deferred_permissions.push_back(p_a1_def);
    app.modals.deferred_permissions.push_back(p_a2_def);
    app.mark_unread_badge("a2", UnreadBadge::Attention);

    // Persistent Error notice must NOT be overwritten by background TurnCancelled
    app.set_error_notice("Error: daemon warning");
    apply_engine_event(
        &mut app,
        TuiEngineEvent::TurnCancelled {
            thread_id: "a2".to_string(),
            stop_reason: None,
            billed_tokens: None,
        },
    );
    assert!(!app.thread_has_pending_permission("a2"));
    assert_eq!(app.effective_unread_badge("a2"), None);
    assert!(app.thread_has_pending_permission("a1"));
    assert_eq!(
        app.status_notice().map(|n| (n.kind, n.text)),
        Some((StatusNoticeKind::Error, "Error: daemon warning".to_string()))
    );

    // Foreground TurnCancelled without local cancelling_threads also preserves persistent Error notice
    apply_engine_event(
        &mut app,
        TuiEngineEvent::TurnCancelled {
            thread_id: "a1".to_string(),
            stop_reason: None,
            billed_tokens: None,
        },
    );
    assert!(!app.thread_has_pending_permission("a1"));
    assert_eq!(
        app.status_notice().map(|n| (n.kind, n.text)),
        Some((StatusNoticeKind::Error, "Error: daemon warning".to_string()))
    );

    // Active permission modal for cancelled thread is dismissed and next eligible permission promoted
    let mut p_a1_front = PendingPermission::simple("req-a1-front", "Allow a1 front?");
    p_a1_front.thread_id = Some("a1".to_string());
    let mut p_other = PendingPermission::simple("req-other", "Allow other?");
    p_other.thread_id = Some("a2".to_string());
    app.modals.push_permission(p_a1_front);
    app.modals.push_permission(p_other);
    app.thread_store
        .cancelling_threads
        .insert("a1".to_string(), "abort".to_string());
    apply_engine_event(
        &mut app,
        TuiEngineEvent::TurnCancelled {
            thread_id: "a1".to_string(),
            stop_reason: None,
            billed_tokens: None,
        },
    );
    assert_eq!(
        app.modals
            .active_permission()
            .map(|p| p.request_id.as_str()),
        Some("req-other")
    );
    assert_eq!(
        app.status_notice().map(|n| n.text),
        Some("⊘ Cancelled [Agent One]".to_string())
    );
}

#[test]
fn turn_completed_while_cancelling_closes_unfinished_tools() {
    let mut app = setup_active_app();
    app.thread_store
        .thread_blocks
        .entry("a1".to_string())
        .or_default()
        .start_tool_call(
            Some("tc-1".into()),
            "read_file",
            Some("lib.rs".into()),
            Some(10),
        );
    app.thread_store
        .cancelling_threads
        .insert("a1".to_string(), "stop".to_string());

    apply_engine_event(
        &mut app,
        TuiEngineEvent::TurnCompleted {
            thread_id: "a1".to_string(),
            billed_tokens: None,
        },
    );

    let blocks = &app.thread_store.thread_blocks["a1"].blocks;
    assert!(blocks.iter().any(|b| matches!(
        b,
        TranscriptBlock::ToolCall {
            completed: true,
            live_status: Some(st),
            ..
        } if st == "cancelled"
    )));
    let plain = app.thread_store.thread_blocks["a1"].full_plain_text();
    assert!(plain.contains("⊘ read_file"), "{plain}");
}

#[test]
fn untargeted_error_sets_error_notice_without_corrupting_active_thread() {
    use crate::app::{ActiveToolActivity, StreamStyle};
    use crate::runner::local_events::apply_runner_error;

    let mut app = setup_active_app();
    app.ui_prefs.stream_style = StreamStyle::Smooth;
    app.thread_store
        .thread_statuses
        .insert("a1".to_string(), "thinking".to_string());
    app.thread_store
        .thread_thoughts
        .insert("a1".to_string(), "deep thought".to_string());
    app.thread_store
        .thread_turn_started_ms
        .insert("a1".to_string(), 1234);
    app.thread_store
        .thread_active_tool
        .insert("a1".to_string(), Some("bash".to_string()));
    app.thread_store.thread_active_tools.insert(
        "a1".to_string(),
        vec![ActiveToolActivity {
            tool_call_id: Some("tc-1".to_string()),
            tool_name: "bash".to_string(),
            summary: Some("echo hi".to_string()),
            started_at_ms: 1234,
        }],
    );
    app.thread_store.active_transcript_md = "existing".to_string();
    app.thread_store
        .thread_transcripts
        .insert("a1".to_string(), "existing".to_string());
    app.ui_prefs.stream_reveal.push("a1", "buffered");

    apply_engine_event(
        &mut app,
        TuiEngineEvent::Error {
            message: "global rpc failure".to_string(),
        },
    );
    assert_eq!(
        app.status_notice().map(|n| (n.kind, n.text)),
        Some((
            StatusNoticeKind::Error,
            "Error: global rpc failure".to_string()
        ))
    );
    assert_eq!(
        app.thread_store
            .thread_statuses
            .get("a1")
            .map(String::as_str),
        Some("thinking")
    );
    assert_eq!(
        app.thread_store
            .thread_thoughts
            .get("a1")
            .map(String::as_str),
        Some("deep thought")
    );
    assert_eq!(
        app.thread_store.thread_turn_started_ms.get("a1").copied(),
        Some(1234)
    );
    assert_eq!(
        app.thread_store.thread_active_tools.get("a1").map(Vec::len),
        Some(1)
    );
    assert_eq!(app.thread_store.active_transcript_md, "existing");
    assert!(!app.thread_store.thread_blocks.contains_key("a1"));

    apply_runner_error(&mut app, None, "untargeted runner failure".to_string());
    assert_eq!(
        app.status_notice().map(|n| (n.kind, n.text)),
        Some((
            StatusNoticeKind::Error,
            "Error: untargeted runner failure".to_string()
        ))
    );
    assert_eq!(
        app.thread_store
            .thread_statuses
            .get("a1")
            .map(String::as_str),
        Some("thinking")
    );
    assert_eq!(app.thread_store.active_transcript_md, "existing");

    let mut empty_app = App::default();
    empty_app.thread_store.active_thread_id.clear();
    assert!(empty_app.thread_store.active_thread_id.is_empty());
    apply_engine_event(
        &mut empty_app,
        TuiEngineEvent::Error {
            message: "empty active".to_string(),
        },
    );
    assert_eq!(
        empty_app.status_notice().map(|n| (n.kind, n.text)),
        Some((StatusNoticeKind::Error, "Error: empty active".to_string()))
    );
    assert!(!empty_app.thread_store.thread_statuses.contains_key(""));
    assert!(!empty_app.thread_store.thread_blocks.contains_key(""));

    apply_runner_error(&mut empty_app, None, "empty active runner".to_string());
    assert_eq!(
        empty_app.status_notice().map(|n| (n.kind, n.text)),
        Some((
            StatusNoticeKind::Error,
            "Error: empty active runner".to_string()
        ))
    );
    assert!(!empty_app.thread_store.thread_statuses.contains_key(""));
    assert!(!empty_app.thread_store.thread_blocks.contains_key(""));
}

#[test]
fn user_turn_started_enters_connecting_phase_without_waiting_flicker() {
    use crate::render::live_phase::{resolve_live_thread_phase, LiveThreadPhase};

    let mut app = setup_active_app();
    app.thread_store.thread_statuses.remove("a1");

    super::super::apply_user_turn_started(
        &mut app,
        "a1".to_string(),
        None,
        "u-main".to_string(),
        "hello".to_string(),
        0,
        false,
    );
    assert_eq!(
        app.thread_store
            .thread_statuses
            .get("a1")
            .map(String::as_str),
        Some("connecting")
    );
    assert!(matches!(
        resolve_live_thread_phase(&app, "a1"),
        LiveThreadPhase::Connecting { .. }
    ));

    let mut matched_app = setup_active_app();
    matched_app.thread_store.thread_statuses.remove("a2");
    matched_app
        .thread_store
        .thread_blocks
        .entry("a2".to_string())
        .or_default()
        .push_user_with_status("local msg", None, UserTurnStatus::Active);
    super::super::apply_user_turn_started(
        &mut matched_app,
        "a2".to_string(),
        None,
        "u-local".to_string(),
        "local msg".to_string(),
        0,
        true,
    );
    assert_eq!(
        matched_app
            .thread_store
            .thread_statuses
            .get("a2")
            .map(String::as_str),
        Some("connecting")
    );
    assert!(matches!(
        resolve_live_thread_phase(&matched_app, "a2"),
        LiveThreadPhase::Connecting { .. }
    ));
}

#[test]
fn thread_status_changed_connecting_and_waiting_seed_turn_started_ms() {
    let mut app = setup_active_app();
    app.thread_store.thread_turn_started_ms.remove("a1");
    app.thread_store.thread_turn_started_ms.remove("a2");

    apply_engine_event(
        &mut app,
        TuiEngineEvent::ThreadStatusChanged {
            thread_id: "a1".to_string(),
            status: "connecting".to_string(),
        },
    );
    let seeded_connecting = app
        .thread_store
        .thread_turn_started_ms
        .get("a1")
        .copied()
        .expect("connecting must seed thread_turn_started_ms");
    assert!(seeded_connecting > 0);

    apply_engine_event(
        &mut app,
        TuiEngineEvent::ThreadStatusChanged {
            thread_id: "a2".to_string(),
            status: "waiting".to_string(),
        },
    );
    let seeded_waiting = app
        .thread_store
        .thread_turn_started_ms
        .get("a2")
        .copied()
        .expect("waiting must seed thread_turn_started_ms");
    assert!(seeded_waiting > 0);

    app.thread_store
        .thread_turn_started_ms
        .insert("a1".to_string(), 42);
    apply_engine_event(
        &mut app,
        TuiEngineEvent::ThreadStatusChanged {
            thread_id: "a1".to_string(),
            status: "connecting".to_string(),
        },
    );
    assert_eq!(
        app.thread_store.thread_turn_started_ms.get("a1").copied(),
        Some(42)
    );
}

#[test]
fn empty_stream_chunk_preserves_thoughts_and_phase_across_all_stream_styles() {
    use crate::app::StreamStyle;

    for style in [
        StreamStyle::Instant,
        StreamStyle::Smooth,
        StreamStyle::Retro,
    ] {
        let mut app = setup_active_app();
        app.ui_prefs.stream_style = style;
        app.thread_store
            .thread_statuses
            .insert("a1".to_string(), "thinking".to_string());
        app.thread_store
            .thread_thoughts
            .insert("a1".to_string(), "reasoning".to_string());

        apply_engine_event(
            &mut app,
            TuiEngineEvent::StreamChunk {
                thread_id: "a1".to_string(),
                content: String::new(),
            },
        );

        assert_eq!(
            app.thread_store
                .thread_statuses
                .get("a1")
                .map(String::as_str),
            Some("thinking"),
            "style={style:?} must preserve thinking status"
        );
        assert_eq!(
            app.thread_store
                .thread_thoughts
                .get("a1")
                .map(String::as_str),
            Some("reasoning"),
            "style={style:?} must preserve thoughts"
        );
        assert!(
            !app.thread_store.streaming_assistant_threads.contains("a1"),
            "style={style:?} must not mark streaming assistant"
        );
        assert!(
            app.thread_store.active_transcript_md.is_empty(),
            "style={style:?} must not mutate transcript"
        );
        assert!(
            !app.thread_store.thread_blocks.contains_key("a1"),
            "style={style:?} must not create assistant block"
        );
    }

    let mut direct_app = setup_active_app();
    direct_app
        .thread_store
        .thread_statuses
        .insert("a1".to_string(), "thinking".to_string());
    direct_app
        .thread_store
        .thread_thoughts
        .insert("a1".to_string(), "still thinking".to_string());
    crate::app::apply_stream_chunk_immediate(&mut direct_app, "a1".to_string(), String::new());
    assert_eq!(
        direct_app
            .thread_store
            .thread_statuses
            .get("a1")
            .map(String::as_str),
        Some("thinking")
    );
    assert_eq!(
        direct_app
            .thread_store
            .thread_thoughts
            .get("a1")
            .map(String::as_str),
        Some("still thinking")
    );
    assert!(!direct_app
        .thread_store
        .streaming_assistant_threads
        .contains("a1"));
}
