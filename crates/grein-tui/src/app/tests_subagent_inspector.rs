use std::collections::HashMap;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use grein_core::ThreadKind;
use ratatui::backend::TestBackend;
use ratatui::Terminal;

use super::types::{App, AppAction, FocusedPane};
use crate::engine_port::{
    HydratedSession, HydratedThread, SubagentSnapshot, SubagentStatus, SubagentTranscriptEntry,
    SubagentTranscriptEntryKind, SubagentTranscriptSnapshot, ThreadMeta, TuiEngineEvent,
};
use crate::runner::{
    apply_engine_event, apply_hydrated_session, draw_frame_mut, rebuild_tree_nodes,
};
use crate::split::SplitPaneKind;
use crate::ui::tree::TreeNode;

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn ctrl(ch: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(ch), KeyModifiers::CONTROL)
}

fn ctrl_shift(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::CONTROL | KeyModifiers::SHIFT)
}

fn make_meta(id: &str, kind: ThreadKind) -> ThreadMeta {
    ThreadMeta {
        thread_id: id.to_string(),
        kind,
        ..ThreadMeta::default()
    }
}

fn make_sa(id: &str, role: &str, status: SubagentStatus) -> SubagentSnapshot {
    SubagentSnapshot {
        id: id.to_string(),
        role: role.to_string(),
        agent_type: "research".to_string(),
        model: Some("sonnet".to_string()),
        activity: Some("analyzing".to_string()),
        status,
        started_at_ms: 0,
        completed_at_ms: None,
    }
}

fn make_rich_snapshot(thread_id: &str, sa_id: &str, count: usize) -> SubagentTranscriptSnapshot {
    let entries = (0..count)
        .map(|i| SubagentTranscriptEntry {
            kind: SubagentTranscriptEntryKind::Message,
            title: format!("Entry {i}"),
            detail: None,
            timestamp_ms: Some(i as u64 * 10),
        })
        .collect();
    SubagentTranscriptSnapshot {
        thread_id: thread_id.to_string(),
        subagent_id: sa_id.to_string(),
        role: "Explorer".to_string(),
        agent_type: "research".to_string(),
        model: Some("sonnet".to_string()),
        status: SubagentStatus::Running,
        started_at_ms: 100,
        completed_at_ms: None,
        activity: Some("tailing".to_string()),
        has_rich_log: true,
        seq: 0,
        entries,
        truncated: false,
    }
}

fn build_app_with_threads(ids: &[&str]) -> App {
    let mut app = App::new();
    apply_hydrated_session(
        &mut app,
        &HydratedSession {
            active_thread_id: ids[0].to_string(),
            threads: ids
                .iter()
                .map(|id| HydratedThread {
                    id: (*id).to_string(),
                    title: (*id).to_string(),
                    ..HydratedThread::default()
                })
                .collect(),
        },
    );
    apply_engine_event(
        &mut app,
        TuiEngineEvent::ThreadMetadataUpdated {
            meta: ids
                .iter()
                .map(|id| make_meta(id, ThreadKind::Agent))
                .collect(),
        },
    );
    rebuild_tree_nodes(&mut app);
    app
}

fn render_screen(app: &mut App, w: u16, h: u16) -> String {
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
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

#[test]
fn guard2_sticky_bottom_auto_follow_pauses_on_up_and_resumes_on_end_g_or_bottom() {
    let mut app = build_app_with_threads(&["a1"]);
    app.thread_store.thread_subagents.insert(
        "a1".to_string(),
        vec![make_sa("sa-1", "Explorer", SubagentStatus::Running)],
    );
    rebuild_tree_nodes(&mut app);

    app.inspect_subagent("a1", "sa-1");
    assert!(app.interaction.subagent_inspector_scroll.auto_follow);

    app.apply_subagent_transcript_loaded("a1", "sa-1", Some(make_rich_snapshot("a1", "sa-1", 30)));
    let _ = render_screen(&mut app, 100, 16);
    let initial_max = app.interaction.subagent_inspector_scroll.max_scroll;
    assert!(initial_max > 0);
    assert_eq!(
        app.interaction.subagent_inspector_scroll.scroll_y,
        initial_max
    );
    assert!(app.interaction.subagent_inspector_scroll.auto_follow);

    app.apply_subagent_transcript_loaded("a1", "sa-1", Some(make_rich_snapshot("a1", "sa-1", 40)));
    let _ = render_screen(&mut app, 100, 16);
    let next_max = app.interaction.subagent_inspector_scroll.max_scroll;
    assert!(next_max > initial_max);
    assert_eq!(app.interaction.subagent_inspector_scroll.scroll_y, next_max);

    app.handle_key_event(key(KeyCode::PageUp));
    assert!(!app.interaction.subagent_inspector_scroll.auto_follow);
    let paused_scroll = app.interaction.subagent_inspector_scroll.scroll_y;
    assert!(paused_scroll < next_max);

    app.apply_subagent_transcript_loaded("a1", "sa-1", Some(make_rich_snapshot("a1", "sa-1", 55)));
    let _ = render_screen(&mut app, 100, 16);
    assert!(!app.interaction.subagent_inspector_scroll.auto_follow);
    assert_eq!(
        app.interaction.subagent_inspector_scroll.scroll_y,
        paused_scroll
    );

    app.handle_key_event(key(KeyCode::End));
    assert!(app.interaction.subagent_inspector_scroll.auto_follow);
    assert_eq!(
        app.interaction.subagent_inspector_scroll.scroll_y,
        app.interaction.subagent_inspector_scroll.max_scroll
    );

    app.handle_key_event(ctrl('u'));
    assert!(!app.interaction.subagent_inspector_scroll.auto_follow);
    app.handle_key_event(key(KeyCode::Char('G')));
    assert!(app.interaction.subagent_inspector_scroll.auto_follow);

    let right_inner = app.interaction.pane_rects.right_inner.unwrap();
    app.handle_mouse_event(MouseEvent {
        kind: MouseEventKind::ScrollUp,
        column: right_inner.x + 1,
        row: right_inner.y + 1,
        modifiers: KeyModifiers::NONE,
    });
    assert!(!app.interaction.subagent_inspector_scroll.auto_follow);

    for _ in 0..10 {
        app.handle_mouse_event(MouseEvent {
            kind: MouseEventKind::ScrollDown,
            column: right_inner.x + 1,
            row: right_inner.y + 1,
            modifiers: KeyModifiers::NONE,
        });
    }
    assert!(app.interaction.subagent_inspector_scroll.auto_follow);
}

#[test]
fn single_pane_suppresses_composer_ignores_write_keys_and_esc_exits_to_parent() {
    let mut app = build_app_with_threads(&["a1"]);
    app.thread_store.thread_subagents.insert(
        "a1".to_string(),
        vec![make_sa("sa-1", "Explorer", SubagentStatus::Running)],
    );
    rebuild_tree_nodes(&mut app);

    app.inspect_subagent("a1", "sa-1");
    app.apply_subagent_transcript_loaded("a1", "sa-1", Some(make_rich_snapshot("a1", "sa-1", 5)));
    app.pending_actions.clear();

    let screen = render_screen(&mut app, 110, 24);
    assert!(screen.contains("READ-ONLY"), "{screen}");
    assert!(screen.contains("INSPECT · SUBAGENT"), "{screen}");
    assert!(app.interaction.pane_rects.composer_inner.is_none());

    app.handle_key_event(key(KeyCode::Char('x')));
    assert!(app.composer.input_buffer.is_empty());
    assert!(app
        .interaction
        .status_notice
        .as_deref()
        .is_some_and(|n| n.contains("read-only")));
    app.handle_key_event(key(KeyCode::Enter));
    assert!(app.pending_actions.is_empty());
    assert!(app.handle_paste_event("hello"));
    assert!(app.composer.input_buffer.is_empty());

    app.handle_key_event(key(KeyCode::Esc));
    assert_eq!(app.interaction.inspected_subagent, None);
    assert_eq!(app.interaction.focused_pane, FocusedPane::Composer);
    let after = render_screen(&mut app, 110, 24);
    assert!(app.interaction.pane_rects.composer_inner.is_some());
    assert!(!after.contains("INSPECT · SUBAGENT"), "{after}");
}

#[test]
fn split_three_pin_stage_automounts_on_subagent_inspect_and_demounts_on_pinned_refocus() {
    let mut app = build_app_with_threads(&["a1", "a2", "a3"]);
    app.thread_store.thread_subagents.insert(
        "a1".to_string(),
        vec![make_sa("sa-1", "PinOneWorker", SubagentStatus::Running)],
    );
    rebuild_tree_nodes(&mut app);

    app.execute_sidebar_command(":pin a1 1");
    app.execute_sidebar_command(":pin a2 2");
    app.execute_sidebar_command(":pin a3 3");
    assert_eq!(app.split.pinned.len(), 3);
    assert!(app
        .split
        .is_four_grid_stage_demounted(app.is_stage_preview_active()));
    let _ = render_screen(&mut app, 140, 32);
    assert_eq!(app.split.rendered_panes.len(), 3);

    app.set_focus(FocusedPane::Tree);
    let sa_idx = app
        .thread_store
        .tree
        .nodes
        .iter()
        .position(|n| matches!(n, TreeNode::Subagent { subagent_id, .. } if subagent_id == "sa-1"))
        .unwrap();
    app.thread_store.tree.select_index(sa_idx);
    app.handle_key_event(key(KeyCode::Enter));
    assert_eq!(
        app.interaction.inspected_subagent,
        Some(("a1".to_string(), "sa-1".to_string()))
    );
    assert!(app.is_stage_preview_active());
    assert!(!app
        .split
        .is_four_grid_stage_demounted(app.is_stage_preview_active()));

    let screen = render_screen(&mut app, 140, 32);
    assert_eq!(app.split.rendered_panes.len(), 4);
    assert_eq!(app.split.pinned.len(), 3);
    let stage_hit = app
        .split
        .rendered_panes
        .iter()
        .find(|h| h.kind == SplitPaneKind::SubagentInspector)
        .expect("Stage must render SubagentInspector");
    assert!(!stage_hit.is_pinned);
    assert!(screen.contains("Stage · ◈ PinOneWorker"), "{screen}");
    assert!(screen.contains("READ-ONLY"), "{screen}");

    let pin1_hit = app
        .split
        .rendered_panes
        .iter()
        .find(|h| h.thread_id.as_deref() == Some("a1"))
        .unwrap()
        .clone();
    let inner = pin1_hit.content_inner.unwrap();
    app.handle_mouse_event(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: inner.x + 1,
        row: inner.y + 1,
        modifiers: KeyModifiers::NONE,
    });
    app.handle_mouse_event(MouseEvent {
        kind: MouseEventKind::Up(MouseButton::Left),
        column: inner.x + 1,
        row: inner.y + 1,
        modifiers: KeyModifiers::NONE,
    });
    assert_eq!(app.interaction.inspected_subagent, None);
    let _ = render_screen(&mut app, 140, 32);
    assert_eq!(app.split.rendered_panes.len(), 3);

    app.set_focus(FocusedPane::Tree);
    app.inspect_subagent("a1", "sa-1");
    let _ = render_screen(&mut app, 140, 32);
    assert_eq!(app.split.rendered_panes.len(), 4);
    app.handle_key_event(key(KeyCode::Char('w')));
    assert_eq!(app.interaction.inspected_subagent, None);
    let _ = render_screen(&mut app, 140, 32);
    assert_eq!(app.split.rendered_panes.len(), 3);

    app.set_focus(FocusedPane::Tree);
    app.inspect_subagent("a1", "sa-1");
    let _ = render_screen(&mut app, 140, 32);
    assert_eq!(app.split.rendered_panes.len(), 4);
    app.handle_key_event(ctrl_shift(KeyCode::Right));
    assert_eq!(app.interaction.inspected_subagent, None);
    let _ = render_screen(&mut app, 140, 32);
    assert_eq!(app.split.rendered_panes.len(), 3);

    app.set_focus(FocusedPane::Tree);
    app.inspect_subagent("a1", "sa-1");
    let _ = render_screen(&mut app, 140, 32);
    assert_eq!(app.split.rendered_panes.len(), 4);
    app.handle_key_event(key(KeyCode::Esc));
    assert_eq!(app.interaction.inspected_subagent, None);
    let _ = render_screen(&mut app, 140, 32);
    assert_eq!(app.split.rendered_panes.len(), 3);

    app.set_focus(FocusedPane::Tree);
    app.inspect_subagent("a1", "sa-1");
    let _ = render_screen(&mut app, 140, 32);
    assert_eq!(app.split.rendered_panes.len(), 4);
    app.handle_key_event(key(KeyCode::Char('k')));
    assert_eq!(app.interaction.inspected_subagent, None);
    let _ = render_screen(&mut app, 140, 32);
    assert_eq!(app.split.rendered_panes.len(), 3);
}

#[test]
fn hydration_lists_subagents_and_subagent_updated_refreshes_inspected_without_spam() {
    let mut app = build_app_with_threads(&["a1", "a2"]);
    let mut listed = HashMap::new();
    listed.insert(
        "a1".to_string(),
        vec![make_sa("sa-1", "Explorer", SubagentStatus::Running)],
    );
    listed.insert(
        "a2".to_string(),
        vec![make_sa("sa-2", "Other", SubagentStatus::Running)],
    );

    app.apply_subagents_listed(listed);
    assert!(app.thread_store.tree.nodes.iter().any(|n| matches!(
        n,
        TreeNode::Subagent { subagent_id, .. } if subagent_id == "sa-1"
    )));

    app.pending_actions.clear();
    app.inspect_subagent("a1", "sa-1");
    app.inspect_subagent("a1", "sa-1");
    let fetch_count = app
        .pending_actions
        .iter()
        .filter(|a| matches!(a, AppAction::FetchSubagentTranscript { .. }))
        .count();
    assert_eq!(fetch_count, 1);

    app.pending_actions.clear();
    apply_engine_event(
        &mut app,
        TuiEngineEvent::SubagentUpdated {
            thread_id: "a2".to_string(),
            subagent: make_sa("sa-2", "Other", SubagentStatus::Completed),
        },
    );
    assert!(app.pending_actions.is_empty());

    apply_engine_event(
        &mut app,
        TuiEngineEvent::SubagentUpdated {
            thread_id: "a1".to_string(),
            subagent: make_sa("sa-1", "Explorer", SubagentStatus::Running),
        },
    );
    apply_engine_event(
        &mut app,
        TuiEngineEvent::SubagentUpdated {
            thread_id: "a1".to_string(),
            subagent: make_sa("sa-1", "Explorer", SubagentStatus::Completed),
        },
    );
    let refresh_count = app
        .pending_actions
        .iter()
        .filter(|a| {
            matches!(
                a,
                AppAction::FetchSubagentTranscript { thread_id, subagent_id }
                    if thread_id == "a1" && subagent_id == "sa-1"
            )
        })
        .count();
    assert_eq!(refresh_count, 1);
}

#[test]
fn dismiss_terminal_subagent_local_clears_expanded_group_when_only_running_remains() {
    let mut app = build_app_with_threads(&["a1"]);
    app.thread_store.thread_subagents.insert(
        "a1".to_string(),
        vec![
            make_sa("sa-run", "Runner", SubagentStatus::Running),
            make_sa("sa-done", "Done", SubagentStatus::Completed),
        ],
    );
    app.interaction
        .expanded_subagent_groups
        .insert("a1".to_string());
    assert!(app.dismiss_terminal_subagent_local("a1", "sa-done"));
    assert!(!app.interaction.expanded_subagent_groups.contains("a1"));
    assert_eq!(
        app.thread_store.thread_subagents.get("a1").map(Vec::len),
        Some(1)
    );
}

#[test]
fn dismiss_inspected_terminal_subagent_in_tree_split_mode_preserves_tree_cursor() {
    let mut app = build_app_with_threads(&["a1", "a2", "a3"]);
    app.execute_sidebar_command(":pin a1 1");
    app.thread_store.thread_subagents.insert(
        "a3".to_string(),
        vec![make_sa("sa-done", "Worker", SubagentStatus::Completed)],
    );
    rebuild_tree_nodes(&mut app);
    app.toggle_subagent_group_expand("a3");
    let sa_idx = app
        .thread_store
        .tree
        .nodes
        .iter()
        .position(
            |n| matches!(n, TreeNode::Subagent { subagent_id, .. } if subagent_id == "sa-done"),
        )
        .unwrap();
    app.thread_store.tree.select_index(sa_idx);
    app.inspect_subagent("a3", "sa-done");
    app.split.focus_slot(app.split.stage_slot_id());
    app.set_focus(FocusedPane::Tree);

    app.handle_key_event(key(KeyCode::Char('d')));

    assert_eq!(app.interaction.inspected_subagent, None);
    assert_eq!(app.interaction.focused_pane, FocusedPane::Tree);
    assert_eq!(app.selected_tree_thread_id_str(), Some("a3"));
    assert!(matches!(
        app.pending_actions.back(),
        Some(AppAction::DismissSubagent { thread_id, subagent_id })
            if thread_id == "a3" && subagent_id == "sa-done"
    ));
}
