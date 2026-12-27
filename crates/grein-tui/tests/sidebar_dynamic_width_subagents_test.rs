use grein_core::ThreadKind;
use grein_tui::app::SidebarMode;
use grein_tui::engine_port::{
    HydratedSession, HydratedThread, SubagentSnapshot, SubagentStatus, ThreadMeta, TuiEngineEvent,
};
use grein_tui::render::compute_sidebar_width;
use grein_tui::runner::{apply_engine_event, apply_hydrated_session, rebuild_tree_nodes};
use grein_tui::ui::tree::TreeNode;
use grein_tui::{draw_frame_mut, App};
use ratatui::backend::TestBackend;
use ratatui::Terminal;

fn make_meta(id: &str, parent: Option<&str>, kind: ThreadKind) -> ThreadMeta {
    ThreadMeta {
        thread_id: id.to_string(),
        parent_thread_id: parent.map(str::to_string),
        kind,
        ..ThreadMeta::default()
    }
}

fn make_subagent(
    id: &str,
    role: &str,
    model: Option<&str>,
    activity: Option<&str>,
    status: SubagentStatus,
    started_at_ms: u64,
) -> SubagentSnapshot {
    SubagentSnapshot {
        id: id.to_string(),
        role: role.to_string(),
        agent_type: "research".to_string(),
        model: model.map(str::to_string),
        activity: activity.map(str::to_string),
        status,
        started_at_ms,
        completed_at_ms: None,
    }
}

fn build_dynamic_two_root_app() -> App {
    let mut app = App::new();
    app.ui_prefs.sidebar_layout.mode = SidebarMode::Dynamic;
    app.ui_prefs.sidebar_layout.min_pct = 18;
    app.ui_prefs.sidebar_layout.max_pct = 32;
    apply_hydrated_session(
        &mut app,
        &HydratedSession {
            active_thread_id: "r1".to_string(),
            threads: vec![
                HydratedThread {
                    id: "r1".to_string(),
                    title: "Root One".to_string(),
                    turns: Vec::new(),
                    custom_name: None,
                    agent_provider: None,
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "r2".to_string(),
                    title: "Root Two".to_string(),
                    turns: Vec::new(),
                    custom_name: None,
                    agent_provider: None,
                    ..HydratedThread::default()
                },
            ],
        },
    );
    apply_engine_event(
        &mut app,
        TuiEngineEvent::ThreadMetadataUpdated {
            meta: vec![
                make_meta("r1", None, ThreadKind::Agent),
                make_meta("r2", None, ThreadKind::Agent),
            ],
        },
    );
    rebuild_tree_nodes(&mut app);
    app
}

#[test]
fn dynamic_sidebar_width_is_invariant_across_subagent_spawns_mutations_and_groups() {
    let mut app = build_dynamic_two_root_app();
    let total_w = 160u16;
    let baseline_w = compute_sidebar_width(&app, total_w);

    let long_role_1 = "DeepArchitecturalCallGraphAndDependencyTracerSubagentWorkerAlpha";
    let long_role_2 = "ExhaustiveInvariantVerificationAndRegressionCheckRunnerSubagentBeta";
    assert!(long_role_1.len() >= 60);
    assert!(long_role_2.len() >= 60);

    // 1. Spawning multiple subagents with 60+ char roles, models, and live activities
    apply_engine_event(
        &mut app,
        TuiEngineEvent::SubagentUpdated {
            thread_id: "r1".to_string(),
            subagent: make_subagent(
                "sa-1",
                long_role_1,
                Some("claude-opus-4-6-extended-thinking"),
                Some("thinking: analyzing deep call graph..."),
                SubagentStatus::Running,
                100,
            ),
        },
    );
    apply_engine_event(
        &mut app,
        TuiEngineEvent::SubagentUpdated {
            thread_id: "r1".to_string(),
            subagent: make_subagent(
                "sa-2",
                long_role_2,
                Some("gemini-2.5-pro-experimental"),
                Some("reading crates/grein-tui/src/render/layout.rs"),
                SubagentStatus::Running,
                200,
            ),
        },
    );
    rebuild_tree_nodes(&mut app);
    assert_eq!(compute_sidebar_width(&app, total_w), baseline_w);

    // 2. Mutating role, model, and activity across multiple updates
    let mutations = [
        (
            "Short",
            Some("haiku"),
            Some("idle"),
            SubagentStatus::Running,
        ),
        (
            "ExtremelyLongMutatedRoleNameExceedingSixtyFiveCharactersForJitterTesting",
            Some("claude-sonnet-4-6-thinking-preview"),
            Some("thinking: analyzing deep call graph and cross-module trait bounds..."),
            SubagentStatus::Running,
        ),
        (
            "AnotherVeryLongMutatedRoleNameWithUnicodeAndDetails_VerifyingStability",
            Some("o3-deep-research"),
            Some("completed 42 tool calls across 19 files"),
            SubagentStatus::Completed,
        ),
    ];
    for (role, model, activity, status) in mutations {
        apply_engine_event(
            &mut app,
            TuiEngineEvent::SubagentUpdated {
                thread_id: "r1".to_string(),
                subagent: make_subagent("sa-1", role, model, activity, status, 100),
            },
        );
        rebuild_tree_nodes(&mut app);
        assert_eq!(compute_sidebar_width(&app, total_w), baseline_w);
    }

    // 3. Populate enough completed subagents for both SubagentGroup variants:
    //    - background r2 -> `12 completed` group
    //    - active r1 -> `16 completed` group (sa-1 + 15 completed collapsed under Option 2A)
    for i in 1..=12 {
        apply_engine_event(
            &mut app,
            TuiEngineEvent::SubagentUpdated {
                thread_id: "r2".to_string(),
                subagent: make_subagent(
                    &format!("r2-done-{i}"),
                    &format!("BackgroundWorkerNumber{i}_WithLongRolePaddingToExceedSidebarWidth"),
                    Some("claude-sonnet-4-6"),
                    Some("thinking: analyzing deep call graph..."),
                    SubagentStatus::Completed,
                    i as u64 * 10,
                ),
            },
        );
    }
    for i in 1..=15 {
        apply_engine_event(
            &mut app,
            TuiEngineEvent::SubagentUpdated {
                thread_id: "r1".to_string(),
                subagent: make_subagent(
                    &format!("r1-done-{i}"),
                    &format!("ForegroundWorkerNumber{i}_WithLongRolePaddingToExceedSidebarWidth"),
                    Some("claude-opus-4-6"),
                    Some("thinking: analyzing deep call graph..."),
                    SubagentStatus::Completed,
                    i as u64 * 10,
                ),
            },
        );
    }
    rebuild_tree_nodes(&mut app);

    assert!(app.thread_store.tree.nodes.iter().any(|n| matches!(
        n,
        TreeNode::SubagentGroup {
            parent_thread_id,
            hidden_count: 12,
            is_older_overflow: false,
            ..
        } if parent_thread_id == "r2"
    )));
    assert!(app.thread_store.tree.nodes.iter().any(|n| matches!(
        n,
        TreeNode::SubagentGroup {
            parent_thread_id,
            hidden_count: 16,
            is_older_overflow: false,
            ..
        } if parent_thread_id == "r1"
    )));

    // Collapsed groups preserve baseline width
    assert_eq!(compute_sidebar_width(&app, total_w), baseline_w);

    // Expanded groups preserve baseline width
    app.interaction
        .expanded_subagent_groups
        .insert("r1".to_string());
    app.interaction
        .expanded_subagent_groups
        .insert("r2".to_string());
    rebuild_tree_nodes(&mut app);
    assert_eq!(compute_sidebar_width(&app, total_w), baseline_w);

    // Re-collapsing groups preserves baseline width
    app.interaction.expanded_subagent_groups.clear();
    rebuild_tree_nodes(&mut app);
    assert_eq!(compute_sidebar_width(&app, total_w), baseline_w);

    // Fallback loop (when tree.nodes is empty) also excludes subagent rows
    app.thread_store.tree.nodes.clear();
    assert_eq!(compute_sidebar_width(&app, total_w), baseline_w);
}

#[test]
fn dynamic_sidebar_width_grows_and_shrinks_with_thread_titles_within_bounds() {
    let mut app = build_dynamic_two_root_app();
    let total_w = 160u16;
    // min_pct = 18 -> 28 cols; max_pct = 32 -> 51 cols
    let expected_min = (total_w as u32 * 18 / 100) as u16;
    let expected_max = (total_w as u32 * 32 / 100) as u16;
    assert_eq!(expected_min, 28);
    assert_eq!(expected_max, 51);

    let w_short = compute_sidebar_width(&app, total_w);
    assert_eq!(w_short, expected_min);

    // Grow thread title to mid-range (between min and max bounds)
    app.thread_store.threads[0].title = "MediumLengthThreadTitle_32_Chars".to_string();
    rebuild_tree_nodes(&mut app);
    let w_medium = compute_sidebar_width(&app, total_w);
    assert!(
        w_medium > expected_min && w_medium < expected_max,
        "expected {w_medium} strictly between {expected_min} and {expected_max}"
    );

    // Adding a massive subagent to this thread must NOT affect the thread-driven width
    apply_engine_event(
        &mut app,
        TuiEngineEvent::SubagentUpdated {
            thread_id: "r1".to_string(),
            subagent: make_subagent(
                "sa-long",
                "SubagentRoleLongEnoughToExceedMaxPctIfItWereIncludedInDynamicWidth",
                Some("claude-opus-4-6"),
                Some("thinking: analyzing deep call graph..."),
                SubagentStatus::Running,
                100,
            ),
        },
    );
    rebuild_tree_nodes(&mut app);
    assert_eq!(compute_sidebar_width(&app, total_w), w_medium);

    // Grow thread title past max_pct -> clamped to expected_max
    app.thread_store.threads[0].title =
        "VeryLongParentThreadTitleThatExceedsThirtyTwoPercentOfOneHundredSixtyColumns".to_string();
    rebuild_tree_nodes(&mut app);
    let w_long = compute_sidebar_width(&app, total_w);
    assert_eq!(w_long, expected_max);

    // Shrink thread title back -> sidebar shrinks back to expected_min
    app.thread_store.threads[0].title = "Tiny".to_string();
    rebuild_tree_nodes(&mut app);
    let w_shrunk = compute_sidebar_width(&app, total_w);
    assert_eq!(w_shrunk, expected_min);
}

#[test]
fn long_subagent_rows_render_truncated_with_ellipsis_inside_sidebar_without_overflow() {
    let mut app = build_dynamic_two_root_app();
    let total_w = 160u16;
    let total_h = 28u16;

    let long_role = "LongSubagentRoleNameThatMustTruncateCleanlyInsideSidebarBounds";
    let long_activity = "thinking: analyzing deep call graph...";
    apply_engine_event(
        &mut app,
        TuiEngineEvent::SubagentUpdated {
            thread_id: "r1".to_string(),
            subagent: make_subagent(
                "sa-render",
                long_role,
                Some("claude-opus-4-6"),
                Some(long_activity),
                SubagentStatus::Running,
                100,
            ),
        },
    );
    rebuild_tree_nodes(&mut app);

    let sidebar_w = compute_sidebar_width(&app, total_w);
    assert_eq!(sidebar_w, 28, "subagent must not expand sidebar width");

    let mut term = Terminal::new(TestBackend::new(total_w, total_h)).unwrap();
    draw_frame_mut(&mut term, &mut app).unwrap();
    let buf = term.backend().buffer();

    let mut saw_subagent_row = false;
    for y in 0..total_h {
        let sidebar_row: String = (0..sidebar_w).map(|x| buf[(x, y)].symbol()).collect();
        let right_pane_row: String = (sidebar_w..total_w).map(|x| buf[(x, y)].symbol()).collect();

        if sidebar_row.contains("◈ ●") {
            saw_subagent_row = true;
            assert!(
                sidebar_row.ends_with("…│"),
                "expected truncated subagent row ending with '…│', got: {sidebar_row:?}"
            );
            assert_eq!(buf[(sidebar_w - 1, y)].symbol(), "│");
            assert_eq!(buf[(sidebar_w, y)].symbol(), "│");
            assert!(
                !right_pane_row.contains("LongSubagentRole")
                    && !right_pane_row.contains("claude-opus")
                    && !right_pane_row.contains("analyzing deep call graph"),
                "subagent row overflowed into main pane on row {y}: {right_pane_row:?}"
            );
        }
    }
    assert!(
        saw_subagent_row,
        "expected rendered subagent row in sidebar"
    );
}
