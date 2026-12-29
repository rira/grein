use ratatui::backend::TestBackend;
use ratatui::Terminal;

use super::render_frame_with_color_support;
use crate::app::{App, FocusedPane, SidebarView, ThreadItem, ThreadStore};
use crate::engine_port::WorktreeEntry;

#[test]
fn worktree_diff_pane_disables_list_hanging_indent_and_spacing() {
    let mut app = App::default();
    app.set_focus(FocusedPane::Tree);
    app.worktree_panel.sidebar_view = SidebarView::Worktrees;
    app.worktree_panel.worktrees = vec![WorktreeEntry {
        repo_name: "grein".to_string(),
        repo_root: "/tmp/grein".to_string(),
        path: "/tmp/grein-wt".to_string(),
        branch: Some("feat/test".to_string()),
        head_short: None,
        is_primary: false,
        is_detached: false,
        is_grein_managed: true,
        dirty_count: 1,
        added_lines: 0,
        deleted_lines: 0,
        attached_thread_ids: Vec::new(),
    }];
    app.worktree_panel.worktree_selected_idx = 1;
    app.clamp_worktree_selection();
    app.worktree_panel.worktree_diff_path = Some("/tmp/grein-wt".to_string());
    app.worktree_panel.worktree_diff_preview =
        " 1. context numbered line wraps across width\n 2. second numbered line wraps across width"
            .to_string();

    let mut terminal = Terminal::new(TestBackend::new(60, 20)).unwrap();
    terminal.draw(|f| super::render_mut(f, &mut app)).unwrap();

    assert!(
        !app.interaction.last_rendered_lines.is_empty(),
        "expected worktree diff lines to be captured"
    );
    assert!(
        app.interaction
            .last_rendered_meta
            .iter()
            .all(|m| m.hanging_indent_cols == 0),
        "worktree diff lines must never trigger hanging indent: {:?}",
        app.interaction.last_rendered_meta
    );
    let plain: Vec<String> = app
        .interaction
        .last_rendered_lines
        .iter()
        .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
        .collect();
    let first_idx = plain
        .iter()
        .position(|l| l.contains("1. context"))
        .expect("diff line 1");
    let second_idx = plain
        .iter()
        .position(|l| l.contains("2. second"))
        .expect("diff line 2");
    assert!(
        !plain[first_idx..second_idx].iter().any(|l| l.is_empty()),
        "worktree diff must not insert Option 1 blank lines: {plain:?}"
    );
}

#[test]
fn cross_thread_search_highlight_cache_keys_on_thread_and_matches_fp() {
    use crate::app::{TranscriptCacheKey, TranscriptRenderCache};
    use crate::search::{SearchDirection, SearchMatch};

    let mut cache = TranscriptRenderCache::default();
    let key_a = TranscriptCacheKey {
        thread_id: "a1".to_string(),
        inner_width: 60,
        truecolor: true,
        theme_fp: 1,
        content_fp: 10,
        content_len: 10,
        use_blocks: false,
        blocks_count: 0,
        show_turn_receipts: true,
        running_tool_elapsed_sec: None,
    };
    let key_b = TranscriptCacheKey {
        thread_id: "a2".to_string(),
        content_fp: 20,
        ..key_a.clone()
    };
    let matches_a = vec![
        SearchMatch {
            line_index: 0,
            byte_start: 0,
            byte_end: 6,
        },
        SearchMatch {
            line_index: 2,
            byte_start: 0,
            byte_end: 6,
        },
    ];
    let matches_b = vec![
        SearchMatch {
            line_index: 4,
            byte_start: 0,
            byte_end: 6,
        },
        SearchMatch {
            line_index: 7,
            byte_start: 0,
            byte_end: 6,
        },
    ];
    let fp_a = crate::app::search_matches_fingerprint(&matches_a);
    let fp_b = crate::app::search_matches_fingerprint(&matches_b);
    assert_ne!(fp_a, fp_b);

    cache.record_search_computed(
        key_a.clone(),
        "needle".to_string(),
        SearchDirection::Forward,
        fp_a,
    );
    assert!(cache.has_fresh_search(&key_a, "needle", SearchDirection::Forward, fp_a));

    cache.record_search_computed(
        key_b.clone(),
        "needle".to_string(),
        SearchDirection::Forward,
        fp_b,
    );
    assert!(
        !cache.has_fresh_search(&key_a, "needle", SearchDirection::Forward, fp_b),
        "must not treat a1 cache as fresh when shared transcript_search holds a2's matches"
    );
    assert!(
        !cache.has_fresh_search(&key_a, "needle", SearchDirection::Forward, fp_a),
        "must not treat a1 cache as fresh when last computed search was for thread a2"
    );
}

#[test]
fn transcript_and_diff_scroll_exceed_u16_max_without_wrapping() {
    let mut app = App {
        thread_store: ThreadStore {
            active_thread_id: "a1".to_string(),
            threads: vec![ThreadItem {
                id: "a1".to_string(),
                title: "Big".to_string(),
                custom_name: None,
                anchors: Vec::new(),
            }],
            ..Default::default()
        },
        ..Default::default()
    };
    let total_lines = (u16::MAX as usize) + 50;
    app.worktree_panel.sidebar_view = SidebarView::Worktrees;
    app.worktree_panel.worktrees = vec![WorktreeEntry {
        repo_root: "/repo".to_string(),
        repo_name: "repo".to_string(),
        path: "/repo".to_string(),
        branch: Some("main".to_string()),
        attached_thread_ids: vec!["a1".to_string()],
        dirty_count: 1,
        added_lines: 1,
        deleted_lines: 0,
        is_primary: true,
        ..WorktreeEntry::default()
    }];
    app.worktree_panel.worktree_selected_idx = 1;
    app.clamp_worktree_selection();
    app.worktree_panel.worktree_diff_path = Some("/repo".to_string());
    app.worktree_panel.worktree_diff_preview = "a\n".repeat(total_lines);
    app.worktree_panel.worktree_diff_scroll = (u16::MAX as usize) + 20;
    app.interaction.focused_pane = FocusedPane::Tree;

    let mut terminal = Terminal::new(TestBackend::new(60, 20)).unwrap();
    let mut out = None;
    terminal
        .draw(|f| {
            out = Some(render_frame_with_color_support(f, &app, true, false, None));
        })
        .unwrap();
    let frame_out = out.unwrap();
    assert!(
        frame_out.worktree_diff_max_scroll > u16::MAX as usize,
        "expected diff max_scroll > u16::MAX, got {}",
        frame_out.worktree_diff_max_scroll
    );
    assert_eq!(frame_out.worktree_diff_scroll, (u16::MAX as usize) + 20);
}

#[test]
fn status_bar_search_cursor_aligns_with_rendered_query_across_pills_and_reconnect_badge() {
    use crate::engine_port::ThreadMeta;
    use grein_core::ThreadKind;
    use ratatui::layout::Position;

    fn render_and_check(app: &App, label: &str) {
        let mut terminal = Terminal::new(TestBackend::new(100, 20)).unwrap();
        let mut out = None;
        terminal
            .draw(|f| {
                out = Some(render_frame_with_color_support(f, app, true, false, None));
            })
            .unwrap();
        let frame_out = out.unwrap();
        let pos = frame_out
            .cursor_pos
            .unwrap_or_else(|| panic!("{label}: expected cursor_pos"));
        let status_y = 19u16;
        let buf = terminal.backend().buffer();
        let row_str: String = (0..100).map(|x| buf[(x, status_y)].symbol()).collect();
        let byte_idx = row_str
            .find("/abc")
            .unwrap_or_else(|| panic!("{label}: '/abc' not found in status bar: {row_str:?}"));
        let col_before = unicode_width::UnicodeWidthStr::width(&row_str[..byte_idx]) as u16;
        let expected_x = col_before + 4;
        assert_eq!(
            pos,
            Position::new(expected_x, status_y),
            "{label}: cursor drifted vs rendered '/abc' in status bar: {row_str:?}"
        );
    }

    let mut group_app = App {
        thread_store: ThreadStore {
            active_thread_id: "g1".to_string(),
            threads: vec![ThreadItem {
                id: "g1".to_string(),
                title: "Group".to_string(),
                custom_name: None,
                anchors: Vec::new(),
            }],
            ..Default::default()
        },
        ..Default::default()
    };
    group_app.thread_store.thread_meta.insert(
        "g1".to_string(),
        ThreadMeta {
            thread_id: "g1".to_string(),
            kind: ThreadKind::Group,
            ..ThreadMeta::default()
        },
    );
    group_app.interaction.focused_pane = FocusedPane::Tree;
    group_app.interaction.transcript_search.editing = true;
    group_app.interaction.transcript_search.query = "abc".to_string();
    group_app.interaction.transcript_search.cursor = 3;
    render_and_check(&group_app, "MANAGE GROUP pill");

    let mut shell_app = App {
        thread_store: ThreadStore {
            active_thread_id: "s1".to_string(),
            threads: vec![ThreadItem {
                id: "s1".to_string(),
                title: "Shell".to_string(),
                custom_name: None,
                anchors: Vec::new(),
            }],
            ..Default::default()
        },
        ..Default::default()
    };
    shell_app.thread_store.thread_meta.insert(
        "s1".to_string(),
        ThreadMeta {
            thread_id: "s1".to_string(),
            kind: ThreadKind::Terminal,
            ..ThreadMeta::default()
        },
    );
    shell_app.interaction.focused_pane = FocusedPane::Transcript;
    shell_app.interaction.transcript_search.editing = true;
    shell_app.interaction.transcript_search.query = "abc".to_string();
    shell_app.interaction.transcript_search.cursor = 3;
    shell_app.daemon_disconnected = Some("down".to_string());
    render_and_check(&shell_app, "WRITE SHELL + disconnected badge");
}

#[test]
fn single_pane_preview_plan_strip_uses_display_thread_id_not_active_thread_id() {
    use crate::engine_port::{PlanEntry, PlanEntryStatus, SubagentSnapshot, SubagentStatus};

    let mut app = App {
        thread_store: ThreadStore {
            active_thread_id: "active-1".to_string(),
            threads: vec![
                ThreadItem {
                    id: "active-1".to_string(),
                    title: "Active Thread".to_string(),
                    custom_name: None,
                    anchors: Vec::new(),
                },
                ThreadItem {
                    id: "preview-2".to_string(),
                    title: "Preview Thread".to_string(),
                    custom_name: None,
                    anchors: Vec::new(),
                },
            ],
            ..Default::default()
        },
        ..Default::default()
    };
    app.ui_prefs.chrome_visibility.show_subagents = true;
    app.thread_store.thread_plans.insert(
        "active-1".to_string(),
        vec![PlanEntry {
            content: "ACTIVE_ONLY_STEP".to_string(),
            status: PlanEntryStatus::InProgress,
            priority: None,
        }],
    );
    app.thread_store.thread_plans.insert(
        "preview-2".to_string(),
        vec![PlanEntry {
            content: "PREVIEW_ONLY_STEP".to_string(),
            status: PlanEntryStatus::InProgress,
            priority: None,
        }],
    );
    app.thread_store.thread_subagents.insert(
        "active-1".to_string(),
        vec![SubagentSnapshot {
            id: "sa-active".to_string(),
            role: "ACTIVE_SUBAGENT_ROLE".to_string(),
            agent_type: "research".to_string(),
            model: None,
            activity: None,
            status: SubagentStatus::Running,
            started_at_ms: 100,
            completed_at_ms: None,
        }],
    );
    app.thread_store.thread_subagents.insert(
        "preview-2".to_string(),
        vec![SubagentSnapshot {
            id: "sa-preview".to_string(),
            role: "PREVIEW_SUBAGENT_ROLE".to_string(),
            agent_type: "research".to_string(),
            model: None,
            activity: None,
            status: SubagentStatus::Running,
            started_at_ms: 100,
            completed_at_ms: None,
        }],
    );
    app.sync_anchors();
    app.interaction.focused_pane = FocusedPane::Tree;
    app.worktree_panel.sidebar_view = SidebarView::Grein;
    let preview_idx = app
        .thread_store
        .tree
        .nodes
        .iter()
        .position(|n| matches!(n, crate::ui::tree::TreeNode::Thread(t) if t.id == "preview-2"))
        .expect("preview-2 node in tree");
    app.thread_store.tree.select_index(preview_idx);
    assert_eq!(app.stage_override_preview_id(), Some("preview-2"));

    let mut terminal = Terminal::new(TestBackend::new(110, 28)).unwrap();
    let mut out = None;
    terminal
        .draw(|f| {
            out = Some(render_frame_with_color_support(f, &app, true, false, None));
        })
        .unwrap();
    let frame_out = out.unwrap();
    assert!(frame_out.display_is_preview);
    assert_eq!(frame_out.thread_id, "preview-2");

    let buf = terminal.backend().buffer();
    let area = ratatui::layout::Rect::new(0, 0, 110, 28);
    let sub_h = crate::layout::subagent_strip_height(1);
    let layout = super::layout::compute_app_layout_for_display_thread(
        &app,
        area,
        sub_h,
        false,
        app.cached_home_dir(),
        "preview-2",
    );
    let rect_text = |rect: ratatui::layout::Rect| -> String {
        (rect.y..rect.y + rect.height)
            .map(|y| {
                (rect.x..rect.x + rect.width)
                    .map(|x| buf[(x, y)].symbol())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    let plan_area = layout.plan_strip_area.expect("preview plan strip area");
    let plan_text = rect_text(plan_area);
    assert!(
        plan_text.contains("PREVIEW_ONLY_STEP"),
        "preview plan strip must render display thread plan:\n{plan_text}"
    );
    assert!(
        !plan_text.contains("ACTIVE_ONLY_STEP"),
        "preview plan strip must not leak active thread plan:\n{plan_text}"
    );
    let sub_area = layout
        .subagent_strip_area
        .expect("preview subagent strip area");
    let sub_text = rect_text(sub_area);
    assert!(
        sub_text.contains("PREVIEW_SUBAGENT_ROLE"),
        "preview subagent strip must render display thread subagents:\n{sub_text}"
    );
    assert!(
        !sub_text.contains("ACTIVE_SUBAGENT_ROLE"),
        "preview subagent strip must not leak active thread subagents:\n{sub_text}"
    );
}
