use super::super::{
    resolve_live_thread_phase, resolve_live_thread_phase_at, LiveThreadPhase,
    DEFAULT_TURN_STALL_THRESHOLD_MS,
};
use super::seed_agent_app;
use crate::app::PendingPermission;
use crate::engine_port::{
    PlanEntry, PlanEntryStatus, SubagentSnapshot, SubagentStatus, TuiEngineEvent,
};
use crate::runner::apply_engine_event;
use crate::theme::ThemePalette;

#[test]
fn stalled_threshold_formatting_priority_and_event_recovery() {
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

    let late_ms = start_ms + 3_600_000;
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
    app.thread_store.cancelling_threads.remove("t-1");
    app.purge_permissions_for_thread("t-1");

    let events = vec![
        TuiEngineEvent::StreamChunk {
            thread_id: "t-1".into(),
            content: "hi".into(),
        },
        TuiEngineEvent::ThoughtChunk {
            thread_id: "t-1".into(),
            content: "hmm".into(),
        },
        TuiEngineEvent::ToolProgress {
            thread_id: "t-1".into(),
            tool_call_id: None,
            tool_name: "bash".into(),
            status: None,
            summary: None,
            output: None,
            updated_at_ms: None,
        },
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
        TuiEngineEvent::PlanUpdated {
            thread_id: "t-1".into(),
            entries: vec![PlanEntry {
                content: "x".into(),
                status: PlanEntryStatus::Pending,
                priority: None,
            }],
        },
        TuiEngineEvent::ThreadStatusChanged {
            thread_id: "t-1".into(),
            status: "waiting".into(),
        },
    ];
    for ev in events {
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
        assert!(!matches!(
            resolve_live_thread_phase(&app, "t-1"),
            LiveThreadPhase::Stalled { .. }
        ));
    }
}

#[test]
fn permission_approval_resets_acp_activity_and_prevents_stalled_flash() {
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
    assert!(!matches!(
        resolve_live_thread_phase(&app, "t-1"),
        LiveThreadPhase::Stalled { .. }
    ));
}
