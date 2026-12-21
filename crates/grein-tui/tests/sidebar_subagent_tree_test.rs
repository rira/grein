use crossterm::event::{
    KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use grein_core::ThreadKind;
use grein_tui::engine_port::{
    HydratedSession, HydratedThread, SubagentSnapshot, SubagentStatus, ThreadMeta, TuiEngineEvent,
};
use grein_tui::render::compute_sidebar_width;
use grein_tui::runner::{apply_engine_event, apply_hydrated_session, rebuild_tree_nodes};
use grein_tui::ui::tree::TreeNode;
use grein_tui::{draw_frame_mut, handle_key_event, App, FocusedPane};
use ratatui::backend::TestBackend;
use ratatui::Terminal;

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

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
    status: SubagentStatus,
    started_at_ms: u64,
) -> SubagentSnapshot {
    SubagentSnapshot {
        id: id.to_string(),
        role: role.to_string(),
        agent_type: "research".to_string(),
        model: Some("sonnet".to_string()),
        activity: Some(format!("task {id}")),
        status,
        started_at_ms,
        completed_at_ms: None,
    }
}

fn render_screen(app: &mut App, width: u16, height: u16) -> String {
    let mut term = Terminal::new(TestBackend::new(width, height)).unwrap();
    draw_frame_mut(&mut term, app).unwrap();
    let buf = term.backend().buffer();
    let mut out = String::new();
    for y in 0..buf.area.height {
        for x in 0..buf.area.width {
            out.push_str(buf[(x, y)].symbol());
        }
        out.push('\n');
    }
    out
}

fn build_two_root_app() -> App {
    let mut app = App::new();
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
                    id: "c1".to_string(),
                    title: "Child One".to_string(),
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
                make_meta("c1", Some("r1"), ThreadKind::Agent),
                make_meta("r2", None, ThreadKind::Agent),
            ],
        },
    );
    rebuild_tree_nodes(&mut app);
    app
}

#[test]
fn attention_driven_visibility_pinned_focused_vs_background_and_inspected_override() {
    let mut app = build_two_root_app();

    // r1 is active (attention-focused) with 1 running + 10 completed subagents.
    apply_engine_event(
        &mut app,
        TuiEngineEvent::SubagentUpdated {
            thread_id: "r1".to_string(),
            subagent: make_subagent("r1-run", "LiveRunner", SubagentStatus::Running, 999),
        },
    );
    for i in 1..=10 {
        apply_engine_event(
            &mut app,
            TuiEngineEvent::SubagentUpdated {
                thread_id: "r1".to_string(),
                subagent: make_subagent(
                    &format!("r1-c{i}"),
                    &format!("Done {i}"),
                    if i == 10 {
                        SubagentStatus::Failed
                    } else {
                        SubagentStatus::Completed
                    },
                    i as u64 * 10,
                ),
            },
        );
    }

    // r2 is background (not active, not pinned) with 1 running + 3 completed subagents.
    apply_engine_event(
        &mut app,
        TuiEngineEvent::SubagentUpdated {
            thread_id: "r2".to_string(),
            subagent: make_subagent("r2-run", "BgRunner", SubagentStatus::Running, 50),
        },
    );
    for i in 1..=3 {
        apply_engine_event(
            &mut app,
            TuiEngineEvent::SubagentUpdated {
                thread_id: "r2".to_string(),
                subagent: make_subagent(
                    &format!("r2-c{i}"),
                    &format!("BgDone {i}"),
                    SubagentStatus::Completed,
                    i as u64 * 10,
                ),
            },
        );
    }

    // Attention-focused r1: 1 running + 8 most recent completed (c10..c3) + SubagentGroup(+2 older)
    let r1_inline: Vec<String> = app
        .thread_store
        .tree
        .nodes
        .iter()
        .filter_map(|n| match n {
            TreeNode::Subagent {
                parent_thread_id,
                subagent_id,
                ..
            } if parent_thread_id == "r1" => Some(subagent_id.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(r1_inline.len(), 9, "1 running + 8 recent completed: {r1_inline:?}");
    assert_eq!(r1_inline[0], "r1-run");
    assert!(r1_inline.contains(&"r1-c10".to_string()));
    assert!(r1_inline.contains(&"r1-c3".to_string()));
    assert!(!r1_inline.contains(&"r1-c1".to_string()));
    assert!(!r1_inline.contains(&"r1-c2".to_string()));
    assert!(app.thread_store.tree.nodes.iter().any(|n| matches!(
        n,
        TreeNode::SubagentGroup {
            parent_thread_id,
            hidden_count: 2,
            is_older_overflow: true,
            running_count: 1,
            completed_count: 10,
        } if parent_thread_id == "r1"
    )));

    // Background r2: 1 running inline + SubagentGroup(3 completed)
    let r2_inline: Vec<String> = app
        .thread_store
        .tree
        .nodes
        .iter()
        .filter_map(|n| match n {
            TreeNode::Subagent {
                parent_thread_id,
                subagent_id,
                ..
            } if parent_thread_id == "r2" => Some(subagent_id.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(r2_inline, vec!["r2-run".to_string()]);
    assert!(app.thread_store.tree.nodes.iter().any(|n| matches!(
        n,
        TreeNode::SubagentGroup {
            parent_thread_id,
            hidden_count: 3,
            is_older_overflow: false,
            running_count: 1,
            completed_count: 3,
        } if parent_thread_id == "r2"
    )));

    // Inspecting an older subagent outside top 8 (r1-c1) keeps it inline even when collapsed!
    app.inspect_subagent("r1", "r1-c1");
    let r1_with_inspected: Vec<String> = app
        .thread_store
        .tree
        .nodes
        .iter()
        .filter_map(|n| match n {
            TreeNode::Subagent {
                parent_thread_id,
                subagent_id,
                ..
            } if parent_thread_id == "r1" => Some(subagent_id.clone()),
            _ => None,
        })
        .collect();
    assert!(r1_with_inspected.contains(&"r1-c1".to_string()));
    assert!(app.thread_store.tree.nodes.iter().any(|n| matches!(
        n,
        TreeNode::SubagentGroup {
            parent_thread_id,
            hidden_count: 1,
            is_older_overflow: true,
            ..
        } if parent_thread_id == "r1"
    )));

    // Pinning r2 promotes r2 to attention-focused (shows r2-c1..r2-c3 inline, no SubagentGroup).
    app.clear_inspected_subagent();
    app.execute_sidebar_command(":pin r2 1");
    let r2_pinned_inline: Vec<String> = app
        .thread_store
        .tree
        .nodes
        .iter()
        .filter_map(|n| match n {
            TreeNode::Subagent {
                parent_thread_id,
                subagent_id,
                ..
            } if parent_thread_id == "r2" => Some(subagent_id.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(r2_pinned_inline.len(), 4);
    assert!(!app.thread_store.tree.nodes.iter().any(|n| matches!(
        n,
        TreeNode::SubagentGroup { parent_thread_id, .. } if parent_thread_id == "r2"
    )));

    // Focus r1 on Stage while r2 stays pinned in #1 -> BOTH r1 and r2 are attention-focused!
    assert!(app.request_activate_thread("r1", true));

    // Box-drawing prefixes remain continuous when r1 has both virtual subagents and real child c1,
    // and depth-0 shortcut numbering stays untouched (1..9 only counts depth-0 Threads).
    let screen = render_screen(&mut app, 130, 32);
    assert!(screen.contains("1 "), "{screen}");
    assert!(screen.contains("2 "), "{screen}");
    assert!(
        !screen.contains("│ 3 ᛉ") && !screen.contains("│▌3 ᛉ"),
        "virtual subagents must not consume 1..9 shortcuts:\n{screen}"
    );
    assert!(screen.contains("├─ ◈ ● LiveRunner"), "{screen}");
    assert!(screen.contains("├─ ◈ ✗ Done 10"), "{screen}");
    assert!(screen.contains("├─ ▸ ◈ +2 older"), "{screen}");
    assert!(screen.contains("└─ Child One"), "{screen}");
    assert!(!screen.contains('\u{2716}'), "must never use emoji cross ✖");
    assert!(!screen.contains('\u{2699}'), "must never use emoji gear ⚙");

    // `2` shortcut still activates r2 despite r1 having 10 virtual rows above it.
    app.set_focus(FocusedPane::Tree);
    assert!(app.select_root_by_index(2));
    assert_eq!(app.active_thread_id(), "r2");
}

#[test]
fn subagent_group_folding_navigation_mouse_and_guard1_selection_stability() {
    let mut app = build_two_root_app();
    // Make r1 active, r2 background with 1 running + 2 completed
    apply_engine_event(
        &mut app,
        TuiEngineEvent::SubagentUpdated {
            thread_id: "r2".to_string(),
            subagent: make_subagent("sa-bg-run", "BgActive", SubagentStatus::Running, 10),
        },
    );
    apply_engine_event(
        &mut app,
        TuiEngineEvent::SubagentUpdated {
            thread_id: "r2".to_string(),
            subagent: make_subagent("sa-bg-1", "BgOne", SubagentStatus::Completed, 20),
        },
    );
    apply_engine_event(
        &mut app,
        TuiEngineEvent::SubagentUpdated {
            thread_id: "r2".to_string(),
            subagent: make_subagent("sa-bg-2", "BgTwo", SubagentStatus::Completed, 30),
        },
    );

    // Guard 1: Select sa-bg-run, then add another running subagent under r1 above it -> selection stays on sa-bg-run!
    let bg_run_idx = app
        .thread_store
        .tree
        .nodes
        .iter()
        .position(|n| matches!(n, TreeNode::Subagent { subagent_id, .. } if subagent_id == "sa-bg-run"))
        .unwrap();
    app.thread_store.tree.select_index(bg_run_idx);
    apply_engine_event(
        &mut app,
        TuiEngineEvent::SubagentUpdated {
            thread_id: "r1".to_string(),
            subagent: make_subagent("sa-r1-new", "R1Worker", SubagentStatus::Running, 5),
        },
    );
    let sel_after_insert = app.thread_store.tree.selected_index().unwrap();
    assert_ne!(sel_after_insert, bg_run_idx);
    assert!(matches!(
        app.thread_store.tree.nodes.get(sel_after_insert),
        Some(TreeNode::Subagent { subagent_id, .. }) if subagent_id == "sa-bg-run"
    ));

    // Guard 1: When sa-bg-run completes on background r2, selection falls back gracefully to r2's SubagentGroup!
    apply_engine_event(
        &mut app,
        TuiEngineEvent::SubagentUpdated {
            thread_id: "r2".to_string(),
            subagent: make_subagent("sa-bg-run", "BgActive", SubagentStatus::Completed, 10),
        },
    );
    let sel_after_fold = app.thread_store.tree.selected_index().unwrap();
    assert!(matches!(
        app.thread_store.tree.nodes.get(sel_after_fold),
        Some(TreeNode::SubagentGroup {
            parent_thread_id,
            hidden_count: 3,
            is_older_overflow: false,
            ..
        }) if parent_thread_id == "r2"
    ));

    // Expanding SubagentGroup via Enter / Space / l reveals all 3 completed + `▾ ◈ 3 completed`
    app.set_focus(FocusedPane::Tree);
    handle_key_event(&mut app, key(KeyCode::Enter)).unwrap();
    assert!(app.interaction.expanded_subagent_groups.contains("r2"));
    let screen_expanded = render_screen(&mut app, 120, 26);
    assert!(screen_expanded.contains("▾ ◈ 3 completed"), "{screen_expanded}");
    assert!(screen_expanded.contains("◈ ✓ BgOne"), "{screen_expanded}");
    assert!(screen_expanded.contains("◈ ✓ BgTwo"), "{screen_expanded}");
    assert!(screen_expanded.contains("◈ ✓ BgActive"), "{screen_expanded}");

    // Selection stays on SubagentGroup after expand; pressing Space collapses it back.
    assert!(matches!(
        app.thread_store.tree.nodes.get(app.thread_store.tree.selected_index().unwrap()),
        Some(TreeNode::SubagentGroup { parent_thread_id, .. }) if parent_thread_id == "r2"
    ));
    handle_key_event(&mut app, key(KeyCode::Char(' '))).unwrap();
    assert!(!app.interaction.expanded_subagent_groups.contains("r2"));

    // Pressing `l` expands again, then `h` jumps to parent r2
    handle_key_event(&mut app, key(KeyCode::Char('l'))).unwrap();
    assert!(app.interaction.expanded_subagent_groups.contains("r2"));
    handle_key_event(&mut app, key(KeyCode::Char('h'))).unwrap();
    assert!(matches!(
        app.thread_store.tree.nodes.get(app.thread_store.tree.selected_index().unwrap()),
        Some(TreeNode::Thread(t)) if t.id == "r2"
    ));

    // Collapsing parent r2 hides its subagent nodes and counts them in hidden_descendants
    assert!(app.thread_has_children("r2"));
    handle_key_event(&mut app, key(KeyCode::Char(' '))).unwrap();
    assert!(app.thread_store.collapsed_threads.contains("r2"));
    assert_eq!(app.thread_store.tree_hidden_counts.get("r2").copied(), Some(3));
    assert!(!app.thread_store.tree.nodes.iter().any(|n| {
        n.parent_thread_id() == Some("r2")
    }));
    let collapsed_screen = render_screen(&mut app, 120, 26);
    assert!(collapsed_screen.contains("(+3)"), "{collapsed_screen}");

    // Unfolding r2 restores subagent rows; mouse click on a subagent inspects it without changing active_thread_id
    handle_key_event(&mut app, key(KeyCode::Char('l'))).unwrap();
    let active_before = app.active_thread_id().to_string();
    let tree_inner = app.interaction.pane_rects.tree_inner.unwrap();
    let target_row = app
        .thread_store
        .tree
        .nodes
        .iter()
        .position(|n| matches!(n, TreeNode::Subagent { subagent_id, .. } if subagent_id == "sa-bg-2"))
        .unwrap();
    let click_y = tree_inner.y + (target_row as u16 - app.thread_store.tree.scroll_offset);
    assert!(app.handle_mouse_event(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: tree_inner.x + 2,
        row: click_y,
        modifiers: KeyModifiers::NONE,
    }));
    assert_eq!(
        app.interaction.inspected_subagent,
        Some(("r2".to_string(), "sa-bg-2".to_string()))
    );
    assert_eq!(app.active_thread_id(), active_before);

    // Selecting a normal Thread clears inspected_subagent cleanly
    handle_key_event(&mut app, key(KeyCode::Char('h'))).unwrap();
    assert_eq!(app.interaction.inspected_subagent, None);
}

#[test]
fn non_mutating_key_guards_and_guard3_clear_and_default_strip_off() {
    let mut app = build_two_root_app();
    // Default show_subagents is false -> bottom Subagents strip is off even with running subagents!
    assert!(!app.ui_prefs.chrome_visibility.show_subagents);
    let width_before_subagent = compute_sidebar_width(&app, 140);
    apply_engine_event(
        &mut app,
        TuiEngineEvent::SubagentUpdated {
            thread_id: "r1".to_string(),
            subagent: make_subagent(
                "sa-1",
                "VeryLongSubagentRoleNameForWidthCheck",
                SubagentStatus::Running,
                100,
            ),
        },
    );
    let default_screen = render_screen(&mut app, 140, 28);
    assert!(
        !default_screen.contains("Agent(research:"),
        "bottom Subagents strip must be off by default:\n{default_screen}"
    );
    assert!(
        default_screen.contains("├─ ◈ ● VeryLongSubagentR…"),
        "sidebar subagent row must still render truncated inside sidebar:\n{default_screen}"
    );

    // Dynamic sidebar width excludes subagent rows and stays invariant
    assert_eq!(compute_sidebar_width(&app, 140), width_before_subagent);

    // Select virtual subagent in Tree and verify all mutating keys & palette commands are guarded
    app.set_focus(FocusedPane::Tree);
    let sa_idx = app
        .thread_store
        .tree
        .nodes
        .iter()
        .position(|n| matches!(n, TreeNode::Subagent { subagent_id, .. } if subagent_id == "sa-1"))
        .unwrap();
    app.thread_store.tree.select_index(sa_idx);
    app.pending_actions.clear();

    for ch in ['d', 'r', 'f', 'a', 's', 'p'] {
        app.interaction.status_notice = None;
        handle_key_event(&mut app, key(KeyCode::Char(ch))).unwrap();
        assert!(
            app.interaction
                .status_notice
                .as_deref()
                .is_some_and(|s| s.contains("read-only")),
            "key '{ch}' must show read-only notice on virtual subagent"
        );
        assert!(app.pending_actions.is_empty(), "key '{ch}' must not emit action");
        assert!(app.interaction.rename_prompt.is_none());
        assert!(app.modals.active.is_none());
        assert!(app.modals.thread_delete().is_none());
    }

    for cmd in ["/pin", "/rename NewTitle", "/fork", "/delete", "/join"] {
        app.interaction.status_notice = None;
        assert!(app.execute_slash_command(cmd, true));
        assert!(
            app.interaction
                .status_notice
                .as_deref()
                .is_some_and(|s| s.contains("read-only")),
            "command '{cmd}' must show read-only notice on virtual subagent"
        );
        assert!(app.pending_actions.is_empty(), "command '{cmd}' must not emit action");
        assert!(app.modals.active.is_none());
        assert!(app.modals.thread_delete().is_none());
    }

    // Enter on Subagent sets inspected_subagent without mutating threads or active_thread_id
    let thread_count_before = app.thread_store.threads.len();
    handle_key_event(&mut app, key(KeyCode::Enter)).unwrap();
    assert_eq!(app.thread_store.threads.len(), thread_count_before);
    assert_eq!(
        app.interaction.inspected_subagent,
        Some(("r1".to_string(), "sa-1".to_string()))
    );

    // Guard 3: /:clear on r1 clears thread_subagents, expanded_subagent_groups, and inspected_subagent
    app.interaction.expanded_subagent_groups.insert("r1".to_string());
    assert!(app.execute_slash_command("/clear", false));
    assert!(!app.thread_store.thread_subagents.contains_key("r1"));
    assert!(!app.interaction.expanded_subagent_groups.contains("r1"));
    assert_eq!(app.interaction.inspected_subagent, None);
    assert!(!app.thread_store.tree.nodes.iter().any(|n| matches!(
        n,
        TreeNode::Subagent { parent_thread_id, .. } if parent_thread_id == "r1"
    )));
}
