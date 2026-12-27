use grein_core::ThreadKind;

use crate::app::{ActiveToolActivity, App, PendingPermission, ThreadItem};
use crate::engine_port::{
    PlanEntry, PlanEntryStatus, SubagentSnapshot, SubagentStatus, ThreadMeta,
};
use crate::theme::ThemePalette;

use super::{
    plan_progress_label, resolve_live_thread_phase, resolve_live_thread_phase_at, LiveThreadPhase,
};

fn seed_agent_app(thread_id: &str) -> App {
    let mut app = App::new();
    app.thread_store.active_thread_id = thread_id.to_string();
    app.thread_store.threads = vec![ThreadItem {
        id: thread_id.to_string(),
        title: "Agent".to_string(),
        custom_name: None,
        anchors: Vec::new(),
    }];
    app.thread_store.thread_meta.insert(
        thread_id.to_string(),
        ThreadMeta {
            thread_id: thread_id.to_string(),
            kind: ThreadKind::Agent,
            ..ThreadMeta::default()
        },
    );
    app
}

fn push_tool(
    app: &mut App,
    thread_id: &str,
    name: &str,
    summary: Option<&str>,
    started_at_ms: u64,
) {
    app.thread_store
        .thread_active_tools
        .entry(thread_id.to_string())
        .or_default()
        .push(ActiveToolActivity {
            tool_call_id: Some(format!("call-{name}")),
            tool_name: name.to_string(),
            summary: summary.map(str::to_string),
            started_at_ms,
        });
}

fn push_running_subagent(
    app: &mut App,
    thread_id: &str,
    id: &str,
    activity: Option<&str>,
    started_at_ms: u64,
    status: SubagentStatus,
) {
    app.thread_store
        .thread_subagents
        .entry(thread_id.to_string())
        .or_default()
        .push(SubagentSnapshot {
            id: id.to_string(),
            role: "Worker".to_string(),
            agent_type: "research".to_string(),
            model: None,
            activity: activity.map(str::to_string),
            status,
            started_at_ms,
            completed_at_ms: None,
        });
}

#[test]
fn resolves_idle_and_error_when_no_busy_signals() {
    let mut app = seed_agent_app("t-1");
    assert_eq!(
        resolve_live_thread_phase(&app, "t-1"),
        LiveThreadPhase::Idle
    );
    assert!(!LiveThreadPhase::Idle.is_busy());

    app.thread_store
        .thread_statuses
        .insert("t-1".to_string(), "error".to_string());
    assert_eq!(
        resolve_live_thread_phase(&app, "t-1"),
        LiveThreadPhase::Error
    );
    assert!(!LiveThreadPhase::Error.is_busy());
}

#[test]
fn strict_priority_order_cancelling_beats_permission_beats_tools_beats_thought_beats_subagents_beats_responding_beats_connecting_beats_waiting(
) {
    let mut app = seed_agent_app("t-1");
    let now_ms = 20_000;
    app.thread_store
        .thread_turn_started_ms
        .insert("t-1".to_string(), 15_000);

    // 8. WaitingForModel ("waiting" / "streaming" / "executing" with no active tools)
    app.thread_store
        .thread_statuses
        .insert("t-1".to_string(), "streaming".to_string());
    assert_eq!(
        resolve_live_thread_phase_at(&app, "t-1", now_ms),
        LiveThreadPhase::WaitingForModel { elapsed_s: 5 }
    );
    app.thread_store
        .thread_statuses
        .insert("t-1".to_string(), "waiting".to_string());
    assert_eq!(
        resolve_live_thread_phase_at(&app, "t-1", now_ms),
        LiveThreadPhase::WaitingForModel { elapsed_s: 5 }
    );

    // 7. Connecting beats WaitingForModel
    app.thread_store
        .thread_statuses
        .insert("t-1".to_string(), "connecting".to_string());
    assert_eq!(
        resolve_live_thread_phase_at(&app, "t-1", now_ms),
        LiveThreadPhase::Connecting { elapsed_s: 5 }
    );

    // 6. Responding beats Connecting / WaitingForModel
    app.thread_store
        .streaming_assistant_threads
        .insert("t-1".to_string());
    assert_eq!(
        resolve_live_thread_phase_at(&app, "t-1", now_ms),
        LiveThreadPhase::Responding { elapsed_s: 5 }
    );

    // 5. RunningSubagents beats Responding
    push_running_subagent(
        &mut app,
        "t-1",
        "sa-done",
        Some("finished"),
        10_000,
        SubagentStatus::Completed,
    );
    // Completed subagent does not trigger RunningSubagents
    assert_eq!(
        resolve_live_thread_phase_at(&app, "t-1", now_ms),
        LiveThreadPhase::Responding { elapsed_s: 5 }
    );
    push_running_subagent(
        &mut app,
        "t-1",
        "sa-1",
        Some("Auditing crates"),
        8_000,
        SubagentStatus::Running,
    );
    push_running_subagent(
        &mut app,
        "t-1",
        "sa-2",
        None,
        12_000,
        SubagentStatus::Running,
    );
    assert_eq!(
        resolve_live_thread_phase_at(&app, "t-1", now_ms),
        LiveThreadPhase::RunningSubagents {
            count: 2,
            primary_activity: Some("Auditing crates".to_string()),
            elapsed_s: 12,
        }
    );

    // 4. Thinking beats RunningSubagents
    app.thread_store
        .thread_thoughts
        .insert("t-1".to_string(), "Checking lock contention".to_string());
    assert_eq!(
        resolve_live_thread_phase_at(&app, "t-1", now_ms),
        LiveThreadPhase::Thinking {
            snippet: Some("Checking lock contention".to_string()),
            elapsed_s: 5,
        }
    );

    // 3. RunningTools beats Thinking
    push_tool(&mut app, "t-1", "read_file", Some("src/lib.rs"), 17_000);
    push_tool(&mut app, "t-1", "Bash", Some("cargo test"), 18_000);
    assert_eq!(
        resolve_live_thread_phase_at(&app, "t-1", now_ms),
        LiveThreadPhase::RunningTools {
            primary_name: "Bash".to_string(),
            summary: Some("cargo test".to_string()),
            extra_count: 1,
            live_status: None,
            elapsed_s: 2,
        }
    );

    // 2. PermissionRequired MUST beat RunningTools!
    app.push_permission(PendingPermission {
        request_id: "perm-1".to_string(),
        description: "Allow Bash?".to_string(),
        thread_id: Some("t-1".to_string()),
        tool_name: Some("Bash".to_string()),
        options: Vec::new(),
        selected_idx: 0,
    });
    assert_eq!(
        resolve_live_thread_phase_at(&app, "t-1", now_ms),
        LiveThreadPhase::PermissionRequired {
            tool_name: Some("Bash".to_string()),
        }
    );

    // 1. Cancelling beats PermissionRequired!
    app.thread_store
        .cancelling_threads
        .insert("t-1".to_string(), "user cancelled".to_string());
    assert_eq!(
        resolve_live_thread_phase_at(&app, "t-1", now_ms),
        LiveThreadPhase::Cancelling
    );
}

#[test]
fn resolves_cancelling_and_permission_from_thread_statuses_and_fallback_active_tool() {
    let mut app = seed_agent_app("t-1");
    app.thread_store
        .thread_turn_started_ms
        .insert("t-1".to_string(), 10_000);

    // Fallback single thread_active_tool
    app.thread_store
        .thread_active_tool
        .insert("t-1".to_string(), Some("grep_search".to_string()));
    assert_eq!(
        resolve_live_thread_phase_at(&app, "t-1", 14_000),
        LiveThreadPhase::RunningTools {
            primary_name: "grep_search".to_string(),
            summary: None,
            extra_count: 0,
            live_status: None,
            elapsed_s: 4,
        }
    );

    // Status "permission_required"
    app.thread_store
        .thread_statuses
        .insert("t-1".to_string(), "permission_required".to_string());
    assert_eq!(
        resolve_live_thread_phase_at(&app, "t-1", 14_000),
        LiveThreadPhase::PermissionRequired { tool_name: None }
    );

    // Status "cancelling"
    app.thread_store
        .thread_statuses
        .insert("t-1".to_string(), "cancelling".to_string());
    assert_eq!(
        resolve_live_thread_phase_at(&app, "t-1", 14_000),
        LiveThreadPhase::Cancelling
    );
}

#[test]
fn extracts_live_status_from_matching_tool_call_block() {
    let mut app = seed_agent_app("t-1");
    app.thread_store
        .thread_blocks
        .entry("t-1".to_string())
        .or_default()
        .start_tool_call(
            Some("call-bash".to_string()),
            "Bash".to_string(),
            None,
            Some(10_000),
        );
    app.thread_store
        .thread_blocks
        .get_mut("t-1")
        .unwrap()
        .update_tool_call(
            Some("call-bash"),
            "Bash",
            Some("running step 2"),
            None,
            None,
        );
    app.thread_store
        .thread_active_tools
        .entry("t-1".to_string())
        .or_default()
        .push(ActiveToolActivity {
            tool_call_id: Some("call-bash".to_string()),
            tool_name: "Bash".to_string(),
            summary: None,
            started_at_ms: 10_000,
        });

    assert_eq!(
        resolve_live_thread_phase_at(&app, "t-1", 13_000),
        LiveThreadPhase::RunningTools {
            primary_name: "Bash".to_string(),
            summary: None,
            extra_count: 0,
            live_status: Some("running step 2".to_string()),
            elapsed_s: 3,
        }
    );
}

#[test]
fn formatting_helpers_produce_expected_labels_compact_fallbacks_and_glyphs() {
    let theme = ThemePalette::default();

    assert_eq!(LiveThreadPhase::Cancelling.telemetry_label(), "cancelling");
    assert_eq!(LiveThreadPhase::Cancelling.compact_label(), "cancel");
    assert_eq!(
        LiveThreadPhase::Cancelling.glyph_and_color(&theme, true),
        Some(("⊘", theme.warning))
    );

    let perm_named = LiveThreadPhase::PermissionRequired {
        tool_name: Some("Bash".to_string()),
    };
    assert_eq!(perm_named.telemetry_label(), "⚠ approve: Bash");
    assert_eq!(perm_named.compact_label(), "⚠ permission");
    assert_eq!(
        perm_named.glyph_and_color(&theme, true),
        Some(("⚠", theme.warning))
    );

    let perm_plain = LiveThreadPhase::PermissionRequired { tool_name: None };
    assert_eq!(perm_plain.telemetry_label(), "⚠ permission");

    let tools = LiveThreadPhase::RunningTools {
        primary_name: "read_file".to_string(),
        summary: Some("src/main.rs".to_string()),
        extra_count: 2,
        live_status: None,
        elapsed_s: 7,
    };
    assert_eq!(
        tools.telemetry_label(),
        "tool: read_file (src/main.rs) (+2) · 7s"
    );
    assert_eq!(tools.compact_label(), "tool (+2)");
    assert_eq!(
        tools.glyph_and_color(&theme, false),
        Some(("⚙", theme.accent))
    );

    let thinking = LiveThreadPhase::Thinking {
        snippet: Some("evaluating types".to_string()),
        elapsed_s: 4,
    };
    assert_eq!(
        thinking.telemetry_label(),
        "thinking: evaluating types · 4s"
    );
    assert_eq!(thinking.compact_label(), "thinking");

    let sub = LiveThreadPhase::RunningSubagents {
        count: 2,
        primary_activity: Some("Auditing...".to_string()),
        elapsed_s: 12,
    };
    assert_eq!(sub.telemetry_label(), "2 subagents · Auditing... · 12s");
    assert_eq!(sub.compact_label(), "2 sub");

    let resp = LiveThreadPhase::Responding { elapsed_s: 3 };
    assert_eq!(resp.telemetry_label(), "responding · 3s");
    assert_eq!(resp.compact_label(), "responding");

    let conn = LiveThreadPhase::Connecting { elapsed_s: 1 };
    assert_eq!(conn.telemetry_label(), "connecting · 1s");

    let wait = LiveThreadPhase::WaitingForModel { elapsed_s: 9 };
    assert_eq!(wait.telemetry_label(), "waiting · 9s");

    assert_eq!(LiveThreadPhase::Error.telemetry_label(), "✗ error");
    assert_eq!(
        LiveThreadPhase::Error.glyph_and_color(&theme, false),
        Some(("✗", theme.error))
    );

    assert_eq!(LiveThreadPhase::Idle.telemetry_label(), "✓ idle");
    assert_eq!(
        LiveThreadPhase::Idle.glyph_and_color(&theme, true),
        Some(("ᛉ", theme.success))
    );
    assert_eq!(LiveThreadPhase::Idle.glyph_and_color(&theme, false), None);
}

#[test]
fn plan_progress_label_tracks_completed_total_and_in_progress_step() {
    let mut app = seed_agent_app("t-1");
    assert!(plan_progress_label(&app, "t-1").is_none());

    app.thread_store.thread_plans.insert(
        "t-1".to_string(),
        vec![
            PlanEntry {
                content: "Inspect code".to_string(),
                status: PlanEntryStatus::Completed,
                priority: None,
            },
            PlanEntry {
                content: "Wire resolver".to_string(),
                status: PlanEntryStatus::InProgress,
                priority: None,
            },
            PlanEntry {
                content: "Run tests".to_string(),
                status: PlanEntryStatus::Pending,
                priority: None,
            },
        ],
    );
    let (full, compact, active) = plan_progress_label(&app, "t-1").unwrap();
    assert_eq!(full, "plan 1/3: Wire resolver");
    assert_eq!(compact, "1/3");
    assert!(active);

    app.thread_store.thread_plans.insert(
        "t-1".to_string(),
        vec![PlanEntry {
            content: "All done".to_string(),
            status: PlanEntryStatus::Completed,
            priority: None,
        }],
    );
    let (done_full, done_compact, done_active) = plan_progress_label(&app, "t-1").unwrap();
    assert_eq!(done_full, "plan 1/1");
    assert_eq!(done_compact, "1/1");
    assert!(!done_active);
}

fn buffer_text(terminal: &ratatui::Terminal<ratatui::backend::TestBackend>) -> String {
    let buf = terminal.backend().buffer();
    let mut out = String::new();
    for y in 0..buf.area.height {
        for x in 0..buf.area.width {
            out.push_str(buf[(x, y)].symbol());
        }
        out.push('\n');
    }
    out
}

#[test]
fn telemetry_footer_renders_tool_summary_extra_plan_progress_and_permission_priority() {
    let mut app = seed_agent_app("t-1");
    let now_ms = crate::status::now_epoch_ms();
    push_tool(
        &mut app,
        "t-1",
        "read_file",
        Some("src/lib.rs"),
        now_ms.saturating_sub(2_000),
    );
    push_tool(
        &mut app,
        "t-1",
        "Bash",
        Some("cargo test"),
        now_ms.saturating_sub(1_000),
    );
    app.thread_store.thread_plans.insert(
        "t-1".to_string(),
        vec![
            PlanEntry {
                content: "Step 1".to_string(),
                status: PlanEntryStatus::Completed,
                priority: None,
            },
            PlanEntry {
                content: "Run checks".to_string(),
                status: PlanEntryStatus::InProgress,
                priority: None,
            },
        ],
    );

    let theme = app.ui_prefs.theme_palette.clone();
    let wide = super::super::pane_telemetry::format_agent_footer_line(&app, "t-1", 120, &theme)
        .expect("wide footer");
    let wide_txt: String = wide.spans.iter().map(|s| s.content.as_ref()).collect();
    assert!(
        wide_txt.contains("tool: Bash (cargo test) (+1)"),
        "{wide_txt}"
    );
    assert!(wide_txt.contains("plan 1/2: Run checks"), "{wide_txt}");

    let narrow = super::super::pane_telemetry::format_agent_footer_line(&app, "t-1", 22, &theme)
        .expect("narrow footer");
    let narrow_txt: String = narrow.spans.iter().map(|s| s.content.as_ref()).collect();
    assert!(narrow_txt.contains("tool (+1)"), "{narrow_txt}");

    // PermissionRequired beats RunningTools
    app.push_permission(PendingPermission {
        request_id: "p-1".to_string(),
        description: "Allow Bash?".to_string(),
        thread_id: Some("t-1".to_string()),
        tool_name: Some("Bash".to_string()),
        options: Vec::new(),
        selected_idx: 0,
    });
    let perm = super::super::pane_telemetry::format_agent_footer_line(&app, "t-1", 120, &theme)
        .expect("perm footer");
    let perm_txt: String = perm.spans.iter().map(|s| s.content.as_ref()).collect();
    assert!(perm_txt.contains("⚠ approve: Bash"), "{perm_txt}");
}

#[test]
fn checklist_renders_compact_live_phase_strip_for_all_busy_states_without_plan_or_tools() {
    use ratatui::backend::TestBackend;
    use ratatui::layout::Rect;
    use ratatui::Terminal;

    let mut app = seed_agent_app("t-1");
    let now_ms = crate::status::now_epoch_ms();
    app.thread_store
        .thread_turn_started_ms
        .insert("t-1".to_string(), now_ms.saturating_sub(4_000));

    let render_strip = |app: &App| -> String {
        let mut term = Terminal::new(TestBackend::new(80, 1)).unwrap();
        term.draw(|f| super::super::checklist::render_plan_strip(f, Rect::new(0, 0, 80, 1), app))
            .unwrap();
        buffer_text(&term)
    };

    // Connecting
    app.thread_store
        .thread_statuses
        .insert("t-1".to_string(), "connecting".to_string());
    assert_eq!(super::super::checklist::plan_strip_height(&app, false), 1);
    let conn = render_strip(&app);
    assert!(conn.contains("Connecting · "), "{conn}");

    // WaitingForModel
    app.thread_store
        .thread_statuses
        .insert("t-1".to_string(), "waiting".to_string());
    assert_eq!(super::super::checklist::plan_strip_height(&app, false), 1);
    let wait = render_strip(&app);
    assert!(wait.contains("Waiting for model · "), "{wait}");

    // Responding
    app.thread_store
        .streaming_assistant_threads
        .insert("t-1".to_string());
    let resp = render_strip(&app);
    assert!(resp.contains("Responding · "), "{resp}");

    // RunningSubagents
    push_running_subagent(
        &mut app,
        "t-1",
        "sa-1",
        Some("Auditing..."),
        now_ms.saturating_sub(12_000),
        SubagentStatus::Running,
    );
    push_running_subagent(
        &mut app,
        "t-1",
        "sa-2",
        None,
        now_ms.saturating_sub(10_000),
        SubagentStatus::Running,
    );
    let sub = render_strip(&app);
    assert!(sub.contains("◈ 2 subagents · Auditing..."), "{sub}");

    // PermissionRequired
    app.push_permission(PendingPermission {
        request_id: "perm-strip".to_string(),
        description: "Allow Bash?".to_string(),
        thread_id: Some("t-1".to_string()),
        tool_name: Some("Bash".to_string()),
        options: Vec::new(),
        selected_idx: 0,
    });
    let perm = render_strip(&app);
    assert!(perm.contains("⚠ Permission required: Bash"), "{perm}");

    // Cancelling
    app.thread_store
        .cancelling_threads
        .insert("t-1".to_string(), "cancel".to_string());
    let cancel = render_strip(&app);
    assert!(cancel.contains("⊘ Cancelling…"), "{cancel}");
}

#[test]
fn sidebar_group_pane_header_and_quick_switcher_use_distinct_phase_glyphs_and_labels() {
    use ratatui::backend::TestBackend;
    use ratatui::layout::Rect;
    use ratatui::widgets::Borders;
    use ratatui::Terminal;

    let mut app = App::new();
    app.thread_store.active_thread_id = "a-tool".to_string();
    app.thread_store.threads = vec![
        ThreadItem {
            id: "g1".to_string(),
            title: "Backend".to_string(),
            custom_name: None,
            anchors: Vec::new(),
        },
        ThreadItem {
            id: "a-tool".to_string(),
            title: "Tools".to_string(),
            custom_name: None,
            anchors: Vec::new(),
        },
        ThreadItem {
            id: "a-perm".to_string(),
            title: "Approval".to_string(),
            custom_name: None,
            anchors: Vec::new(),
        },
        ThreadItem {
            id: "a-cancel".to_string(),
            title: "Cancel".to_string(),
            custom_name: None,
            anchors: Vec::new(),
        },
        ThreadItem {
            id: "a-err".to_string(),
            title: "Broken".to_string(),
            custom_name: None,
            anchors: Vec::new(),
        },
    ];
    for (id, parent, kind) in [
        ("g1", None, ThreadKind::Group),
        ("a-tool", Some("g1"), ThreadKind::Agent),
        ("a-perm", Some("g1"), ThreadKind::Agent),
        ("a-cancel", Some("g1"), ThreadKind::Agent),
        ("a-err", Some("g1"), ThreadKind::Agent),
    ] {
        app.thread_store.thread_meta.insert(
            id.to_string(),
            ThreadMeta {
                thread_id: id.to_string(),
                parent_thread_id: parent.map(str::to_string),
                kind,
                ..ThreadMeta::default()
            },
        );
    }
    push_tool(&mut app, "a-tool", "read_file", Some("lib.rs"), 0);
    app.push_permission(PendingPermission {
        request_id: "perm-a".to_string(),
        description: "Allow Bash?".to_string(),
        thread_id: Some("a-perm".to_string()),
        tool_name: Some("Bash".to_string()),
        options: Vec::new(),
        selected_idx: 0,
    });
    app.thread_store
        .cancelling_threads
        .insert("a-cancel".to_string(), "abort".to_string());
    app.thread_store
        .thread_statuses
        .insert("a-err".to_string(), "error".to_string());
    crate::runner::rebuild_tree_nodes(&mut app);

    // 1. Sidebar glyphs + subtle phase cue
    let mut sb_term = Terminal::new(TestBackend::new(42, 10)).unwrap();
    sb_term
        .draw(|f| super::super::sidebar::render_tree_view(f, Rect::new(0, 0, 42, 10), &app))
        .unwrap();
    let sb = buffer_text(&sb_term);
    assert!(sb.contains("⚙ Tools · read_file"), "{sb}");
    assert!(
        sb.contains("⚠ Approval") && sb.contains("· approve"),
        "{sb}"
    );
    assert!(sb.contains("⊘ Cancel · cancel"), "{sb}");
    assert!(sb.contains("✗ Broken"), "{sb}");

    // 2. Group Overview status column & header badge
    let theme = app.ui_prefs.theme_palette.clone();
    let mut gp_term = Terminal::new(TestBackend::new(80, 16)).unwrap();
    gp_term
        .draw(|f| {
            super::super::group_pane::render_group_pane(
                f,
                Rect::new(0, 0, 80, 16),
                &app,
                &theme,
                super::super::group_pane::GroupPaneOptions {
                    group_id: "g1",
                    is_preview: false,
                    focused: true,
                    borders: Borders::ALL,
                    slot_badge: None,
                    home_dir: None,
                },
            );
        })
        .unwrap();
    let gp = buffer_text(&gp_term);
    assert!(gp.contains("⚠ 2 attention"), "{gp}");
    assert!(
        gp.contains("Tools") && gp.contains("tool: read_file"),
        "{gp}"
    );
    assert!(
        gp.contains("Approval") && gp.contains("⚠ approve: Bash"),
        "{gp}"
    );
    assert!(gp.contains("Cancel") && gp.contains("cancelling"), "{gp}");
    assert!(gp.contains("Broken") && gp.contains("✗ error"), "{gp}");

    // 3. Agent pane header badge
    let header_line = super::super::group_pane::format_agent_pane_title_with_badge(
        &app, &theme, "a-tool", false, false, None, None, None,
    );
    let header_txt: String = header_line
        .spans
        .iter()
        .map(|s| s.content.as_ref())
        .collect();
    assert!(header_txt.contains("⚙ read_file"), "{header_txt}");

    // 4. Quick Switcher distinct phase badges
    app.open_quick_switcher();
    let modal = app.quick_switcher().expect("quick switcher").clone();
    let mut qs_term = Terminal::new(TestBackend::new(90, 18)).unwrap();
    qs_term
        .draw(|f| {
            super::super::quick_switcher_modal::render_quick_switcher_modal(
                f,
                Rect::new(0, 0, 90, 18),
                &modal,
                &app,
                &theme,
            );
        })
        .unwrap();
    let qs = buffer_text(&qs_term);
    assert!(qs.contains("⚙ read_file"), "{qs}");
    assert!(qs.contains("⚠ Bash"), "{qs}");
    assert!(qs.contains("⊘ cancel"), "{qs}");
    assert!(qs.contains("✗ error"), "{qs}");
}

#[test]
fn tool_progress_does_not_record_tool_finished_before_tool_result() {
    use crate::engine_port::TuiEngineEvent;
    use crate::runner::apply_engine_event;

    let mut app = seed_agent_app("t-1");
    apply_engine_event(
        &mut app,
        TuiEngineEvent::ToolInvoked {
            thread_id: "t-1".to_string(),
            tool_name: "Bash".to_string(),
            tool_call_id: Some("call-1".to_string()),
            summary: Some("cargo test".to_string()),
            started_at_ms: Some(1_000),
        },
    );
    apply_engine_event(
        &mut app,
        TuiEngineEvent::ToolProgress {
            thread_id: "t-1".to_string(),
            tool_call_id: Some("call-1".to_string()),
            tool_name: "Bash".to_string(),
            status: Some("running".to_string()),
            summary: Some("running 50%".to_string()),
            output: None,
            updated_at_ms: Some(2_000),
        },
    );
    // Tool is still active; calling ToolResult next should still count it cleanly once.
    assert_eq!(app.thread_store.thread_active_tools["t-1"].len(), 1);
    apply_engine_event(
        &mut app,
        TuiEngineEvent::ToolResult {
            thread_id: "t-1".to_string(),
            tool_name: "Bash".to_string(),
            output: "ok".to_string(),
            tool_call_id: Some("call-1".to_string()),
            is_error: false,
            completed_at_ms: Some(3_000),
        },
    );
    let (tool_count, _, has_activity) = app.dopamine.turn_metrics.finish_turn("t-1");
    assert_eq!(tool_count, 1);
    assert!(has_activity);
}

#[test]
fn split_footer_running_subagents_does_not_duplicate_subagent_count() {
    use crate::split::{SlotAssignment, SplitLayout};

    let mut app = seed_agent_app("t-1");
    app.ui_prefs.chrome_visibility.show_footer_subagents = true;
    app.split
        .pin_with_assignment(
            "t-2",
            SlotAssignment {
                layout: SplitLayout::TwoEqual,
                pin_slot: 0,
                stage_slot: 1,
            },
        )
        .unwrap();
    app.split.active_stage = Some("t-1".to_string());
    let now_ms = crate::status::now_epoch_ms();
    push_running_subagent(
        &mut app,
        "t-1",
        "sa-1",
        Some("Auditing..."),
        now_ms.saturating_sub(5_000),
        SubagentStatus::Running,
    );
    push_running_subagent(
        &mut app,
        "t-1",
        "sa-2",
        None,
        now_ms.saturating_sub(3_000),
        SubagentStatus::Running,
    );

    let theme = app.ui_prefs.theme_palette.clone();
    let footer = super::super::pane_telemetry::format_agent_footer_line(&app, "t-1", 120, &theme)
        .expect("split footer");
    let text: String = footer.spans.iter().map(|s| s.content.as_ref()).collect();
    assert!(text.contains("2 subagents"), "{text}");
    assert!(
        !text.contains(" 2 sub "),
        "split footer must not emit duplicate '2 sub' segment during RunningSubagents: {text}"
    );
    assert!(
        !text.ends_with(" 2 sub"),
        "split footer must not end with duplicate '2 sub' segment during RunningSubagents: {text}"
    );
}

#[cfg(test)]
#[path = "live_phase_stalled_tests.rs"]
mod stalled_tests;
