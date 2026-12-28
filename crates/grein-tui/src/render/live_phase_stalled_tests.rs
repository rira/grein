use super::super::{
    resolve_live_thread_phase, resolve_live_thread_phase_at, LiveThreadPhase,
    DEFAULT_TURN_STALL_THRESHOLD_MS,
};
use super::seed_agent_app;
use crate::app::tower_rows::TowerPermissionMode;
use crate::app::{ActiveToolActivity, PendingPermission};
use crate::engine_port::{
    ExecutionSpan, PlanEntry, PlanEntryStatus, SubagentSnapshot, SubagentStatus, TuiEngineEvent,
};
use crate::runner::apply_engine_event;
use crate::theme::ThemePalette;
use grein_core::port::dto::{SpanKind, SpanPhase, EXECUTION_SPAN_SCHEMA_VERSION};

#[test]
fn stalled_threshold_and_warning_formatting() {
    let mut app = seed_agent_app("t-1");
    let start_ms = 1_000_000u64;
    app.thread_store
        .thread_statuses
        .insert("t-1".to_string(), "waiting".to_string());
    app.thread_store
        .thread_turn_started_ms
        .insert("t-1".to_string(), start_ms);
    app.thread_store
        .thread_last_acp_activity_ms
        .insert("t-1".to_string(), start_ms);

    assert_eq!(
        resolve_live_thread_phase_at(&app, "t-1", start_ms + DEFAULT_TURN_STALL_THRESHOLD_MS - 1),
        LiveThreadPhase::WaitingForModel { elapsed_s: 599 }
    );
    let stalled =
        resolve_live_thread_phase_at(&app, "t-1", start_ms + DEFAULT_TURN_STALL_THRESHOLD_MS);
    assert_eq!(stalled, LiveThreadPhase::Stalled { silent_s: 600 });
    assert_eq!(stalled.telemetry_label(), "⚠ stalled · silent 10m");
    assert_eq!(stalled.compact_label(), "⚠ stalled 10m");
    assert!(stalled.is_busy());
    assert_eq!(
        LiveThreadPhase::Stalled { silent_s: 13_109 }.telemetry_label(),
        "⚠ stalled · silent 3h 38m"
    );
    let theme = ThemePalette::default();
    assert_eq!(
        stalled.telemetry_text_and_style("⠋", &theme),
        (
            "⚠ stalled · silent 10m".to_string(),
            theme.warning,
            Some("⚠ stalled 10m".to_string())
        )
    );
}

#[test]
fn idle_error_permission_cancelling_and_running_tools_never_stall() {
    let mut app = seed_agent_app("t-1");
    let start_ms = 1_000_000u64;
    let late_ms = start_ms + 3_600_000;
    app.thread_store
        .thread_turn_started_ms
        .insert("t-1".to_string(), start_ms);
    app.thread_store
        .thread_last_acp_activity_ms
        .insert("t-1".to_string(), start_ms);

    app.thread_store
        .thread_statuses
        .insert("t-1".to_string(), "idle".to_string());
    assert_eq!(
        resolve_live_thread_phase_at(&app, "t-1", late_ms),
        LiveThreadPhase::Idle
    );

    app.thread_store
        .thread_statuses
        .insert("t-1".to_string(), "error".to_string());
    assert_eq!(
        resolve_live_thread_phase_at(&app, "t-1", late_ms),
        LiveThreadPhase::Error
    );

    app.thread_store
        .thread_statuses
        .insert("t-1".to_string(), "executing".to_string());
    app.thread_store.thread_active_tools.insert(
        "t-1".to_string(),
        vec![ActiveToolActivity {
            tool_call_id: Some("tc-1".to_string()),
            tool_name: "cargo build".to_string(),
            summary: None,
            started_at_ms: start_ms,
        }],
    );
    assert!(matches!(
        resolve_live_thread_phase_at(&app, "t-1", late_ms),
        LiveThreadPhase::RunningTools { primary_name, .. } if primary_name == "cargo build"
    ));
    app.thread_store.thread_active_tools.remove("t-1");

    app.thread_store
        .thread_statuses
        .insert("t-1".to_string(), "waiting".to_string());
    app.push_permission(PendingPermission::simple("p-stall", "Allow?"));
    if let Some(p) = app.modals.active_permission_mut() {
        p.thread_id = Some("t-1".to_string());
    }
    assert_eq!(
        resolve_live_thread_phase_at(&app, "t-1", late_ms),
        LiveThreadPhase::PermissionRequired { tool_name: None }
    );

    app.thread_store
        .cancelling_threads
        .insert("t-1".to_string(), "stop".to_string());
    assert_eq!(
        resolve_live_thread_phase_at(&app, "t-1", late_ms),
        LiveThreadPhase::Cancelling
    );
}

#[test]
fn all_progress_events_advance_activity_and_clear_stalled_while_staying_busy() {
    let mut app = seed_agent_app("t-1");
    let events = vec![
        TuiEngineEvent::UserTurnStarted {
            thread_id: "t-1".into(),
            queue_id: None,
            user_node_id: "u-1".into(),
            content: "go".into(),
            attachment_count: 0,
        },
        TuiEngineEvent::StreamChunk {
            thread_id: "t-1".into(),
            content: "hi".into(),
        },
        TuiEngineEvent::ThoughtChunk {
            thread_id: "t-1".into(),
            content: "hmm".into(),
        },
        TuiEngineEvent::ToolInvoked {
            thread_id: "t-1".into(),
            tool_name: "bash".into(),
            tool_call_id: Some("tc-1".into()),
            summary: None,
            started_at_ms: None,
        },
        TuiEngineEvent::ToolProgress {
            thread_id: "t-1".into(),
            tool_call_id: Some("tc-1".into()),
            tool_name: "bash".into(),
            status: None,
            summary: None,
            output: None,
            updated_at_ms: None,
        },
        TuiEngineEvent::ToolResult {
            thread_id: "t-1".into(),
            tool_name: "bash".into(),
            output: "ok".into(),
            tool_call_id: Some("tc-1".into()),
            is_error: false,
            completed_at_ms: None,
        },
        TuiEngineEvent::ToolActivityUpdated {
            thread_id: "t-1".into(),
            tool_name: Some("bash".into()),
        },
        TuiEngineEvent::PlanUpdated {
            thread_id: "t-1".into(),
            entries: vec![PlanEntry {
                content: "x".into(),
                status: PlanEntryStatus::Pending,
                priority: None,
            }],
        },
        TuiEngineEvent::PermissionRequested {
            request_id: "p-ev".into(),
            description: "allow?".into(),
            thread_id: Some("t-1".into()),
            tool_name: Some("bash".into()),
            options: Vec::new(),
        },
        TuiEngineEvent::ThreadStatusChanged {
            thread_id: "t-1".into(),
            status: "waiting".into(),
        },
    ];
    for ev in events {
        app.purge_permissions_for_thread("t-1");
        app.thread_store.thread_active_tools.remove("t-1");
        app.thread_store.thread_active_tool.remove("t-1");
        app.thread_store.thread_thoughts.remove("t-1");
        app.thread_store
            .thread_last_acp_activity_ms
            .insert("t-1".into(), 1);
        app.thread_store
            .thread_turn_started_ms
            .insert("t-1".into(), 1);
        app.thread_store
            .thread_statuses
            .insert("t-1".into(), "waiting".into());
        assert!(matches!(
            resolve_live_thread_phase(&app, "t-1"),
            LiveThreadPhase::Stalled { .. }
        ));
        apply_engine_event(&mut app, ev);
        let refreshed = app
            .thread_store
            .thread_last_acp_activity_ms
            .get("t-1")
            .copied()
            .unwrap_or(0);
        assert!(refreshed > 1);
        let phase = resolve_live_thread_phase(&app, "t-1");
        assert!(
            phase.is_busy() && !matches!(phase, LiveThreadPhase::Stalled { .. }),
            "expected busy non-stalled phase, got {phase:?}"
        );
    }

    let poller_events = vec![
        TuiEngineEvent::SubagentUpdated {
            thread_id: "t-1".into(),
            subagent: SubagentSnapshot {
                id: "s1".into(),
                role: "R".into(),
                agent_type: "research".into(),
                model: None,
                activity: None,
                status: SubagentStatus::Running,
                started_at_ms: 1,
                completed_at_ms: None,
            },
        },
        TuiEngineEvent::SubagentTranscriptUpdated {
            thread_id: "t-1".into(),
            subagent_id: "s1".into(),
            seq: 1,
            entries: Vec::new(),
            replace: false,
            has_rich_log: false,
        },
        TuiEngineEvent::ExecutionSpanUpdated {
            thread_id: "t-1".into(),
            span: Box::new(ExecutionSpan {
                schema_version: EXECUTION_SPAN_SCHEMA_VERSION.to_string(),
                trace_id: "tr-1".to_string(),
                span_id: "sp-1".to_string(),
                parent_span_id: None,
                thread_id: "t-1".to_string(),
                kind: SpanKind::Turn,
                name: "turn".to_string(),
                phase: SpanPhase::Running,
                started_at_ms: 1,
                ended_at_ms: None,
                input_tokens: None,
                output_tokens: None,
                summary: None,
                detail: None,
                file_paths: Vec::new(),
                exit_code: None,
                error: None,
            }),
        },
    ];
    for ev in poller_events {
        app.purge_permissions_for_thread("t-1");
        app.thread_store.thread_active_tools.remove("t-1");
        app.thread_store.thread_active_tool.remove("t-1");
        app.thread_store.thread_thoughts.remove("t-1");
        app.thread_store
            .thread_last_acp_activity_ms
            .insert("t-1".into(), 1);
        app.thread_store
            .thread_turn_started_ms
            .insert("t-1".into(), 1);
        app.thread_store
            .thread_statuses
            .insert("t-1".into(), "waiting".into());
        assert!(matches!(
            resolve_live_thread_phase(&app, "t-1"),
            LiveThreadPhase::Stalled { .. }
        ));
        apply_engine_event(&mut app, ev);
        assert_eq!(
            app.thread_store
                .thread_last_acp_activity_ms
                .get("t-1")
                .copied(),
            Some(1)
        );
        assert!(matches!(
            resolve_live_thread_phase(&app, "t-1"),
            LiveThreadPhase::Stalled { .. }
        ));
    }
}

#[test]
fn permission_resolution_resets_acp_activity_for_active_and_tower_paths() {
    let mut app = seed_agent_app("t-1");
    let now_ms = crate::status::now_epoch_ms();
    let old_ms = now_ms.saturating_sub(DEFAULT_TURN_STALL_THRESHOLD_MS + 60_000);
    app.thread_store
        .thread_statuses
        .insert("t-1".into(), "waiting".into());
    app.thread_store
        .thread_turn_started_ms
        .insert("t-1".into(), old_ms);
    app.thread_store
        .thread_last_acp_activity_ms
        .insert("t-1".into(), old_ms);
    let mut perm = PendingPermission::simple("p-old", "Run?");
    perm.thread_id = Some("t-1".into());
    app.push_permission(perm);
    app.resolve_active_permission(true);
    let refreshed = app
        .thread_store
        .thread_last_acp_activity_ms
        .get("t-1")
        .copied()
        .unwrap_or(0);
    assert!(refreshed > old_ms);
    assert!(resolve_live_thread_phase(&app, "t-1").is_busy());
    assert!(!matches!(
        resolve_live_thread_phase(&app, "t-1"),
        LiveThreadPhase::Stalled { .. }
    ));

    app.thread_store
        .thread_last_acp_activity_ms
        .insert("t-1".into(), old_ms);
    let mut perm2 = PendingPermission::simple("p-tower", "Run?");
    perm2.thread_id = Some("t-1".into());
    app.push_permission(perm2);
    assert!(app.resolve_permission_by_request_id("p-tower", TowerPermissionMode::AllowOnce));
    let refreshed_tower = app
        .thread_store
        .thread_last_acp_activity_ms
        .get("t-1")
        .copied()
        .unwrap_or(0);
    assert!(refreshed_tower > old_ms);
    let tower_phase = resolve_live_thread_phase(&app, "t-1");
    assert!(tower_phase.is_busy() && !matches!(tower_phase, LiveThreadPhase::Stalled { .. }));

    app.thread_store
        .thread_last_acp_activity_ms
        .insert("t-1".into(), old_ms);
    let mut perm3 = PendingPermission::simple("p-tower-deny", "Run?");
    perm3.thread_id = Some("t-1".into());
    app.push_permission(perm3);
    assert!(app.resolve_permission_by_request_id("p-tower-deny", TowerPermissionMode::Deny));
    let refreshed_deny = app
        .thread_store
        .thread_last_acp_activity_ms
        .get("t-1")
        .copied()
        .unwrap_or(0);
    assert!(refreshed_deny > old_ms);
    let deny_phase = resolve_live_thread_phase(&app, "t-1");
    assert!(deny_phase.is_busy() && !matches!(deny_phase, LiveThreadPhase::Stalled { .. }));
}

#[test]
fn plan_strip_height_reserves_header_row_for_stalled_turn_with_plan() {
    let mut app = seed_agent_app("t-1");
    let old_ms =
        crate::status::now_epoch_ms().saturating_sub(DEFAULT_TURN_STALL_THRESHOLD_MS + 60_000);
    app.thread_store
        .thread_statuses
        .insert("t-1".into(), "waiting".into());
    app.thread_store
        .thread_turn_started_ms
        .insert("t-1".into(), old_ms);
    app.thread_store
        .thread_last_acp_activity_ms
        .insert("t-1".into(), old_ms);
    app.thread_store.thread_plans.insert(
        "t-1".into(),
        vec![PlanEntry {
            content: "Step 1".into(),
            status: PlanEntryStatus::InProgress,
            priority: None,
        }],
    );
    app.thread_store
        .thread_plan_collapsed
        .insert("t-1".into(), true);
    assert_eq!(crate::render::checklist::plan_strip_height(&app, false), 2);
}

#[test]
fn permissions_cleared_is_not_activity_and_purges_only_target_thread_without_clearing_stalled() {
    let mut app = seed_agent_app("t-1");
    let old_ms =
        crate::status::now_epoch_ms().saturating_sub(DEFAULT_TURN_STALL_THRESHOLD_MS + 60_000);
    app.thread_store
        .thread_statuses
        .insert("t-1".into(), "waiting".into());
    app.thread_store
        .thread_turn_started_ms
        .insert("t-1".into(), old_ms);
    app.thread_store
        .thread_last_acp_activity_ms
        .insert("t-1".into(), old_ms);
    let mut p1 = PendingPermission::simple("p-1", "allow t1?");
    p1.thread_id = Some("t-1".into());
    let mut p2 = PendingPermission::simple("p-2", "allow t2?");
    p2.thread_id = Some("t-2".into());
    app.push_permission(p1);
    app.push_permission(p2);

    let ev = TuiEngineEvent::PermissionsCleared {
        thread_id: "t-1".into(),
    };
    assert_eq!(ev.activity_thread_id(), None);
    apply_engine_event(&mut app, ev);

    assert!(!app
        .modals
        .all_pending_permissions()
        .iter()
        .any(|(p, _)| p.thread_id.as_deref() == Some("t-1")));
    assert_eq!(
        app.modals
            .all_pending_permissions()
            .iter()
            .filter(|(p, _)| p.thread_id.as_deref() == Some("t-2"))
            .count(),
        1
    );
    assert_eq!(
        app.thread_store
            .thread_last_acp_activity_ms
            .get("t-1")
            .copied(),
        Some(old_ms)
    );
    assert!(matches!(
        resolve_live_thread_phase(&app, "t-1"),
        LiveThreadPhase::Stalled { .. }
    ));
}
